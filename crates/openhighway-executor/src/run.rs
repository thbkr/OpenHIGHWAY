use chrono::Utc;
use openhighway_core::{
    AnalogCornerMetrics, AnalogSimView, AppEvent, CoreError, FlowGraph, LogLine, LogSeverity,
    NodeKind, NodeStatus, ProjectManifest, Result, RunMetrics, RunRecord,
};
use openhighway_reports::{key_reports, stages_report};
use openhighway_rtl::{MacroProblem, place_origins};
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::{
    OUTPUTS_DIR, RunLog, Workspace, save_layout_snapshot, save_outputs, save_report_snapshot,
    sources_fingerprint, stage_checkpoints, work_dir,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::events::EventHub;
use crate::manager::lock;
use crate::{ExecContext, ExecutableBackend, NodeOutcome};

/// Lines buffered between a tool and the event hub; a full buffer slows the tool down.
pub(crate) const LOG_BUFFER: usize = 4096;
/// Pause between two log batches of a node, limiting the event rate of chatty tools.
const LOG_INTERVAL: Duration = Duration::from_millis(50);
/// Time a cancelled step gets to stop its processes before it is dropped.
const CANCEL_GRACE: Duration = Duration::from_secs(30);

/// Execution waves, restricted to what `target` needs when it is set.
pub(crate) fn plan_waves(graph: &FlowGraph, target: Option<&str>) -> Result<Vec<Vec<String>>> {
    let mut waves = graph.execution_waves()?;
    if let Some(target) = target {
        let needed: HashSet<String> = graph.subgraph_to(target)?.into_iter().collect();
        for wave in &mut waves {
            wave.retain(|id| needed.contains(id));
        }
        waves.retain(|wave| !wave.is_empty());
    }
    Ok(waves)
}

/// One execution of a flow graph.
pub(crate) struct Run {
    pub(crate) run_id: String,
    pub(crate) project: Arc<ProjectManifest>,
    pub(crate) backend: Arc<dyn ExecutableBackend>,
    pub(crate) runtime: Arc<dyn ExecutionRuntime>,
    pub(crate) workspace_root: PathBuf,
    pub(crate) hub: Arc<EventHub>,
    pub(crate) cancel: CancellationToken,
    pub(crate) graph: FlowGraph,
    pub(crate) waves: Vec<Vec<String>>,
    pub(crate) target_node_id: Option<String>,
    /// Whether results are copied to where people look for them, and kept with the history.
    pub(crate) saves_outputs: bool,
}

impl Run {
    /// Runs all planned waves. Returns the record of the run for the caller to publish.
    pub(crate) async fn execute(mut self) -> RunRecord {
        let started_at = Utc::now();
        // Without the places of macros, which are added next.
        let config = self.project.config.clone();
        let fingerprint = self.fingerprint().await;
        let unused_origins = self.place_origins().await;
        let planned: HashSet<&String> = self.waves.iter().flatten().collect();
        for node in &mut self.graph.nodes {
            // Nodes outside the requested subgraph stay `Pending`.
            if planned.contains(&node.id) {
                node.status = NodeStatus::Queued;
            }
        }
        let run = Arc::new(self);
        let log = Arc::new(LogFile::create(&run).await);
        run.hub.publish(AppEvent::RunStarted {
            run_id: run.run_id.clone(),
            graph: run.graph.clone(),
        });
        let lines = unused_origins.into_iter().map(|problem| LogLine {
            seq: 0,
            timestamp: Utc::now(),
            node_id: None,
            severity: LogSeverity::Warning,
            text: format!("{}.", problem.message),
        });
        let lines: Vec<LogLine> = lines.collect();
        if !lines.is_empty() {
            log.add(&run.hub, &run.run_id, lines).await;
        }

        let ready = match run.prepare(&log).await {
            Ok(()) => true,
            Err(CoreError::Cancelled) => false,
            Err(e) => {
                run.hub.publish(AppEvent::Error {
                    message: format!("run '{}' could not start: {e}", run.run_id),
                });
                false
            }
        };

        let planned_count = run.waves.iter().flatten().count();
        let mut metrics = RunMetrics::default();
        let mut statuses: HashMap<String, NodeStatus> = HashMap::new();
        for wave in &run.waves {
            run.execute_wave(wave, ready, &log, &mut statuses, &mut metrics)
                .await;
        }

        let finished_at = Utc::now();
        let snapshots = match run.saves_outputs {
            true => run.save_outputs(&log, &statuses).await,
            false => Snapshots::default(),
        };
        RunRecord {
            run_id: run.run_id.clone(),
            label: match &run.target_node_id {
                Some(target) => format!("{} (to {target})", run.project.name),
                None => run.project.name.clone(),
            },
            project_id: run.project.id.clone(),
            backend_id: run.project.backend_id.clone(),
            pdk: run.project.pdk.clone(),
            started_at,
            finished_at: Some(finished_at),
            duration_secs: Some((finished_at - started_at).as_seconds_f64()),
            succeeded: statuses.values().filter(|s| is_success(**s)).count() == planned_count,
            metrics,
            config_snapshot: Some(config),
            sources_fingerprint: fingerprint,
            target_node_id: run.target_node_id.clone(),
            layout_snapshot_path: snapshots.layout,
            report_snapshot_path: snapshots.report,
            sim_view: run.sim_view(),
        }
    }

    /// Whether the schematic or the extracted layout is simulated. None for runs without a circuit.
    fn sim_view(&self) -> Option<AnalogSimView> {
        let mut nodes = self.graph.nodes.iter();
        if !nodes.any(|node| node.kind == NodeKind::SpiceSimulation) {
            return None;
        }
        let setup = self.project.analog_setup.as_ref();
        Some(setup.map(|setup| setup.sim_view).unwrap_or_default())
    }

    /// The state of the sources before anyone can change them during the run.
    async fn fingerprint(&self) -> Option<String> {
        if !self.saves_outputs {
            return None;
        }
        let (project, root) = (Arc::clone(&self.project), self.workspace_root.clone());
        // Without a workspace, the run fails anyway.
        let fingerprint = blocking(move || sources_fingerprint(&root, &project));
        fingerprint.await.ok()
    }

    /// Macros that are not in the floorplan may have a place of their own.
    async fn place_origins(&mut self) -> Vec<MacroProblem> {
        let (mut project, root) = ((*self.project).clone(), self.workspace_root.clone());
        let placed = blocking(move || {
            let problems = place_origins(&Workspace::open(&root)?, &mut project);
            Ok((project, problems))
        });
        // Without a workspace, the run fails anyway.
        let Ok((project, problems)) = placed.await else {
            return vec![];
        };
        self.project = Arc::new(project);
        problems
    }

    /// Copies the latest layout and the reports of the stages that succeeded. Returns what stays with the
    /// history.
    async fn save_outputs(
        &self,
        log: &LogFile,
        statuses: &HashMap<String, NodeStatus>,
    ) -> Snapshots {
        let succeeded = statuses.iter().filter(|(_, status)| is_success(**status));
        let nodes: Vec<String> = succeeded.map(|(id, _)| id.clone()).collect();
        if nodes.is_empty() {
            return Snapshots::default();
        }
        // Those that failed have reports as well, such as violated timing.
        let has_run = |status: NodeStatus| is_success(status) || status == NodeStatus::Failed;
        let reached = statuses.iter().filter(|(_, status)| has_run(**status));
        let reached: Vec<String> = reached.map(|(id, _)| id.clone()).collect();
        let (root, run_id) = (self.workspace_root.clone(), self.run_id.clone());
        let project = Arc::clone(&self.project);
        let saved = blocking(move || {
            let layouts = Layouts::find(&root, &project.id, &nodes)?;
            let files = output_files(&root, &project, &nodes, &layouts)?;
            let outputs = save_outputs(&root, &run_id, &files);
            let snapshot = layouts
                .primary()
                .map(|layout| save_layout_snapshot(&root, &project.id, &run_id, layout));
            // After the layout, whose directory is deleted if it is incomplete.
            let report = stages_report(&root, &project.id, &project.backend_id, &reached);
            let report = report.and_then(|report| {
                let save = |r| save_report_snapshot(&root, &project.id, &run_id, &r);
                report.map(save).transpose()
            });
            Ok((outputs, snapshot.transpose(), report))
        });
        // The results themselves are complete, whatever happens here.
        let not_copied = |e| format!("Not all results were copied to {OUTPUTS_DIR}: {e}");
        let (outputs, layout, report) = match saved.await {
            Ok(saved) => saved,
            Err(e) => (Err(e), Ok(None), Ok(None)),
        };
        let copied = match outputs {
            Ok(dir) => dir.map(|dir| {
                let text = format!("Layout and reports copied to {dir}");
                (LogSeverity::Info, text)
            }),
            Err(e) => Some((LogSeverity::Warning, not_copied(e))),
        };
        let mut not_kept = Vec::new();
        let mut kept = |what: &str, snapshot: Result<Option<String>>| {
            snapshot.unwrap_or_else(|e| {
                let text =
                    format!("The {what} of this run cannot be opened after the next one: {e}");
                not_kept.push((LogSeverity::Warning, text));
                None
            })
        };
        let snapshots = Snapshots {
            layout: kept("layout", layout),
            report: kept("design report", report),
        };
        let lines = copied.into_iter().chain(not_kept);
        let lines = lines.map(|(severity, text)| LogLine {
            seq: 0,
            timestamp: Utc::now(),
            node_id: None,
            severity,
            text,
        });
        let lines: Vec<LogLine> = lines.collect();
        if !lines.is_empty() {
            log.add(&self.hub, &self.run_id, lines).await;
        }
        snapshots
    }

    async fn prepare(self: &Arc<Self>, log: &Arc<LogFile>) -> Result<()> {
        let run = Arc::clone(self);
        self.supervise(None, log, async move |ctx| {
            let status = run.runtime.health_check().await?;
            ctx.log(LogSeverity::Info, status).await;
            run.backend.prepare(&ctx).await
        })
        .await
    }

    async fn execute_wave(
        self: &Arc<Self>,
        wave: &[String],
        ready: bool,
        log: &Arc<LogFile>,
        statuses: &mut HashMap<String, NodeStatus>,
        metrics: &mut RunMetrics,
    ) {
        let limit = self.backend.max_parallel_nodes(&self.project);
        let mut running = JoinSet::new();
        for node in self.graph.nodes.iter().filter(|n| wave.contains(&n.id)) {
            // The others stay `Queued` until one of the running nodes has finished.
            while limit.is_some_and(|limit| running.len() >= limit.max(1)) {
                self.finish_next(&mut running, statuses, metrics).await;
            }
            // A failed node only blocks its dependents; unrelated branches keep going.
            let unblocked = node
                .depends_on
                .iter()
                .all(|dep| statuses.get(dep).copied().is_some_and(is_success));
            let not_run = if self.cancel.is_cancelled() {
                Some(NodeStatus::Cancelled)
            } else if !ready || !unblocked {
                Some(NodeStatus::Skipped)
            } else {
                None
            };
            if let Some(status) = not_run {
                self.set_status(&node.id, status);
                statuses.insert(node.id.clone(), status);
                continue;
            }

            self.set_status(&node.id, NodeStatus::Running);
            let run = Arc::clone(self);
            let (node, log) = (node.clone(), Arc::clone(log));
            running.spawn(async move {
                let id = node.id.clone();
                let backend = Arc::clone(&run.backend);
                let result = run
                    .supervise(Some(id.clone()), &log, async move |ctx| {
                        backend.run_node(&ctx, &node).await
                    })
                    .await;
                (id, result)
            });
        }

        while !running.is_empty() {
            self.finish_next(&mut running, statuses, metrics).await;
        }
    }

    /// Waits for one of the running nodes and publishes its results.
    async fn finish_next(
        &self,
        running: &mut JoinSet<(String, Result<NodeOutcome>)>,
        statuses: &mut HashMap<String, NodeStatus>,
        metrics: &mut RunMetrics,
    ) {
        // Panics inside a backend are already turned into errors by `supervise`.
        let Some(Ok((id, result))) = running.join_next().await else {
            return;
        };
        let status = match result {
            Ok(NodeOutcome {
                failed,
                warnings,
                metrics: update,
            }) => {
                if let Some(update) = update {
                    merge_metrics(metrics, update);
                    self.hub.publish(AppEvent::RunMetricsUpdated {
                        run_id: self.run_id.clone(),
                        metrics: metrics.clone(),
                    });
                }
                match (failed, warnings) {
                    (true, _) => NodeStatus::Failed,
                    (false, true) => NodeStatus::SucceededWithWarnings,
                    (false, false) => NodeStatus::Succeeded,
                }
            }
            Err(CoreError::Cancelled) => NodeStatus::Cancelled,
            Err(_) => NodeStatus::Failed,
        };
        self.set_status(&id, status);
        statuses.insert(id, status);
    }

    fn set_status(&self, node_id: &str, status: NodeStatus) {
        self.hub.publish(AppEvent::NodeStatusChanged {
            run_id: self.run_id.clone(),
            node_id: node_id.into(),
            status,
        });
    }

    /// Runs one backend step with live logging, cancellation and panic isolation.
    ///
    /// All log lines of the step, including its error, are published before this returns, so
    /// they always precede the final status of the node.
    async fn supervise<T, F, Fut>(
        &self,
        node_id: Option<String>,
        log: &Arc<LogFile>,
        step: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(ExecContext) -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let (log_tx, log_rx) = mpsc::channel(LOG_BUFFER);
        let pump = tokio::spawn(pump_logs(
            Arc::clone(&self.hub),
            self.run_id.clone(),
            Arc::clone(log),
            log_rx,
        ));
        let ctx = ExecContext {
            run_id: self.run_id.clone(),
            project: Arc::clone(&self.project),
            runtime: Arc::clone(&self.runtime),
            cancel: self.cancel.clone(),
            workspace_root: self.workspace_root.clone(),
            node_id: node_id.clone(),
            log_tx: log_tx.clone(),
        };

        let result = guarded(&self.cancel, step(ctx)).await;

        if let Err(e) = &result {
            let severity = match e {
                CoreError::Cancelled => LogSeverity::Warning,
                _ => LogSeverity::Error,
            };
            let _ = log_tx
                .send(LogLine {
                    seq: 0,
                    timestamp: Utc::now(),
                    node_id,
                    severity,
                    text: e.to_string(),
                })
                .await;
        }
        drop(log_tx);
        let _ = pump.await;
        result
    }
}

/// Runs a step in a task of its own, which contains panics. Once it is cancelled, it gets some time
/// to stop its processes.
pub(crate) async fn guarded<T: Send + 'static>(
    cancel: &CancellationToken,
    step: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    // The set aborts the task if this future is dropped.
    let mut task = JoinSet::new();
    task.spawn(step);
    let joined = tokio::select! {
        joined = task.join_next() => joined,
        _ = async {
            cancel.cancelled().await;
            tokio::time::sleep(CANCEL_GRACE).await;
        } => {
            // Dropping the step kills whatever it is still running.
            task.shutdown().await;
            None
        }
    };
    match joined {
        Some(Ok(Err(_))) if cancel.is_cancelled() => Err(CoreError::Cancelled),
        Some(Ok(result)) => result,
        Some(Err(e)) => Err(CoreError::Runtime(format!("internal error: {e}"))),
        None => Err(CoreError::Cancelled),
    }
}

/// The log of a run in the workspace. It is nice to have, so a run goes on without it.
struct LogFile {
    file: Mutex<Option<Arc<RunLog>>>,
}

impl LogFile {
    async fn create(run: &Run) -> Self {
        let (root, run_id) = (run.workspace_root.clone(), run.run_id.clone());
        let log = LogFile {
            file: Mutex::new(None),
        };
        match blocking(move || RunLog::create(&root, &run_id)).await {
            Ok(file) => *lock(&log.file) = Some(Arc::new(file)),
            Err(e) => log.give_up(&run.hub, &run.run_id, &e),
        }
        log
    }

    fn give_up(&self, hub: &EventHub, run_id: &str, error: &CoreError) {
        *lock(&self.file) = None;
        hub.publish(AppEvent::Error {
            message: format!("the log of run '{run_id}' cannot be saved: {error}"),
        });
    }

    /// Publishes lines, and adds them to the file.
    async fn add(&self, hub: &EventHub, run_id: &str, lines: Vec<LogLine>) {
        let lines = hub.publish_log(run_id, lines);
        let Some(file) = lock(&self.file).clone() else {
            return;
        };
        if let Err(e) = blocking(move || file.append(&lines)).await
            // Nodes that run in parallel fail at the same time.
            && lock(&self.file).is_some()
        {
            self.give_up(hub, run_id, &e);
        }
    }
}

/// Runs something that waits for the disk.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
}

async fn pump_logs(
    hub: Arc<EventHub>,
    run_id: String,
    log: Arc<LogFile>,
    mut rx: mpsc::Receiver<LogLine>,
) {
    loop {
        let mut lines = Vec::new();
        if rx.recv_many(&mut lines, LOG_BUFFER).await == 0 {
            break;
        }
        log.add(&hub, &run_id, lines).await;
        tokio::time::sleep(LOG_INTERVAL).await;
    }
}

/// Paths of what is kept of a run after the next one has replaced its results.
#[derive(Default)]
struct Snapshots {
    layout: Option<String>,
    report: Option<String>,
}

/// The layouts of the last stages that a run has reached, as paths in the workspace.
struct Layouts {
    gds: Option<String>,
    def: Option<String>,
}

impl Layouts {
    fn find(workspace_root: &Path, project_id: &str, nodes: &[String]) -> Result<Self> {
        let mut layouts = Layouts {
            gds: None,
            def: None,
        };
        for checkpoint in stage_checkpoints(workspace_root, project_id)? {
            // Others are results of earlier runs.
            if nodes.contains(&checkpoint.node_id) {
                layouts.gds = checkpoint.gds_path.or(layouts.gds);
                layouts.def = checkpoint.def_path.or(layouts.def);
            }
        }
        Ok(layouts)
    }

    /// The one to look at.
    fn primary(&self) -> Option<&str> {
        self.gds.as_deref().or(self.def.as_deref())
    }
}

/// What to copy: the path in the workspace, and the name of the copy.
fn output_files(
    workspace_root: &Path,
    project: &ProjectManifest,
    nodes: &[String],
    layouts: &Layouts,
) -> Result<Vec<(PathBuf, String)>> {
    let mut files: Vec<PathBuf> = Vec::new();
    files.extend(layouts.gds.as_ref().map(PathBuf::from));
    if let Some(def) = &layouts.def {
        // The viewer needs the sizes of the cells.
        files.extend([def.into(), format!("{def}.cells").into()]);
    }
    let work = workspace_root.join(work_dir(&project.id));
    for report in key_reports(&work, &project.backend_id, nodes)? {
        files.extend(report.strip_prefix(workspace_root).map(PathBuf::from));
    }
    let name = |path: &PathBuf| Some(path.file_name()?.to_str()?.to_string());
    let files = files.into_iter();
    let named = files.filter_map(|path| name(&path).map(|name| (path, name)));
    Ok(named.collect())
}

fn is_success(status: NodeStatus) -> bool {
    matches!(
        status,
        NodeStatus::Succeeded | NodeStatus::SucceededWithWarnings
    )
}

/// Folds the metrics of one node into those of the run. Parallel corner nodes each contribute
/// their own entry; a corner or key reported again replaces the earlier value. A node reporting
/// all corners, such as a summary, also defines their order.
fn merge_metrics(total: &mut RunMetrics, update: RunMetrics) {
    if update.digital.is_some() {
        total.digital = update.digital;
    }
    let (corners, new) = (&mut total.analog_corners, update.analog_corners);
    let reported = |c: &AnalogCornerMetrics| new.iter().any(|n| n.corner_name == c.corner_name);
    if corners.iter().all(reported) {
        *corners = new;
    } else {
        for corner in new {
            match corners
                .iter_mut()
                .find(|c| c.corner_name == corner.corner_name)
            {
                Some(existing) => *existing = corner,
                None => corners.push(corner),
            }
        }
    }
    total.extra.extend(update.extra);
}
