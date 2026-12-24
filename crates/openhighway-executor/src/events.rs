use chrono::Utc;
use openhighway_core::{
    AppEvent, FlowGraph, LogLine, NodeStatus, RunMetrics, RunRecord, SweepRecord,
};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};

/// Events buffered per subscriber before it is considered lagging. Log lines are batched, so
/// this corresponds to minutes of output from a busy run.
const CHANNEL_CAPACITY: usize = 4096;

/// Finished runs, and as many sweeps, remembered so lagging subscribers still learn how theirs
/// ended.
const FINISHED_HISTORY: usize = 64;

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
}

fn remember<T>(finished: &mut VecDeque<T>, record: T) {
    if finished.len() == FINISHED_HISTORY {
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
                remember(&mut self.finished, record.clone());
            }
            AppEvent::SweepUpdated { sweep } => {
                if sweep.completed {
                    self.live_sweeps.remove(&sweep.sweep_id);
                    remember(&mut self.finished_sweeps, sweep.clone());
                } else {
                    let id = sweep.sweep_id.clone();
                    self.live_sweeps.insert(id, sweep.clone());
                }
            }
            _ => {}
        }
    }

    /// Events that bring a new subscriber up to date with the runs and sweeps in progress.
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

    pub(crate) fn subscribe(self: &Arc<Self>) -> EventStream {
        let state = self.lock();
        EventStream {
            rx: self.tx.subscribe(),
            pending: state.snapshot(),
            open_runs: HashSet::new(),
            open_sweeps: HashSet::new(),
            hub: Arc::clone(self),
        }
    }
}

/// One client's stream of `AppEvent`s.
///
/// It starts with a `RunStarted` (current node statuses included) for every run already in
/// progress, and a `SweepUpdated` for every active sweep. A client too slow to keep up loses buffered events, gets an `Error` event saying so,
/// and is then brought up to date the same way, so it never misses that a run has ended.
pub struct EventStream {
    hub: Arc<EventHub>,
    rx: broadcast::Receiver<AppEvent>,
    pending: VecDeque<AppEvent>,
    /// Runs this client saw start but not finish.
    open_runs: HashSet<String>,
    /// The same for sweeps.
    open_sweeps: HashSet<String>,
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
                _ => {}
            }
            return Some(event);
        }
    }

    /// Describes the runs and sweeps in progress again, after everything that was sent before. For a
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
        self.pending.extend(state.snapshot());
    }
}
