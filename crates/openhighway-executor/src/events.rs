use chrono::Utc;
use openhighway_core::{
    AppEvent, AutoTuneRecord, FlowGraph, LogLine, MonteCarloRecord, NodeStatus, RegressionRecord,
    RunMetrics, RunRecord, SweepRecord,
};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};

use crate::artifacts::{Artifacts, add_to};

/// Events buffered per subscriber before it is considered lagging. Log lines are batched, so
/// this corresponds to minutes of output from a busy run.
const CHANNEL_CAPACITY: usize = 4096;

/// Finished runs, and as many sweeps, remembered so lagging subscribers still learn how theirs
/// ended.
const FINISHED_HISTORY: usize = 64;
/// The same for Monte Carlo analyses, which can have a thousand trials.
const FINISHED_MONTE_CARLO: usize = 8;
/// The same for regressions, which can have many tests.
const FINISHED_REGRESSIONS: usize = 8;
/// The same for the auto-tuner, which can have many trials.
const FINISHED_AUTO_TUNES: usize = 8;

struct LiveRun {
    graph: FlowGraph,
    metrics: Option<RunMetrics>,
    next_seq: u64,
}

#[derive(Default)]
struct HubState {
    live: BTreeMap<String, LiveRun>,
    finished: VecDeque<RunRecord>,
    live_sweeps: BTreeMap<String, SweepRecord>,
    finished_sweeps: VecDeque<SweepRecord>,
    live_monte_carlo: BTreeMap<String, MonteCarloRecord>,
    finished_monte_carlo: VecDeque<MonteCarloRecord>,
    live_regressions: BTreeMap<String, RegressionRecord>,
    finished_regressions: VecDeque<RegressionRecord>,
    live_auto_tunes: BTreeMap<String, AutoTuneRecord>,
    finished_auto_tunes: VecDeque<AutoTuneRecord>,
}

fn remember<T>(finished: &mut VecDeque<T>, record: T, limit: usize) {
    if finished.len() == limit {
        finished.pop_front();
    }
    finished.push_back(record);
}

impl HubState {
    fn apply(&mut self, event: &mut AppEvent) {
        match event {
            AppEvent::RunStarted { run_id, graph } => {
                self.live.insert(
                    run_id.clone(),
                    LiveRun {
                        graph: graph.clone(),
                        metrics: None,
                        next_seq: 1,
                    },
                );
            }
            AppEvent::NodeStatusChanged {
                run_id,
                node_id,
                status,
            } => {
                let node = self
                    .live
                    .get_mut(run_id)
                    .and_then(|r| r.graph.nodes.iter_mut().find(|n| n.id == *node_id));
                if let Some(node) = node {
                    node.status = *status;
                    match status {
                        NodeStatus::Pending | NodeStatus::Queued => {}
                        NodeStatus::Running => node.started_at = Some(Utc::now()),
                        _ => node.finished_at = Some(Utc::now()),
                    }
                }
            }
            AppEvent::LogBatch { run_id, lines } => {
                if let Some(run) = self.live.get_mut(run_id) {
                    for line in lines {
                        line.seq = run.next_seq;
                        run.next_seq += 1;
                    }
                }
            }
            AppEvent::RunMetricsUpdated { run_id, metrics } => {
                if let Some(run) = self.live.get_mut(run_id) {
                    run.metrics = Some(metrics.clone());
                }
            }
            AppEvent::RunFinished { record } => {
                self.live.remove(&record.run_id);
                remember(&mut self.finished, record.clone(), FINISHED_HISTORY);
            }
            AppEvent::SweepUpdated { sweep } => {
                if sweep.completed {
                    self.live_sweeps.remove(&sweep.sweep_id);
                    remember(&mut self.finished_sweeps, sweep.clone(), FINISHED_HISTORY);
                } else {
                    let id = sweep.sweep_id.clone();
                    self.live_sweeps.insert(id, sweep.clone());
                }
            }
            AppEvent::MonteCarloUpdated { run } => {
                if run.completed {
                    self.live_monte_carlo.remove(&run.mc_id);
                    let finished = &mut self.finished_monte_carlo;
                    remember(finished, run.clone(), FINISHED_MONTE_CARLO);
                } else {
                    let id = run.mc_id.clone();
                    self.live_monte_carlo.insert(id, run.clone());
                }
            }
            AppEvent::RegressionUpdated { run } => {
                if run.completed {
                    self.live_regressions.remove(&run.reg_id);
                    let finished = &mut self.finished_regressions;
                    remember(finished, run.clone(), FINISHED_REGRESSIONS);
                } else {
                    let id = run.reg_id.clone();
                    self.live_regressions.insert(id, run.clone());
                }
            }
            AppEvent::AutoTuneUpdated { run } => {
                if run.completed {
                    self.live_auto_tunes.remove(&run.tune_id);
                    let finished = &mut self.finished_auto_tunes;
                    remember(finished, run.clone(), FINISHED_AUTO_TUNES);
                } else {
                    let id = run.tune_id.clone();
                    self.live_auto_tunes.insert(id, run.clone());
                }
            }
            _ => {}
        }
    }

    /// Events that bring a new subscriber up to date with everything in progress.
    fn snapshot(&self) -> VecDeque<AppEvent> {
        let mut events = VecDeque::new();
        for (run_id, run) in &self.live {
            events.push_back(AppEvent::RunStarted {
                run_id: run_id.clone(),
                graph: run.graph.clone(),
            });
            if let Some(metrics) = &run.metrics {
                events.push_back(AppEvent::RunMetricsUpdated {
                    run_id: run_id.clone(),
                    metrics: metrics.clone(),
                });
            }
        }
        let sweeps = self.live_sweeps.values().cloned();
        events.extend(sweeps.map(|sweep| AppEvent::SweepUpdated { sweep }));
        let monte_carlo = self.live_monte_carlo.values().cloned();
        events.extend(monte_carlo.map(|run| AppEvent::MonteCarloUpdated { run }));
        let regressions = self.live_regressions.values().cloned();
        events.extend(regressions.map(|run| AppEvent::RegressionUpdated { run }));
        let auto_tunes = self.live_auto_tunes.values().cloned();
        events.extend(auto_tunes.map(|run| AppEvent::AutoTuneUpdated { run }));
        events
    }
}

/// Broadcasts events while tracking the current state of every live run.
///
/// State update, log numbering and sending happen under one lock, so a snapshot plus the events
/// received after it always add up to the full picture: nothing missing, nothing twice.
pub(crate) struct EventHub {
    tx: broadcast::Sender<AppEvent>,
    state: Mutex<HubState>,
}

impl EventHub {
    pub(crate) fn new() -> Self {
        Self::with_capacity(CHANNEL_CAPACITY)
    }

    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            tx: broadcast::channel(capacity).0,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn publish(&self, mut event: AppEvent) {
        let mut state = self.lock();
        state.apply(&mut event);
        // An error only means that nobody is subscribed right now.
        let _ = self.tx.send(event);
    }

    /// Publishes log lines of a run. Returns them with their numbers.
    pub(crate) fn publish_log(&self, run_id: &str, lines: Vec<LogLine>) -> Vec<LogLine> {
        let mut event = AppEvent::LogBatch {
            run_id: run_id.into(),
            lines,
        };
        let mut state = self.lock();
        state.apply(&mut event);
        let _ = self.tx.send(event.clone());
        match event {
            AppEvent::LogBatch { lines, .. } => lines,
            _ => vec![],
        }
    }

    /// Adds the files that the stages of a run have left, and describes it again to those who saw it start.
    /// Its log and metrics go on as before.
    pub(crate) fn publish_artifacts(&self, run_id: &str, artifacts: Artifacts) {
        let mut state = self.lock();
        if let Some(run) = state.live.get_mut(run_id) {
            add_to(&mut run.graph, artifacts);
            let _ = self.tx.send(AppEvent::RunStarted {
                run_id: run_id.into(),
                graph: run.graph.clone(),
            });
        }
    }

    /// A Monte Carlo analysis that ended recently.
    pub(crate) fn finished_monte_carlo(&self, mc_id: &str) -> Option<MonteCarloRecord> {
        let state = self.lock();
        let mut finished = state.finished_monte_carlo.iter();
        finished.find(|run| run.mc_id == mc_id).cloned()
    }

    /// A regression that ended recently.
    pub(crate) fn finished_regression(&self, reg_id: &str) -> Option<RegressionRecord> {
        let state = self.lock();
        let mut finished = state.finished_regressions.iter();
        finished.find(|run| run.reg_id == reg_id).cloned()
    }

    /// An auto-tuner that ended recently.
    pub(crate) fn finished_auto_tune(&self, tune_id: &str) -> Option<AutoTuneRecord> {
        let state = self.lock();
        let mut finished = state.finished_auto_tunes.iter();
        finished.find(|run| run.tune_id == tune_id).cloned()
    }

    pub(crate) fn subscribe(self: &Arc<Self>) -> EventStream {
        let state = self.lock();
        EventStream {
            rx: self.tx.subscribe(),
            pending: state.snapshot(),
            open_runs: HashSet::new(),
            open_sweeps: HashSet::new(),
            open_monte_carlo: HashSet::new(),
            open_regressions: HashSet::new(),
            open_auto_tunes: HashSet::new(),
            hub: Arc::clone(self),
        }
    }
}

/// One client's stream of `AppEvent`s.
///
/// It starts with a `RunStarted` (current node statuses included) for every run already in
/// progress, a `SweepUpdated` for every active sweep, a `MonteCarloUpdated` for every active Monte
/// Carlo analysis, a `RegressionUpdated` for every active regression, and an `AutoTuneUpdated` for every
/// active auto-tuner. A client too slow to keep up loses buffered events, gets an `Error` event saying
/// so, and is then brought up to date the same way, so it never misses that a run has ended.
pub struct EventStream {
    hub: Arc<EventHub>,
    rx: broadcast::Receiver<AppEvent>,
    pending: VecDeque<AppEvent>,
    /// Runs this client saw start but not finish.
    open_runs: HashSet<String>,
    /// The same for sweeps.
    open_sweeps: HashSet<String>,
    /// The same for Monte Carlo analyses.
    open_monte_carlo: HashSet<String>,
    /// The same for regressions.
    open_regressions: HashSet<String>,
    /// The same for auto-tuners.
    open_auto_tunes: HashSet<String>,
}

impl EventStream {
    /// Waits for the next event. Cancel-safe. `None` means no more events can arrive.
    pub async fn next(&mut self) -> Option<AppEvent> {
        loop {
            let event = match self.pending.pop_front() {
                Some(event) => event,
                None => match self.rx.recv().await {
                    Ok(event) => event,
                    Err(RecvError::Lagged(dropped)) => {
                        self.resync(dropped);
                        continue;
                    }
                    Err(RecvError::Closed) => return None,
                },
            };
            match &event {
                AppEvent::RunStarted { run_id, .. } => {
                    self.open_runs.insert(run_id.clone());
                }
                AppEvent::RunFinished { record } => {
                    self.open_runs.remove(&record.run_id);
                }
                AppEvent::SweepUpdated { sweep } if sweep.completed => {
                    self.open_sweeps.remove(&sweep.sweep_id);
                }
                AppEvent::SweepUpdated { sweep } => {
                    self.open_sweeps.insert(sweep.sweep_id.clone());
                }
                AppEvent::MonteCarloUpdated { run } if run.completed => {
                    self.open_monte_carlo.remove(&run.mc_id);
                }
                AppEvent::MonteCarloUpdated { run } => {
                    self.open_monte_carlo.insert(run.mc_id.clone());
                }
                AppEvent::RegressionUpdated { run } if run.completed => {
                    self.open_regressions.remove(&run.reg_id);
                }
                AppEvent::RegressionUpdated { run } => {
                    self.open_regressions.insert(run.reg_id.clone());
                }
                AppEvent::AutoTuneUpdated { run } if run.completed => {
                    self.open_auto_tunes.remove(&run.tune_id);
                }
                AppEvent::AutoTuneUpdated { run } => {
                    self.open_auto_tunes.insert(run.tune_id.clone());
                }
                _ => {}
            }
            return Some(event);
        }
    }

    /// Describes everything in progress again, after everything that was sent before. For a
    /// client that passes the events on to others, when there is a new one among them.
    pub fn replay(&mut self) {
        let hub = Arc::clone(&self.hub);
        // Nothing can be sent meanwhile.
        let state = hub.lock();
        loop {
            match self.rx.try_recv() {
                Ok(event) => self.pending.push_back(event),
                Err(TryRecvError::Lagged(dropped)) => {
                    drop(state);
                    return self.resync(dropped);
                }
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        self.pending.extend(state.snapshot());
    }

    fn resync(&mut self, dropped: u64) {
        let hub = Arc::clone(&self.hub);
        let state = hub.lock();
        // Skip the rest of the backlog too: it is older than the snapshot taken here.
        self.rx = hub.tx.subscribe();
        self.pending.push_back(AppEvent::Error {
            message: format!(
                "event stream fell behind (at least {dropped} events dropped); state was resynchronised, some log lines are missing"
            ),
        });
        let ended = state
            .finished
            .iter()
            .filter(|r| self.open_runs.contains(&r.run_id));
        self.pending
            .extend(ended.map(|record| AppEvent::RunFinished {
                record: record.clone(),
            }));
        let sweeps = state.finished_sweeps.iter();
        let ended = sweeps.filter(|s| self.open_sweeps.contains(&s.sweep_id));
        self.pending
            .extend(ended.map(|sweep| AppEvent::SweepUpdated {
                sweep: sweep.clone(),
            }));
        let monte_carlo = state.finished_monte_carlo.iter();
        let ended = monte_carlo.filter(|run| self.open_monte_carlo.contains(&run.mc_id));
        self.pending
            .extend(ended.map(|run| AppEvent::MonteCarloUpdated { run: run.clone() }));
        let regressions = state.finished_regressions.iter();
        let ended = regressions.filter(|run| self.open_regressions.contains(&run.reg_id));
        self.pending
            .extend(ended.map(|run| AppEvent::RegressionUpdated { run: run.clone() }));
        let auto_tunes = state.finished_auto_tunes.iter();
        let ended = auto_tunes.filter(|run| self.open_auto_tunes.contains(&run.tune_id));
        self.pending
            .extend(ended.map(|run| AppEvent::AutoTuneUpdated { run: run.clone() }));
        self.pending.extend(state.snapshot());
    }
}
