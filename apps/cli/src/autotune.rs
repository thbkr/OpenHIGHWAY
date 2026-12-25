//! `openhighway autotune`: looks for better settings of a flow, one run after the other.

use clap::{Args, ValueEnum};
use openhighway_core::{
    AppEvent, AutoTuneKnob, AutoTuneObjective, AutoTuneRecord, AutoTuneRequest, AutoTuneTrial,
    CoreError, SweepPointStatus,
};
use openhighway_workspace::read_project;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::run::{INTERRUPTED, metric_lines, stop_requested};
use crate::verify::exit_code;
use crate::{Error, WorkspaceArgs, run_manager};

#[derive(Args)]
pub(crate) struct AutoTuneArgs {
    /// Project file (.ohw, or .json of earlier versions)
    project: PathBuf,
    /// What to look for
    #[arg(long, value_enum, default_value = "close-timing")]
    objective: Objective,
    /// Runs of the flow at most, from 2 to 50
    #[arg(long, value_name = "N", default_value_t = 8)]
    trials: u32,
    /// Setting that may be changed, with its limits and its step, e.g. `clock_period_ns=2:10:0.1`. May
    /// be repeated [default: clock period and core utilization]
    #[arg(long = "knob", value_name = "KEY=MIN:MAX:STEP", value_parser = parse_knob)]
    knobs: Vec<AutoTuneKnob>,
    /// Only run this node and the ones it depends on
    #[arg(long, value_name = "NODE")]
    to: Option<String>,
    /// Accept results with timing violations
    #[arg(long)]
    allow_timing_violations: bool,
    /// Accept results with DRC violations
    #[arg(long)]
    allow_drc_violations: bool,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    /// Print every event as a line of JSON, as sent by the server
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Objective {
    CloseTiming,
    MaxFmax,
    MinArea,
    MinPower,
    BalancedPpa,
}

impl From<Objective> for AutoTuneObjective {
    fn from(objective: Objective) -> Self {
        match objective {
            Objective::CloseTiming => Self::CloseTiming,
            Objective::MaxFmax => Self::MaxFmax,
            Objective::MinArea => Self::MinArea,
            Objective::MinPower => Self::MinPower,
            Objective::BalancedPpa => Self::BalancedPpa,
        }
    }
}

fn parse_knob(text: &str) -> Result<AutoTuneKnob, String> {
    let expected = "expected KEY=MIN:MAX:STEP";
    let (key, limits) = text.split_once('=').ok_or(expected)?;
    let numbers = limits.split(':').map(|number| number.trim().parse());
    let numbers: Vec<f64> = numbers.collect::<Result<_, _>>().map_err(|_| expected)?;
    let [min, max, step] = numbers[..] else {
        return Err(expected.into());
    };
    Ok(AutoTuneKnob {
        key: key.trim().into(),
        label: String::new(),
        min,
        max,
        step,
    })
}

pub(crate) async fn run(args: AutoTuneArgs) -> Result<ExitCode, Error> {
    let request = AutoTuneRequest {
        project: read_project(&args.project)?,
        objective: args.objective.into(),
        max_trials: args.trials,
        knobs: args.knobs,
        target_node_id: args.to,
        require_drc_clean: !args.allow_drc_violations,
        require_timing_clean: !args.allow_timing_violations,
    };
    let runs = run_manager(args.workspace.root()?);
    let mut events = runs.subscribe();
    let tune_id = runs.start_auto_tune(request).await?.tune_id;
    let mut interrupted = false;
    // Trials whose start and whose end were shown.
    let (mut started, mut ended) = (0, 0);
    loop {
        let event = tokio::select! {
            event = events.next() => event.ok_or("the event stream ended early")?,
            _ = stop_requested() => {
                if !interrupted {
                    interrupted = true;
                    eprintln!("Cancelling, waiting for the tools to stop");
                    match runs.cancel_auto_tune(&tune_id).await {
                        Ok(_) | Err(CoreError::NotFound(_)) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                continue;
            }
        };
        if args.json {
            println!("{}", serde_json::to_string(&event)?);
        }
        let tune = match event {
            AppEvent::AutoTuneUpdated { run } => run,
            AppEvent::Error { message } => {
                eprintln!("error: {message}");
                continue;
            }
            _ => continue,
        };
        if !args.json {
            for trial in tune.trials.iter().skip(ended) {
                if trial.index > started {
                    started = trial.index;
                    println!("[{started}/{}] {}", tune.max_trials, trial.rationale);
                    println!("    {}", settings(&trial.overrides));
                }
                if trial.status != SweepPointStatus::Running {
                    ended += 1;
                    println!("    {}", result(trial));
                }
            }
        }
        if tune.completed {
            if !args.json {
                print!("{}", summary(&tune));
            }
            return Ok(match tune.cancelled {
                true => ExitCode::from(INTERRUPTED),
                false => exit_code(tune.best_trial_index.is_some()),
            });
        }
    }
}

fn settings(overrides: &BTreeMap<String, Value>) -> String {
    let settings = overrides
        .iter()
        .map(|(key, value)| format!("{key}={value}"));
    settings.collect::<Vec<_>>().join(", ")
}

fn result(trial: &AutoTuneTrial) -> String {
    let outcome = match trial.status {
        SweepPointStatus::Failed => "Failed",
        SweepPointStatus::Cancelled => "Cancelled",
        _ if trial.constraints_met => "Constraints met",
        _ => "Constraints missed",
    };
    let mut text = outcome.to_string();
    if let Some(score) = trial.score {
        text += &format!(", score {score:.3}");
    }
    if let Some(m) = trial.metrics.as_ref().and_then(|m| m.digital.as_ref()) {
        let values = [
            ("WNS", m.wns_ns, "ns"),
            ("Fmax", m.fmax_mhz, "MHz"),
            ("die", m.die_area_um2, "um²"),
            ("power", m.total_power_mw, "mW"),
            ("DRC", m.drc_violations.map(|count| count as f64), ""),
        ];
        for (name, value, unit) in values {
            if let Some(value) = value {
                let value = (value * 1e3).round() / 1e3;
                text += format!(", {name} {value} {unit}").trim_end();
            }
        }
    }
    if let Some(error) = &trial.error {
        text += &format!(": {error}");
    }
    text
}

fn summary(tune: &AutoTuneRecord) -> String {
    let outcome = match (tune.cancelled, tune.converged) {
        (true, _) => "Cancelled",
        (_, true) if tune.objective == AutoTuneObjective::CloseTiming => "All constraints are met",
        (_, true) => "Nothing better can be found",
        (_, false) if tune.completed_trials >= tune.max_trials => "All trials are used up",
        _ => "No other settings can help",
    };
    let mut text = match tune.completed_trials {
        1 => format!("\n{outcome} after 1 trial.\n"),
        count => format!("\n{outcome} after {count} trials.\n"),
    };
    let best = tune.best_trial_index.and_then(|best| {
        let mut trials = tune.trials.iter();
        trials.find(|trial| trial.index == best)
    });
    let Some(best) = best else {
        return text + "No trial meets the constraints.\n";
    };
    text += &format!(
        "Best: trial {} with {}\n",
        best.index,
        settings(&best.overrides)
    );
    for line in best.metrics.iter().flat_map(metric_lines) {
        text += &format!("  {line}\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knobs_have_limits_and_a_step() {
        let knob = parse_knob("clock_period_ns = 2:10:0.5").unwrap();
        assert_eq!(knob.key, "clock_period_ns");
        assert_eq!([knob.min, knob.max, knob.step], [2.0, 10.0, 0.5]);
        for text in ["clock_period_ns", "a=1", "a=1:2", "a=1:2:x", "a=1:2:3:4"] {
            assert!(parse_knob(text).is_err(), "{text}");
        }
    }
}
