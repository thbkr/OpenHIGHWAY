use chrono::Utc;
use openhighway_core::{
    AnalogCornerMetrics, AppEvent, CoreError, FlowGraph, LogLine, LogSeverity, NodeStatus,
    ProjectManifest, Result, RunMetrics, RunRecord,
};
use openhighway_runtime::ExecutionRuntime;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::events::EventHub;
use crate::{ExecContext, ExecutableBackend, NodeOutcome};

/// Lines buffered between a tool and the event hub; a full buffer slows the tool down.
const LOG_BUFFER: usize = 4096;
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
}

impl Run {
    /// Runs all planned waves. Returns the `RunFinished` event for the caller to publish.
    pub(crate) async fn execute(mut self) -> AppEvent {
        let started_at = Utc::now();
        let planned: HashSet<&String> = self.waves.iter().flatten().collect();
        for node in &mut self.graph.nodes {
            // Nodes outside the requested subgraph stay `Pending`.
            if planned.contains(&node.id) {
                node.status = NodeStatus::Queued;
            }
        }
        let run = Arc::new(self);
        run.hub.publish(AppEvent::RunStarted {
            run_id: run.run_id.clone(),
            graph: run.graph.clone(),
        });

        let ready = match run.prepare().await {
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
            run.execute_wave(wave, ready, &mut statuses, &mut metrics)
                .await;
        }

        let finished_at = Utc::now();
        AppEvent::RunFinished {
            record: RunRecord {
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
            },
        }
    }

    async fn prepare(self: &Arc<Self>) -> Result<()> {
        let run = Arc::clone(self);
        self.supervise(None, async move |ctx| {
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
            let node = node.clone();
            running.spawn(async move {
                let id = node.id.clone();
                let backend = Arc::clone(&run.backend);
                let result = run
                    .supervise(Some(id.clone()), async move |ctx| {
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
                if warnings {
                    NodeStatus::SucceededWithWarnings
                } else {
                    NodeStatus::Succeeded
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
    async fn supervise<T, F, Fut>(&self, node_id: Option<String>, step: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(ExecContext) -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let (log_tx, log_rx) = mpsc::channel(LOG_BUFFER);
        let pump = tokio::spawn(pump_logs(
            Arc::clone(&self.hub),
            self.run_id.clone(),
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

        // A separate task contains panics; the set aborts it if this future is dropped.
        let mut task = JoinSet::new();
        task.spawn(step(ctx));
        let joined = tokio::select! {
            joined = task.join_next() => joined,
            _ = async {
                self.cancel.cancelled().await;
                tokio::time::sleep(CANCEL_GRACE).await;
            } => {
                // Dropping the step kills whatever it is still running.
                task.shutdown().await;
                None
            }
        };
        let result = match joined {
            Some(Ok(Err(_))) if self.cancel.is_cancelled() => Err(CoreError::Cancelled),
            Some(Ok(result)) => result,
            Some(Err(e)) => Err(CoreError::Runtime(format!("internal error: {e}"))),
            None => Err(CoreError::Cancelled),
        };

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

async fn pump_logs(hub: Arc<EventHub>, run_id: String, mut rx: mpsc::Receiver<LogLine>) {
    loop {
        let mut lines = Vec::new();
        if rx.recv_many(&mut lines, LOG_BUFFER).await == 0 {
            break;
        }
        hub.publish(AppEvent::LogBatch {
            run_id: run_id.clone(),
            lines,
        });
        tokio::time::sleep(LOG_INTERVAL).await;
    }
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
