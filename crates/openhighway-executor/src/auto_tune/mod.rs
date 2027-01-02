//! The auto-tuner: runs a flow again and again, and changes a few settings after each trial depending
//! on what it measured.
//!
//! Like the points of a sweep, trials are not part of the run history. Each has a run directory of its
//! own, `<project id>-<tune id>-<index>`.

mod search;
#[cfg(test)]
mod tests;

use chrono::Utc;
use openhighway_core::{
    AppEvent, AutoTuneKnob, AutoTuneObjective, AutoTuneRecord, AutoTuneRequest, AutoTuneTrial,
    ConfigField, ConfigFieldType, CoreError, ProjectManifest, Result, SweepPointStatus,
};
use openhighway_rtl::small_design_utilization;
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::{Workspace, load_auto_tunes, save_auto_tune};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::ExecutableBackend;
use crate::events::EventHub;
use crate::failure::is_infrastructure_error;
use crate::manager::{lock, new_id};
use crate::run::{blocking, plan_waves};
use crate::sweep::{Outcome, Point, Update, slim};
use search::{Ended, Knob, Next, Role, Search};

const CLOCK_KEYS: [&str; 2] = ["clock_period_ns", "CLOCK_PERIOD"];
const UTILIZATION_KEYS: [&str; 2] = ["core_utilization", "FP_CORE_UTIL"];
/// What the tools use if a project does not say.
const DEFAULT_UTILIZATION: f64 = 50.0;
/// Lowest and highest utilization that is tried by default, and the step.
const UTILIZATION_RANGE: [f64; 3] = [10.0, 80.0, 5.0];

/// Auto-tuners in progress, by id.
pub(crate) type ActiveAutoTunes = Arc<Mutex<BTreeMap<String, Handle>>>;

/// How others see an auto-tuner in progress.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) project_id: String,
    pub(crate) record: Arc<Mutex<AutoTuneRecord>>,
    pub(crate) cancel: CancellationToken,
    /// Cancelled as soon as the next one may start.
    pub(crate) ended: CancellationToken,
}

/// What an auto-tuner does, after everything about the request has been checked.
pub(crate) struct AutoTune {
    record: AutoTuneRecord,
    handle: Handle,
    search: Search,
    settings: Vec<Setting>,
    project: ProjectManifest,
    target_node_id: Option<String>,
    /// Nodes that do not depend on others.
    first_nodes: Vec<String>,
    backend: Arc<dyn ExecutableBackend>,
    runtime: Arc<dyn ExecutionRuntime>,
    workspace_root: PathBuf,
    hub: Arc<EventHub>,
}

/// How the value of a knob gets into the project.
struct Setting {
    field: ConfigField,
    /// The project does not say, so this is only what the tools are supposed to use.
    guess: Option<f64>,
}

fn role_of(key: &str) -> Role {
    match key {
        _ if CLOCK_KEYS.contains(&key) => Role::Clock,
        _ if UTILIZATION_KEYS.contains(&key) => Role::Utilization,
        _ => Role::Other,
    }
}

/// Lowest and highest value of a number. None if a setting is something else.
fn limits(field: &ConfigField) -> Option<[f64; 2]> {
    let or = |limit: Option<f64>, other| limit.unwrap_or(other);
    match field.field_type {
        ConfigFieldType::Integer { min, max } => Some([
            or(min.map(|min| min as f64), f64::NEG_INFINITY),
            or(max.map(|max| max as f64), f64::INFINITY),
        ]),
        ConfigFieldType::Float { min, max, .. } => {
            Some([or(min, f64::NEG_INFINITY), or(max, f64::INFINITY)])
        }
        _ => None,
    }
}

/// The number that a project has for a setting, or else the default.
fn configured(project: &ProjectManifest, field: &ConfigField) -> Option<f64> {
    let number = |value: &Value| match value {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    };
    let own = project.config.get(&field.key).and_then(number);
    let value: Option<f64> = own.or_else(|| field.default_value.as_ref().and_then(number));
    value.filter(|value| value.is_finite())
}

/// The utilization that leaves enough room for the power grid, if the design is so small that the one that
/// the search would start with is too high.
fn roomy_utilization(
    workspace: &Workspace,
    project: &ProjectManifest,
    field: &ConfigField,
) -> Option<f64> {
    if role_of(&field.key) != Role::Utilization {
        return None;
    }
    let start = configured(project, field).unwrap_or(DEFAULT_UTILIZATION);
    let small = small_design_utilization(workspace, project, start)?;
    Some(f64::from(small.utilization)).filter(|utilization| *utilization < start)
}

fn json(field: &ConfigField, value: f64) -> Value {
    match field.field_type {
        ConfigFieldType::Integer { .. } => Value::from(value.round() as i64),
        _ => Value::from(value),
    }
}

/// 1, 2, or 5 times a power of ten that is not above a value.
fn round_step(value: f64) -> f64 {
    let power = 10f64.powf(value.log10().floor());
    let mut factors = [5.0, 2.0, 1.0].into_iter();
    let factor = factors.find(|factor| factor * power <= value * 1.001);
    let step = factor.unwrap_or(1.0) * power;
    (step * 1e6).round() / 1e6
}

/// A knob that suits a project, if this is one of the settings that are changed by default. `roomy` is the
/// utilization that a small design needs.
fn default_knob(
    project: &ProjectManifest,
    field: &ConfigField,
    roomy: Option<f64>,
) -> Option<AutoTuneKnob> {
    let [lowest, highest] = limits(field)?;
    let [min, max, step] = match role_of(&field.key) {
        Role::Clock => {
            let period = configured(project, field).filter(|period| *period > 0.0)?;
            let step = round_step(period / 50.0).max(1e-3);
            let on_grid = |value: f64| ((value / step).round() * step * 1e6).round() / 1e6;
            // First guesses can be far too fast.
            [
                on_grid(period * 0.3).max(step),
                on_grid(period * 10.0),
                step,
            ]
        }
        Role::Utilization => {
            let [min, max, step] = UTILIZATION_RANGE;
            [roomy.map_or(min, |roomy| roomy.min(min)), max, step]
        }
        Role::Other => return None,
    };
    Some(AutoTuneKnob {
        key: field.key.clone(),
        label: field.label.clone(),
        min: min.max(lowest),
        max: max.min(highest),
        step,
    })
}

/// Checks the limits of a knob on its own.
fn check(knob: &AutoTuneKnob, field: &ConfigField, backend_id: &str) -> Result<()> {
    let problem = |text: String| Err(CoreError::Config(format!("knob '{}' {text}", knob.key)));
    let Some([lowest, highest]) = limits(field) else {
        return problem(format!("is not a number in backend '{backend_id}'"));
    };
    let AutoTuneKnob { min, max, step, .. } = *knob;
    if ![min, max, step].iter().all(|value| value.is_finite()) || min >= max {
        return problem(format!(
            "needs a minimum below its maximum, not {min} and {max}"
        ));
    }
    if step <= 0.0 {
        return problem(format!("needs a step above zero, not {step}"));
    }
    if min < lowest || max > highest {
        return problem(format!(
            "can only have values from {lowest} to {highest}, not {min} to {max}"
        ));
    }
    let is_integer = matches!(field.field_type, ConfigFieldType::Integer { .. });
    if is_integer && [min, max, step].iter().any(|value| value.fract() != 0.0) {
        return problem("only has whole numbers, also as its step".into());
    }
    Ok(())
}

impl AutoTune {
    /// Reads files of the project, so it must not be called where nothing may block.
    pub(crate) fn new(
        request: AutoTuneRequest,
        backend: Arc<dyn ExecutableBackend>,
        runtime: Arc<dyn ExecutionRuntime>,
        workspace_root: PathBuf,
        hub: Arc<EventHub>,
    ) -> Result<Self> {
        let AutoTuneRequest {
            project,
            objective,
            max_trials,
            mut knobs,
            target_node_id,
            require_drc_clean,
            require_timing_clean,
            require_specs_met: _,
        } = request;
        let backend_id = &project.backend_id;
        let schema = backend.config_schema();
        let fields: Vec<&ConfigField> = schema.sections.iter().flat_map(|s| &s.fields).collect();
        if !fields
            .iter()
            .any(|field| role_of(&field.key) != Role::Other)
        {
            return Err(CoreError::Config(format!(
                "the auto-tuner is for digital flows, and backend '{backend_id}' has neither a clock period nor a utilization"
            )));
        }
        // Mistakes of the project itself come first.
        backend.generate_config(&project)?;
        let graph = backend.build_flow_graph(&project)?;
        let waves = plan_waves(&graph, target_node_id.as_deref())?;
        // Settings are ignored in some projects, for example the utilization if there is a die area.
        let has_effect = |knob: &AutoTuneKnob, field: &ConfigField| -> Result<bool> {
            let with = |value: f64| {
                let mut project = project.clone();
                project.config.insert(knob.key.clone(), json(field, value));
                backend.generate_config(&project).map(|config| config.files)
            };
            Ok(with(knob.min)? != with(knob.max)?)
        };

        let workspace = Workspace::open(&workspace_root)?;
        let roomy = |field: &ConfigField| roomy_utilization(&workspace, &project, field);

        let is_chosen = !knobs.is_empty();
        if !is_chosen {
            for field in &fields {
                if let Some(knob) = default_knob(&project, field, roomy(field))
                    && has_effect(&knob, field)?
                {
                    knobs.push(knob);
                }
            }
        }
        let (mut settings, mut searched) = (Vec::new(), Vec::new());
        for knob in &mut knobs {
            knob.key = knob.key.trim().into();
            let Some(field) = fields.iter().find(|field| field.key == knob.key) else {
                return Err(CoreError::Config(format!(
                    "'{}' is not a setting of backend '{backend_id}'",
                    knob.key
                )));
            };
            if settings
                .iter()
                .any(|other: &Setting| other.field.key == knob.key)
            {
                return Err(CoreError::Config(format!(
                    "knob '{}' is given twice",
                    knob.key
                )));
            }
            check(knob, field, backend_id)?;
            if is_chosen && !has_effect(knob, field)? {
                return Err(CoreError::Config(format!(
                    "'{}' has no effect in this project: other settings, such as a die area or constraints of your own, replace it",
                    knob.key
                )));
            }
            if knob.label.trim().is_empty() {
                knob.label = field.label.clone();
            }
            let role = role_of(&knob.key);
            let value = configured(&project, field);
            let roomy = roomy(field);
            let is_set = project.config.contains_key(&knob.key);
            let start = match (value, roomy.filter(|_| !is_set)) {
                (_, Some(roomy)) if roomy >= knob.min => roomy,
                (Some(value), _) => value,
                (None, _) if role == Role::Utilization => DEFAULT_UTILIZATION,
                (None, _) => (knob.min + knob.max) / 2.0,
            };
            settings.push(Setting {
                field: (*field).clone(),
                guess: value.is_none().then_some(start),
            });
            searched.push(Knob {
                label: knob.label.trim().into(),
                unit: field.unit.clone().unwrap_or_default(),
                role,
                min: knob.min,
                max: knob.max,
                step: knob.step,
                start,
                roomy,
            });
        }
        let needed = match objective {
            AutoTuneObjective::MaxFmax => Some((Role::Clock, "maximum frequency", "clock period")),
            AutoTuneObjective::MinArea => {
                Some((Role::Utilization, "minimum area", "core utilization"))
            }
            _ => None,
        };
        if let Some((role, objective, name)) = needed
            && !searched.iter().any(|knob| knob.role == role)
        {
            return Err(CoreError::Config(match is_chosen {
                true => format!("the objective {objective} needs the {name} as a knob"),
                false => format!(
                    "the objective {objective} needs the {name}, which has no effect in this project: other settings, such as a die area or constraints of your own, replace it"
                ),
            }));
        }
        if searched.is_empty() {
            return Err(CoreError::Config(
                "neither the clock period nor the utilization has an effect in this project. Choose other knobs".into(),
            ));
        }

        let record = AutoTuneRecord {
            tune_id: new_id("tune"),
            project_id: project.id.clone(),
            backend_id: project.backend_id.clone(),
            pdk: project.pdk.clone(),
            objective,
            knobs,
            max_trials: max_trials.clamp(2, 50),
            completed_trials: 0,
            best_trial_index: None,
            best_overrides: BTreeMap::new(),
            converged: false,
            started_at: Utc::now(),
            finished_at: None,
            completed: false,
            cancelled: false,
            trials: Vec::new(),
        };
        Ok(Self {
            handle: Handle {
                project_id: project.id.clone(),
                record: Arc::new(Mutex::new(record.clone())),
                cancel: CancellationToken::new(),
                ended: CancellationToken::new(),
            },
            record,
            search: Search::new(
                objective,
                searched,
                [require_timing_clean, require_drc_clean],
                target_node_id.is_some(),
                is_chosen,
            ),
            settings,
            project,
            target_node_id,
            first_nodes: waves.into_iter().next().unwrap_or_default(),
            backend,
            runtime,
            workspace_root,
            hub,
        })
    }

    pub(crate) fn record(&self) -> &AutoTuneRecord {
        &self.record
    }

    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Runs one trial after the other. The record of the handle and the saved one are kept up to date,
    /// and changes are published.
    pub(crate) async fn execute(mut self, active: ActiveAutoTunes) {
        self.save().await;
        while !self.handle.cancel.is_cancelled() {
            match self.search.next() {
                Next::Converged => {
                    self.record.converged = true;
                    break;
                }
                Next::Try { point, rationale }
                    if self.record.completed_trials < self.record.max_trials =>
                {
                    self.run(point, rationale).await;
                }
                Next::Try { .. } | Next::GiveUp => break,
            }
        }
        // Unless it had just found the best settings.
        self.record.cancelled = self.handle.cancel.is_cancelled() && !self.record.converged;
        self.record.completed = true;
        self.record.finished_at = Some(Utc::now());
        *lock(&self.handle.record) = self.record.clone();
        self.save().await;
        // Release the project first, so a client may start the next one on the last event.
        lock(&active).remove(&self.record.tune_id);
        self.hub
            .publish(AppEvent::AutoTuneUpdated { run: self.record });
        self.handle.ended.cancel();
    }

    /// Settings of a point, except for those that were left to the tools.
    fn overrides(&self, point: &[f64]) -> BTreeMap<String, Value> {
        let settings = self.settings.iter().zip(point);
        let settings = settings.filter(|(setting, value)| setting.guess != Some(**value));
        settings
            .map(|(setting, value)| (setting.field.key.clone(), json(&setting.field, *value)))
            .collect()
    }

    async fn run(&mut self, point: Vec<f64>, rationale: String) {
        let index = self.record.trials.len();
        let overrides = self.overrides(&point);
        let mut project = self.project.clone();
        project.id = format!("{}-{}-{}", project.id, self.record.tune_id, index + 1);
        project.config.extend(overrides.clone());
        self.record.trials.push(AutoTuneTrial {
            index: index as u32 + 1,
            overrides,
            rationale,
            status: SweepPointStatus::Running,
            score: None,
            constraints_met: false,
            metrics: None,
            duration_ms: None,
            error: None,
        });
        self.publish();
        let run = Point {
            index,
            project,
            target_node_id: self.target_node_id.clone(),
            backend: Arc::clone(&self.backend),
            runtime: Arc::clone(&self.runtime),
            workspace_root: self.workspace_root.clone(),
            cancel: self.handle.cancel.child_token(),
        };
        let (tx, mut updates) = mpsc::channel(64);
        let running = tokio::spawn(run.execute(tx));
        while let Some(update) = updates.recv().await {
            match update {
                Update::Started { .. } => continue,
                Update::Measured { metrics, .. } => {
                    self.record.trials[index].metrics = slim(metrics);
                    self.publish();
                }
                Update::Finished {
                    outcome,
                    duration_ms,
                    ..
                } => {
                    self.record.trials[index].duration_ms = Some(duration_ms);
                    self.finish(index, point, outcome);
                    break;
                }
            }
        }
        let _ = running.await;
        self.save().await;
        self.publish();
    }

    /// Judges a trial that has ended.
    fn finish(&mut self, index: usize, point: Vec<f64>, outcome: Outcome) {
        let trial = &mut self.record.trials[index];
        trial.status = outcome.status;
        // Other settings are no remedy if the tools cannot run at all, so neither try nor suggest them.
        let error = outcome.error.as_deref();
        let could_run = !error.is_some_and(is_infrastructure_error);
        let failed_node = outcome.failed_node.filter(|_| could_run);
        trial.error = outcome.error;
        if failed_node.is_some()
            && let Some(advice) = self.search.advice(&point)
        {
            let error = trial.error.take().unwrap_or_default();
            trial.error = Some(match error.contains('\n') {
                true => format!("{error}\n{advice}"),
                false => format!("{}. {advice}", error.trim_end_matches('.')),
            });
        }
        let digital = outcome.metrics.digital.clone();
        trial.metrics = slim(outcome.metrics);
        if outcome.status == SweepPointStatus::Cancelled {
            return;
        }
        let ended = match outcome.status {
            SweepPointStatus::Succeeded => Ended::Measured(digital.unwrap_or_default()),
            _ => Ended::Failed(failed_node.map(|node| {
                let is_first = self.first_nodes.contains(&node);
                (node, is_first)
            })),
        };
        let verdict = self.search.add(point, ended);
        trial.score = verdict.score;
        trial.constraints_met = verdict.constraints_met;
        if let Some(missing) = verdict.missing {
            trial.error = Some(format!(
                "The tools did not report the {missing}, which this search needs"
            ));
        }
        self.record.completed_trials += 1;
        if let Some(best) = self.search.best() {
            let best = &self.record.trials[best];
            self.record.best_trial_index = Some(best.index);
            self.record.best_overrides = best.overrides.clone();
        }
    }

    fn publish(&self) {
        *lock(&self.handle.record) = self.record.clone();
        self.hub.publish(AppEvent::AutoTuneUpdated {
            run: self.record.clone(),
        });
    }

    async fn save(&self) {
        let (root, record) = (self.workspace_root.clone(), self.record.clone());
        if let Err(e) = blocking(move || save_auto_tune(&root, &record)).await {
            self.hub.publish(AppEvent::Error {
                message: format!(
                    "auto-tuner '{}' could not be saved: {e}",
                    self.record.tune_id
                ),
            });
        }
    }
}

/// Auto-tuners of a project, the latest one last. `active` must have been read before the saved ones.
pub(crate) fn saved_auto_tunes(
    workspace_root: &Path,
    project_id: &str,
    active: Vec<AutoTuneRecord>,
) -> Result<Vec<AutoTuneRecord>> {
    let mut tunes = load_auto_tunes(workspace_root, project_id)?;
    for tune in tunes.iter_mut().filter(|tune| !tune.completed) {
        // Interrupted by the end of the application.
        tune.completed = true;
        tune.cancelled = true;
        for trial in &mut tune.trials {
            if trial.status == SweepPointStatus::Running {
                trial.status = SweepPointStatus::Cancelled;
            }
        }
    }
    for current in active {
        tunes.retain(|tune| tune.tune_id != current.tune_id);
        tunes.push(current);
    }
    tunes.sort_by_key(|tune| tune.started_at);
    Ok(tunes)
}
