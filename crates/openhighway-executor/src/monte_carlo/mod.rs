//! Monte Carlo analyses: many simulations of one corner with random variations, and the statistics of
//! what they measure.
//!
//! An analysis has a directory of its own, `mc_<id>`, with a directory `trial_<index>` for each of
//! its simulations. Like a sweep, it is not part of the run history.

mod stats;

use chrono::Utc;
use openhighway_core::{
    AppEvent, CoreError, LogLine, LogSeverity, MonteCarloRecord, MonteCarloRequest,
    MonteCarloTrial, ProjectManifest, Result,
};
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::{load_monte_carlo, save_monte_carlo, work_dir};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::events::EventHub;
use crate::live_log::LiveLog;
use crate::manager::{lock, new_id};
use crate::run::{LOG_BUFFER, blocking, guarded};
use crate::{ExecContext, ExecutableBackend, MonteCarloPlan, Trial, TrialOutcome};
use stats::statistics;

const MIN_TRIALS: u32 = 2;
const MAX_TRIALS: u32 = 1000;
/// Whatever the request says, since each may be a container.
const MAX_PARALLEL: usize = 64;
/// Simulators have a signed 32-bit seed, for which 0 can mean a different one every time.
const MAX_SEED: u64 = i32::MAX as u64;

/// Pause between two events. They contain all trials so far, so it is longer if there are many.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);
const PUBLISH_INTERVAL_PER_TRIAL: Duration = Duration::from_millis(1);
/// What is lost if the application ends unexpectedly.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);

/// Waveforms that one analysis keeps. A thousand transients would fill the disk.
const MAX_WAVEFORM_BYTES: u64 = 4 << 30;

/// Analyses in progress, by id.
pub(crate) type ActiveMonteCarlo = Arc<Mutex<BTreeMap<String, Handle>>>;

/// How others see an analysis in progress.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) project_id: String,
    pub(crate) record: Arc<Mutex<MonteCarloRecord>>,
    pub(crate) cancel: CancellationToken,
    /// Cancelled as soon as the next one may start.
    pub(crate) ended: CancellationToken,
}

/// The same for the same seed of the analysis, and different for all trials.
fn trial_seed(seed: u64, index: u32) -> u64 {
    (seed % MAX_SEED + u64::from(index) - 1) % MAX_SEED + 1
}

/// What an analysis does, after everything about the request has been checked.
pub(crate) struct MonteCarlo {
    record: MonteCarloRecord,
    handle: Handle,
    plan: MonteCarloPlan,
    /// Something that the user may not expect, apart from what the results tell.
    notes: Vec<String>,
    waveform_bytes: u64,
    max_parallel: usize,
    job: Arc<Job>,
}

/// What all trials have in common.
struct Job {
    request: MonteCarloRequest,
    project: Arc<ProjectManifest>,
    backend: Arc<dyn ExecutableBackend>,
    runtime: Arc<dyn ExecutionRuntime>,
    workspace_root: PathBuf,
    hub: Arc<EventHub>,
    /// Relative to the workspace.
    dir: String,
    mc_id: String,
    cancel: CancellationToken,
}

impl MonteCarlo {
    pub(crate) fn new(
        mut request: MonteCarloRequest,
        backend: Arc<dyn ExecutableBackend>,
        runtime: Arc<dyn ExecutionRuntime>,
        workspace_root: PathBuf,
        hub: Arc<EventHub>,
    ) -> Result<Self> {
        if request.trials < MIN_TRIALS {
            return Err(CoreError::Config(format!(
                "a Monte Carlo analysis needs at least {MIN_TRIALS} trials"
            )));
        }
        request.trials = request.trials.min(MAX_TRIALS);
        request.corner = request.corner.trim().into();
        let plan = backend.plan_monte_carlo(&request)?;
        backend.generate_config(&request.project)?;

        let mc_id = new_id("mc");
        let record = MonteCarloRecord {
            mc_id: mc_id.clone(),
            project_id: request.project.id.clone(),
            corner: request.corner.clone(),
            mode: request.mode,
            seed: request.seed,
            total_trials: request.trials,
            completed_trials: 0,
            passed_trials: 0,
            overall_yield_pct: 0.0,
            started_at: Utc::now(),
            finished_at: None,
            completed: false,
            cancelled: false,
            warning: plan.warning.clone(),
            stats: vec![],
            trials: vec![],
        };
        let handle = Handle {
            project_id: record.project_id.clone(),
            record: Arc::new(Mutex::new(record.clone())),
            cancel: CancellationToken::new(),
            ended: CancellationToken::new(),
        };
        let max_parallel = request
            .max_parallel
            .map_or(plan.max_parallel, |n| n as usize);
        Ok(Self {
            notes: plan.warning.iter().cloned().collect(),
            waveform_bytes: 0,
            max_parallel: max_parallel.clamp(1, MAX_PARALLEL),
            job: Arc::new(Job {
                project: Arc::new(request.project.clone()),
                dir: format!("{}/mc_{mc_id}", work_dir(&record.project_id)),
                request,
                backend,
                runtime,
                workspace_root,
                hub,
                mc_id,
                cancel: handle.cancel.clone(),
            }),
            record,
            handle,
            plan,
        })
    }

    pub(crate) fn record(&self) -> &MonteCarloRecord {
        &self.record
    }

    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Runs all trials. The record of the handle and the saved one are kept up to date, and changes
    /// are published.
    pub(crate) async fn execute(mut self, active: ActiveMonteCarlo) {
        self.save().await;
        self.publish();
        match Arc::clone(&self.job).prepare().await {
            Ok(note) => {
                self.notes.extend(note);
                self.run_trials().await;
            }
            Err(CoreError::Cancelled) => {}
            Err(e) => {
                let message = format!("The Monte Carlo analysis could not start: {e}");
                self.job.hub.publish(AppEvent::Error {
                    message: message.clone(),
                });
                self.notes.push(message);
            }
        }

        // Unless everything had finished already.
        let is_complete = self.record.completed_trials == self.record.total_trials;
        self.record.cancelled = self.job.cancel.is_cancelled() && !is_complete;
        self.record.completed = true;
        self.record.finished_at = Some(Utc::now());
        self.evaluate();
        *lock(&self.handle.record) = self.record.clone();
        self.save().await;
        // Release the project first, so a client may start the next one on the last event.
        lock(&active).remove(&self.record.mc_id);
        self.job
            .hub
            .publish(AppEvent::MonteCarloUpdated { run: self.record });
        self.handle.ended.cancel();
    }

    async fn run_trials(&mut self) {
        let interval = PUBLISH_INTERVAL + PUBLISH_INTERVAL_PER_TRIAL * self.record.total_trials;
        let (mut published, mut saved) = (Instant::now(), Instant::now());
        let mut waiting = 1..=self.record.total_trials;
        let mut running = JoinSet::new();
        loop {
            while running.len() < self.max_parallel && !self.job.cancel.is_cancelled() {
                let Some(index) = waiting.next() else { break };
                running.spawn(Arc::clone(&self.job).run_trial(index));
            }
            let trial = match running.join_next().await {
                Some(Ok(Some(trial))) => trial,
                // It was cancelled, or the application ends.
                Some(_) => continue,
                None => break,
            };
            self.add(trial).await;
            if published.elapsed() >= interval {
                self.publish();
                published = Instant::now();
            }
            if saved.elapsed() >= SAVE_INTERVAL {
                self.evaluate();
                self.save().await;
                saved = Instant::now();
            }
        }
    }

    async fn add(&mut self, mut trial: MonteCarloTrial) {
        if self.waveform_bytes > MAX_WAVEFORM_BYTES {
            let paths = std::mem::take(&mut trial.raw_paths).into_iter();
            let paths: Vec<PathBuf> = paths
                .map(|path| self.job.workspace_root.join(path))
                .collect();
            let removed = blocking(move || {
                let mut results = paths.iter().map(std::fs::remove_file);
                Ok(results.try_for_each(|result| result)?)
            });
            let _ = removed.await;
        } else {
            let root = self.job.workspace_root.clone();
            let paths = trial.raw_paths.clone();
            let size = blocking(move || {
                let files = paths.iter().map(|path| root.join(path).metadata());
                Ok(files.flatten().map(|file| file.len()).sum::<u64>())
            });
            self.waveform_bytes += size.await.unwrap_or(0);
            if self.waveform_bytes > MAX_WAVEFORM_BYTES {
                self.notes.push(format!(
                    "The waveforms of the first {} trials take more than {} GB, so those of the others are not kept.",
                    self.record.trials.len() + 1,
                    MAX_WAVEFORM_BYTES >> 30
                ));
            }
        }
        self.record.completed_trials += 1;
        self.record.passed_trials += u32::from(trial.passed);
        let after = |other: &MonteCarloTrial| other.index < trial.index;
        let position = self.record.trials.partition_point(after);
        self.record.trials.insert(position, trial);
    }

    /// Calculates everything that depends on the trials.
    fn evaluate(&mut self) {
        let has_limits = has_limits(self.plan.specs.values().map(|spec| (spec.min, spec.max)));
        let yield_warnings = evaluate_yield(&mut self.record, has_limits);
        let record = &mut self.record;
        let project = &self.job.project;
        record.stats = statistics(&record.trials, &self.plan.specs, |name| {
            self.job.backend.quantity_unit(project, name)
        });

        let mut warnings = yield_warnings;
        warnings.extend(self.notes.iter().cloned());
        let mut failed = record.trials.iter().filter(|trial| !trial.succeeded);
        if let Some(first) = failed.next() {
            warnings.push(format!(
                "{} of {} trials failed, #{} for example: {}",
                failed.count() + 1,
                record.completed_trials,
                first.index,
                first.error.as_deref().unwrap_or("unknown error")
            ));
        }
        let has_samples = record.stats.iter().any(|stats| stats.sample_count >= 2);
        if has_samples {
            let measured = |name: &&String| record.stats.iter().any(|stats| stats.name == **name);
            let missing = self.plan.specs.keys().filter(|name| !measured(name));
            let missing: Vec<&str> = missing.map(String::as_str).collect();
            if !missing.is_empty() {
                warnings.push(format!("{UNMEASURED}: {}.", missing.join(", ")));
            }
            if record.stats.iter().all(|stats| stats.std_dev == 0.0) {
                warnings.push(format!(
                    "All trials have the same results, so there was no statistical variation. {}",
                    self.plan.no_variation
                ));
            }
        }
        record.warning = (!warnings.is_empty()).then(|| warnings.join(" "));
    }

    fn publish(&mut self) {
        self.evaluate();
        *lock(&self.handle.record) = self.record.clone();
        self.job.hub.publish(AppEvent::MonteCarloUpdated {
            run: self.record.clone(),
        });
    }

    async fn save(&self) {
        let (root, record) = (self.job.workspace_root.clone(), self.record.clone());
        if let Err(e) = blocking(move || save_monte_carlo(&root, &record)).await {
            self.job.hub.publish(AppEvent::Error {
                message: format!(
                    "Monte Carlo analysis '{}' could not be saved: {e}",
                    self.record.mc_id
                ),
            });
        }
    }
}

const UNMEASURED: &str = "Specifications that no trial measured";
const NO_LIMITS: &str = "No specification limits configured; overall yield is not evaluated.";

/// Whether anything can fail its specification. Limits are the lowest and the highest value.
fn has_limits(mut specs: impl Iterator<Item = (Option<f64>, Option<f64>)>) -> bool {
    specs.any(|(min, max)| min.is_some() || max.is_some())
}

/// Calculates the yield. Returns warnings if it does not mean what it seems to.
fn evaluate_yield(record: &mut MonteCarloRecord, has_limits: bool) -> Vec<String> {
    let is_evaluated = has_limits && record.completed_trials > 0;
    record.overall_yield_pct = if is_evaluated {
        100.0 * f64::from(record.passed_trials) / f64::from(record.completed_trials)
    } else {
        0.0
    };
    let mut warnings = Vec::new();
    if !has_limits {
        warnings.push(NO_LIMITS.to_string());
    }
    if record.cancelled && record.completed_trials < record.total_trials {
        warnings.push(format!(
            "Cancelled after {} of {} trials; yield reflects completed trials only.",
            record.completed_trials, record.total_trials
        ));
    }
    warnings
}

impl Job {
    fn context(&self, cancel: CancellationToken) -> (ExecContext, mpsc::Receiver<LogLine>) {
        let (log_tx, log_rx) = mpsc::channel(LOG_BUFFER);
        let ctx = ExecContext {
            run_id: self.mc_id.clone(),
            project: Arc::clone(&self.project),
            runtime: Arc::clone(&self.runtime),
            cancel,
            workspace_root: self.workspace_root.clone(),
            node_id: None,
            log_tx,
        };
        (ctx, log_rx)
    }

    async fn prepare(self: Arc<Self>) -> Result<Option<String>> {
        let (ctx, log) = self.context(self.cancel.clone());
        let job = Arc::clone(&self);
        let prepare = guarded(&self.cancel, async move {
            let status = job.runtime.health_check().await?;
            ctx.log(LogSeverity::Info, status).await;
            let (backend, dir) = (&job.backend, &job.dir);
            backend.prepare_monte_carlo(&ctx, &job.request, dir).await
        });
        let (hub, root) = (Arc::clone(&self.hub), self.workspace_root.clone());
        let mut shown = LiveLog::create("monte_carlo", hub, &self.project.id, root).await;
        let (result, error) = tokio::join!(prepare, last_error(log, Some(&mut shown)));
        result.map_err(|e| with_details(e, error))
    }

    /// None if it was cancelled.
    async fn run_trial(self: Arc<Self>, index: u32) -> Option<MonteCarloTrial> {
        let trial = Trial {
            index,
            seed: trial_seed(self.request.seed, index),
            dir: format!("{}/trial_{index}", self.dir),
        };
        let cancel = self.cancel.child_token();
        let (ctx, log) = self.context(cancel.clone());
        let (job, own) = (Arc::clone(&self), trial.clone());
        let simulation = guarded(&cancel, async move {
            job.backend.run_trial(&ctx, &job.request, &own).await
        });
        let (result, error) = tokio::join!(simulation, last_error(log, None));
        let (outcome, error) = match result {
            Ok(outcome) => (outcome, None),
            Err(CoreError::Cancelled) => return None,
            Err(e) => (
                TrialOutcome::default(),
                Some(with_details(e, error).to_string()),
            ),
        };
        let root = self.workspace_root.clone();
        let raw_paths = blocking(move || Ok(raw_files(&root, &trial.dir)?)).await;
        let mut measurements = outcome.measurements;
        // JSON has no other numbers.
        measurements.retain(|_, value| value.is_finite());
        Some(MonteCarloTrial {
            index,
            seed: trial.seed,
            succeeded: error.is_none(),
            passed: error.is_none() && outcome.passed,
            error,
            measurements,
            raw_paths: raw_paths.unwrap_or_default(),
        })
    }
}

/// Reads a log to its end, and shows it if there is one for clients. That of every trial would be too much.
/// Returns the last line of a tool that tells about an error.
async fn last_error(
    mut log: mpsc::Receiver<LogLine>,
    mut shown: Option<&mut LiveLog>,
) -> Option<String> {
    let mut error = None;
    while let Some(line) = log.recv().await {
        if let Some(shown) = &mut shown {
            shown.add(vec![(line.severity, line.text.clone())]).await;
        }
        let text = line.text.trim();
        let is_error = line.severity == LogSeverity::Error
            || ["[ERROR]", "Error"]
                .iter()
                .any(|start| text.starts_with(start));
        if is_error {
            error = Some(text.trim_start_matches("[ERROR]").trim().to_string());
        }
    }
    error
}

/// Backends often only know the exit code of a tool.
fn with_details(error: CoreError, details: Option<String>) -> CoreError {
    match (error, details) {
        (CoreError::Backend { backend, message }, Some(details)) if !message.contains(&details) => {
            CoreError::Backend {
                backend,
                message: format!("{message}: {details}"),
            }
        }
        (error, _) => error,
    }
}

fn raw_files(workspace_root: &Path, dir: &str) -> std::io::Result<Vec<String>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(workspace_root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str().filter(|name| name.ends_with(".raw"))
            && entry.file_type()?.is_file()
        {
            paths.push(format!("{dir}/{name}"));
        }
    }
    paths.sort();
    Ok(paths)
}

/// Evaluates the yield of a saved analysis again, for those that were interrupted, and those of
/// versions that reported 100 % without any limit.
fn update_yield(run: &mut MonteCarloRecord) {
    let warning = run.warning.take().unwrap_or_default();
    // Statistics only have what was measured.
    let is_limited = run.stats.is_empty()
        || warning.contains(UNMEASURED)
        || has_limits(run.stats.iter().map(|s| (s.limit_min, s.limit_max)));
    let mut warnings = evaluate_yield(run, is_limited);
    warnings.retain(|new| !warning.contains(new));
    warnings.extend((!warning.is_empty()).then_some(warning));
    run.warning = (!warnings.is_empty()).then(|| warnings.join(" "));
}

/// Analyses of a project, the latest one last. `active` must have been read before the saved ones.
pub(crate) fn saved_monte_carlo(
    workspace_root: &Path,
    project_id: &str,
    active: Vec<MonteCarloRecord>,
) -> Result<Vec<MonteCarloRecord>> {
    let mut runs = load_monte_carlo(workspace_root, project_id)?;
    for run in &mut runs {
        if !run.completed {
            // Interrupted by the end of the application.
            run.completed = true;
            run.cancelled = true;
        }
        update_yield(run);
    }
    for current in active {
        runs.retain(|run| run.mc_id != current.mc_id);
        runs.push(current);
    }
    runs.sort_by_key(|run| run.started_at);
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn seeds_are_valid_repeatable_and_different() {
        assert_eq!(trial_seed(42, 1), 43);
        assert_eq!(trial_seed(42, 30), 72);
        for seed in [0, 1, MAX_SEED - 5, MAX_SEED, MAX_SEED + 1, u64::MAX] {
            let seeds: HashSet<u64> = (1..=MAX_TRIALS).map(|i| trial_seed(seed, i)).collect();
            assert_eq!(seeds.len(), MAX_TRIALS as usize);
            assert!(seeds.iter().all(|seed| (1..=MAX_SEED).contains(seed)));
        }
    }
}
