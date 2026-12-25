//! Parameter sweeps: one run per combination of config values.
//!
//! The runs of a sweep are hidden from the event stream, which would otherwise be flooded, and from
//! the run history. Each has a run directory of its own, `<project id>-<sweep id>-<index>`.

use chrono::Utc;
use openhighway_core::{
    AppEvent, CoreError, LogSeverity, NodeStatus, ProjectManifest, Result, RunMetrics, RunRecord,
    SweepAxis, SweepPoint, SweepPointStatus, SweepRecord, SweepRequest,
};
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::{load_sweeps, save_sweep, work_dir};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::ExecutableBackend;
use crate::events::{EventHub, EventStream};
use crate::manager::{lock, new_id};
use crate::pareto::mark_pareto;
use crate::run::{Run, plan_waves};

const MAX_POINTS: usize = 64;
/// Points that run at the same time if the request does not say.
const DEFAULT_PARALLEL: usize = 2;

pub(crate) struct ActiveSweep {
    pub(crate) record: SweepRecord,
    pub(crate) cancel: CancellationToken,
}

pub(crate) type ActiveSweeps = Arc<Mutex<BTreeMap<String, ActiveSweep>>>;

/// Without values that are there already, which would only run the same flow again.
fn without_repeats(axis: SweepAxis) -> SweepAxis {
    let mut values: Vec<Value> = Vec::new();
    for value in axis.values {
        if !values.iter().any(|known| is_same(known, &value)) {
            values.push(value);
        }
    }
    SweepAxis { values, ..axis }
}

/// Numbers can be written in several ways: `8`, `8.0` and `"8"`.
fn is_same(a: &Value, b: &Value) -> bool {
    let number = |value: &Value| match value {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    };
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.trim() == b.trim(),
        _ => a == b || number(a).is_some_and(|a| number(b) == Some(a)),
    }
}

/// All combinations of the values, the last axis changing fastest.
fn combinations(axes: &[SweepAxis]) -> Result<Vec<BTreeMap<String, Value>>> {
    if axes.is_empty() {
        return Err(CoreError::Config("a sweep needs at least one axis".into()));
    }
    let mut points = vec![BTreeMap::new()];
    for (i, axis) in axes.iter().enumerate() {
        if axis.values.is_empty() {
            return Err(CoreError::Config(format!(
                "sweep axis '{}' has no values",
                axis.key
            )));
        }
        if axes[..i].iter().any(|other| other.key == axis.key) {
            return Err(CoreError::Config(format!(
                "sweep axis '{}' is given twice",
                axis.key
            )));
        }
        if points.len().saturating_mul(axis.values.len()) > MAX_POINTS {
            return Err(CoreError::Config(format!(
                "a sweep can have {MAX_POINTS} points at most"
            )));
        }
        let extended = points.iter().flat_map(|point| {
            axis.values.iter().map(|value| {
                let mut point: BTreeMap<String, Value> = point.clone();
                point.insert(axis.key.clone(), value.clone());
                point
            })
        });
        points = extended.collect();
    }
    Ok(points)
}

fn label(axes: &[SweepAxis], overrides: &BTreeMap<String, Value>) -> String {
    let parts = axes.iter().map(|axis| {
        let name = match axis.label.trim() {
            "" => &axis.key,
            label => label,
        };
        match &overrides[&axis.key] {
            Value::String(value) => format!("{name}={value}"),
            value => format!("{name}={value}"),
        }
    });
    parts.collect::<Vec<_>>().join(", ")
}

/// What a sweep does, after everything about the request has been checked.
pub(crate) struct Sweep {
    pub(crate) record: SweepRecord,
    pub(crate) cancel: CancellationToken,
    /// One per point.
    projects: Vec<ProjectManifest>,
    max_parallel: usize,
    target_node_id: Option<String>,
    backend: Arc<dyn ExecutableBackend>,
    workspace_root: PathBuf,
}

/// Sent by the points to the task that owns the record.
pub(crate) enum Update {
    Started {
        index: usize,
        run_id: String,
    },
    Measured {
        index: usize,
        metrics: RunMetrics,
    },
    Finished {
        index: usize,
        outcome: Outcome,
        duration_ms: u64,
    },
}

pub(crate) struct Outcome {
    pub(crate) status: SweepPointStatus,
    pub(crate) metrics: RunMetrics,
    pub(crate) error: Option<String>,
    /// The first node that failed. None if it was the preparation of the run.
    pub(crate) failed_node: Option<String>,
}

impl Sweep {
    pub(crate) fn new(
        request: SweepRequest,
        backend: Arc<dyn ExecutableBackend>,
        workspace_root: PathBuf,
    ) -> Result<Self> {
        let SweepRequest {
            project,
            name,
            axes,
            max_parallel,
            target_node_id,
        } = request;
        let axes: Vec<SweepAxis> = axes.into_iter().map(without_repeats).collect();
        let points = combinations(&axes)?;
        let schema = backend.config_schema();
        let fields = schema.sections.iter().flat_map(|s| &s.fields);
        for axis in &axes {
            // It would have no effect.
            if !fields.clone().any(|field| field.key == axis.key) {
                return Err(CoreError::Config(format!(
                    "'{}' is not a setting of backend '{}'",
                    axis.key, project.backend_id
                )));
            }
        }

        let sweep_id = new_id("sweep");
        let project_of = |(index, overrides): (usize, &BTreeMap<String, Value>)| {
            let mut point = project.clone();
            point.id = format!("{}-{sweep_id}-{index}", project.id);
            point.config.extend(overrides.clone());
            // Mistakes are answered at once instead of by a sweep in which every point fails.
            let checked = backend.generate_config(&point);
            let checked = checked.and_then(|_| backend.build_flow_graph(&point));
            let checked = checked.and_then(|g| plan_waves(&g, target_node_id.as_deref()));
            match checked {
                Ok(_) => Ok(point),
                Err(CoreError::Config(e)) => Err(CoreError::Config(format!(
                    "{} is invalid: {e}",
                    label(&axes, overrides)
                ))),
                Err(e) => Err(e),
            }
        };
        let projects = points.iter().enumerate().map(project_of);
        let projects = projects.collect::<Result<Vec<_>>>()?;
        let point = |(index, overrides)| SweepPoint {
            index,
            label: label(&axes, &overrides),
            overrides,
            status: SweepPointStatus::Pending,
            run_id: None,
            metrics: None,
            duration_ms: None,
            error: None,
            is_pareto: false,
        };
        let name = match name.trim() {
            "" => format!("{} sweep", project.name),
            name => name.to_string(),
        };
        Ok(Self {
            record: SweepRecord {
                sweep_id,
                project_id: project.id.clone(),
                name,
                backend_id: project.backend_id.clone(),
                pdk: project.pdk.clone(),
                points: points.into_iter().enumerate().map(point).collect(),
                axes,
                started_at: Utc::now(),
                finished_at: None,
                completed: false,
                cancelled: false,
            },
            cancel: CancellationToken::new(),
            projects,
            max_parallel: max_parallel.unwrap_or(DEFAULT_PARALLEL).max(1),
            target_node_id,
            backend,
            workspace_root,
        })
    }

    /// Runs all points. `active` and the saved record are kept up to date, and every change is
    /// published.
    pub(crate) async fn execute(
        mut self,
        runtime: Arc<dyn ExecutionRuntime>,
        active: ActiveSweeps,
        hub: Arc<EventHub>,
    ) {
        self.save(&hub).await;
        hub.publish(AppEvent::SweepUpdated {
            sweep: self.record.clone(),
        });

        let mut waiting = std::mem::take(&mut self.projects).into_iter().enumerate();
        let mut running = JoinSet::new();
        let (tx, mut updates) = mpsc::channel(64);
        loop {
            while running.len() < self.max_parallel && !self.cancel.is_cancelled() {
                let Some((index, project)) = waiting.next() else {
                    break;
                };
                let point = Point {
                    index,
                    project,
                    target_node_id: self.target_node_id.clone(),
                    backend: Arc::clone(&self.backend),
                    runtime: Arc::clone(&runtime),
                    workspace_root: self.workspace_root.clone(),
                    cancel: self.cancel.child_token(),
                };
                running.spawn(point.execute(tx.clone()));
            }
            if running.is_empty() {
                break;
            }
            // Every point sends `Finished` last, which makes room for the next one.
            let Some(update) = updates.recv().await else {
                break;
            };
            let finished = matches!(update, Update::Finished { .. });
            self.apply(update);
            if finished {
                running.join_next().await;
                mark_pareto(&mut self.record.points);
                self.save(&hub).await;
            }
            self.publish(&active, &hub);
        }

        close(&mut self.record);
        // Unless everything had finished already.
        let mut points = self.record.points.iter();
        self.record.cancelled = points.any(|p| p.status == SweepPointStatus::Cancelled);
        self.save(&hub).await;
        // Release the project first, so a client may start the next sweep on the last event.
        lock(&active).remove(&self.record.sweep_id);
        hub.publish(AppEvent::SweepUpdated { sweep: self.record });
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Started { index, run_id } => {
                let point = &mut self.record.points[index];
                point.status = SweepPointStatus::Running;
                point.run_id = Some(run_id);
            }
            Update::Measured { index, metrics } => {
                self.record.points[index].metrics = slim(metrics);
            }
            Update::Finished {
                index,
                outcome,
                duration_ms,
            } => {
                let point = &mut self.record.points[index];
                point.status = outcome.status;
                point.metrics = slim(outcome.metrics);
                point.error = outcome.error;
                point.duration_ms = Some(duration_ms);
            }
        }
    }

    fn publish(&self, active: &ActiveSweeps, hub: &EventHub) {
        if let Some(sweep) = lock(active).get_mut(&self.record.sweep_id) {
            sweep.record = self.record.clone();
        }
        hub.publish(AppEvent::SweepUpdated {
            sweep: self.record.clone(),
        });
    }

    async fn save(&self, hub: &EventHub) {
        let (root, record) = (self.workspace_root.clone(), self.record.clone());
        let saved = tokio::task::spawn_blocking(move || save_sweep(&root, &record)).await;
        let problem = match saved {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(e) => format!("internal error: {e}"),
        };
        hub.publish(AppEvent::Error {
            message: format!(
                "sweep '{}' could not be saved: {problem}",
                self.record.sweep_id
            ),
        });
    }
}

/// Ends a sweep. Points that did not get to run count as cancelled.
fn close(record: &mut SweepRecord) {
    for point in &mut record.points {
        if matches!(
            point.status,
            SweepPointStatus::Pending | SweepPointStatus::Running
        ) {
            point.status = SweepPointStatus::Cancelled;
        }
    }
    record.completed = true;
    record.finished_at = Some(Utc::now());
}

/// Markers of violations can be megabytes, and nobody looks at the layout of a point.
pub(crate) fn slim(mut metrics: RunMetrics) -> Option<RunMetrics> {
    metrics.extra.remove("overlay_markers");
    let is_empty =
        metrics.digital.is_none() && metrics.analog_corners.is_empty() && metrics.extra.is_empty();
    (!is_empty).then_some(metrics)
}

/// Sweeps of a project, the latest one last. `active` must have been read before the saved ones.
pub(crate) fn saved_sweeps(
    workspace_root: &Path,
    project_id: &str,
    active: Vec<SweepRecord>,
) -> Result<Vec<SweepRecord>> {
    let mut sweeps = load_sweeps(workspace_root, project_id)?;
    for sweep in &mut sweeps {
        if !sweep.completed {
            // Interrupted by the end of the application.
            close(sweep);
            sweep.finished_at = None;
            sweep.cancelled = true;
        }
    }
    for current in active {
        sweeps.retain(|s| s.sweep_id != current.sweep_id);
        sweeps.push(current);
    }
    sweeps.sort_by_key(|s| s.started_at);
    Ok(sweeps)
}

/// One run of a sweep, or of another search.
pub(crate) struct Point {
    pub(crate) index: usize,
    pub(crate) project: ProjectManifest,
    pub(crate) target_node_id: Option<String>,
    pub(crate) backend: Arc<dyn ExecutableBackend>,
    pub(crate) runtime: Arc<dyn ExecutionRuntime>,
    pub(crate) workspace_root: PathBuf,
    pub(crate) cancel: CancellationToken,
}

impl Point {
    pub(crate) async fn execute(self, updates: mpsc::Sender<Update>) {
        let (index, start) = (self.index, Instant::now());
        // A panic must not keep the sweep from ending.
        let mut task = JoinSet::new();
        task.spawn(self.run(updates.clone()));
        let failed = |error: String| Outcome {
            status: SweepPointStatus::Failed,
            metrics: RunMetrics::default(),
            error: Some(error),
            failed_node: None,
        };
        let outcome = match task.join_next().await {
            Some(Ok(Ok(outcome))) => outcome,
            Some(Ok(Err(e))) => failed(e.to_string()),
            Some(Err(e)) => failed(format!("internal error: {e}")),
            None => failed("internal error".into()),
        };
        let duration_ms = start.elapsed().as_millis() as u64;
        let finished = Update::Finished {
            index,
            outcome,
            duration_ms,
        };
        let _ = updates.send(finished).await;
    }

    async fn run(self, updates: mpsc::Sender<Update>) -> Result<Outcome> {
        let run_id = new_id("run");
        let graph = self.backend.build_flow_graph(&self.project)?;
        let waves = plan_waves(&graph, self.target_node_id.as_deref())?;
        let log = self.workspace_root.join(work_dir(&self.project.id));
        let hub = Arc::new(EventHub::new());
        let events = hub.subscribe();
        let run = Run {
            run_id: run_id.clone(),
            project: Arc::new(self.project),
            backend: self.backend,
            runtime: self.runtime,
            workspace_root: self.workspace_root,
            hub: Arc::clone(&hub),
            cancel: self.cancel.clone(),
            graph,
            waves,
            target_node_id: self.target_node_id,
            // There may be hundreds of points, whose layouts nobody looks at.
            saves_outputs: false,
        };
        let index = self.index;
        let _ = updates.send(Update::Started { index, run_id }).await;
        let run = async {
            let record = run.execute().await;
            hub.publish(AppEvent::RunFinished { record });
        };
        let ((), (record, failure)) = tokio::join!(run, follow(events, index, &log, &updates));
        let status = if record.succeeded {
            SweepPointStatus::Succeeded
        } else if self.cancel.is_cancelled() {
            SweepPointStatus::Cancelled
        } else {
            SweepPointStatus::Failed
        };
        let (failed_node, error) = match failure {
            Some((node, error)) => (node, error),
            None => (None, "the run failed".into()),
        };
        let has_failed = status == SweepPointStatus::Failed;
        Ok(Outcome {
            error: has_failed.then_some(error),
            failed_node: failed_node.filter(|_| has_failed),
            status,
            metrics: record.metrics,
        })
    }
}

/// Follows a run to its end and writes its log to `run.log` in `dir`. Returns the record, and the
/// node that has failed with the reason.
async fn follow(
    mut events: EventStream,
    index: usize,
    dir: &Path,
    updates: &mpsc::Sender<Update>,
) -> (RunRecord, Option<(Option<String>, String)>) {
    // Nice to have, so failures do not matter.
    let log = std::fs::create_dir_all(dir).and_then(|()| File::create(dir.join("run.log")));
    let mut log = log.ok().map(BufWriter::new);
    // The last error of a node says why it failed.
    let mut errors: BTreeMap<Option<String>, String> = BTreeMap::new();
    // OpenROAD and others print errors like this. Backends often only know the exit code.
    let mut tool_errors: BTreeMap<Option<String>, String> = BTreeMap::new();
    let mut reason = None;
    loop {
        match events.next().await {
            Some(AppEvent::LogBatch { lines, .. }) => {
                for line in lines {
                    if let Some(file) = &mut log
                        && writeln!(file, "{}", line.text).is_err()
                    {
                        log = None;
                    }
                    if line.severity == LogSeverity::Error {
                        errors.insert(line.node_id, line.text);
                    } else if line.text.starts_with("[ERROR") {
                        tool_errors.insert(line.node_id, line.text);
                    }
                }
            }
            Some(AppEvent::NodeStatusChanged {
                node_id,
                status: NodeStatus::Failed,
                ..
            }) if reason.is_none() => {
                let node = Some(node_id.clone());
                let details = [errors.get(&node), tool_errors.get(&node)];
                let details = details.into_iter().flatten().map(|text| text.trim());
                let parts: Vec<&str> = std::iter::once(&*node_id).chain(details).collect();
                let text = match parts.len() {
                    1 => format!("{node_id} failed"),
                    _ => parts.join(": "),
                };
                reason = Some((node, text));
            }
            Some(AppEvent::RunMetricsUpdated { metrics, .. }) => {
                let _ = updates.send(Update::Measured { index, metrics }).await;
            }
            Some(AppEvent::RunFinished { record }) => {
                // Without a failed node, the preparation has failed.
                let other = || Some((None, errors.remove(&None)?));
                return (record, reason.or_else(other));
            }
            Some(_) => {}
            // The hub is kept by the stream itself, so this cannot happen.
            None => std::future::pending().await,
        }
    }
}
