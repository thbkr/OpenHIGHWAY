//! Limits for all edges and loads that a project sets itself. The tools use them wherever the limit of the cell
//! library is larger, and their messages do not tell which one it was.

use openhighway_core::{FlowDiagnostic, FlowResumeOptions, QuickFix, RunMetrics};
use openhighway_rtl::{OwnLimits, platform_time_unit_ns};
use openhighway_workspace::{load_runs, map_setting};
use serde_json::Value;

use crate::fixes;
use crate::rules::{Context, InFile, run_of};
use crate::scan::Evidence;

/// What a cell library or the constraints limit for each pin.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limit {
    /// The time that an edge takes.
    Transition,
    /// The load that a cell drives.
    Capacitance,
}

/// A limit of the project itself.
#[derive(Clone)]
pub(crate) struct OwnLimit {
    /// The command or setting.
    name: &'static str,
    /// The constraint file, and the line in it if that is known. None for a setting.
    place: Option<(String, Option<u32>)>,
    /// The file is that of an ECO, which took the place of the constraints of the project.
    is_eco: bool,
    /// Nanoseconds or picofarads. None if only the tools know it.
    pub(crate) value: Option<f64>,
}

impl OwnLimit {
    /// Such as `` `set_max_transition` with 0.04 ns in constraints/top.sdc, line 12 ``.
    pub(crate) fn describe(&self) -> String {
        let unit = match self.name.to_ascii_lowercase().contains("transition") {
            true => "ns",
            false => "pF",
        };
        let value = self.value.map(|value| format!(" with {value} {unit}"));
        let value = value.unwrap_or_default();
        let place = match &self.place {
            Some((path, Some(line))) => format!("{path}, line {line}"),
            Some((path, None)) => path.clone(),
            None => "the additional settings of the project".into(),
        };
        let eco = match self.is_eco {
            true => " (the constraints of the ECO)",
            false => "",
        };
        format!("`{}`{value} in {place}{eco}", self.name)
    }

    pub(crate) fn open(&self) -> QuickFix {
        match &self.place {
            Some((path, line)) => fixes::open_file(path, *line),
            None => fixes::open_config(Some("extra_json")),
        }
    }

    /// Shows a diagnostic at the limit.
    pub(crate) fn locate(self, diagnostic: FlowDiagnostic) -> FlowDiagnostic {
        match self.place {
            Some((path, line_number)) => FlowDiagnostic {
                line_number,
                ..diagnostic
            }
            .in_file(path),
            None => diagnostic,
        }
    }
}

impl Context<'_> {
    /// The smallest one of the limits that the project sets itself, among those with an accepted value.
    pub(crate) fn own_limit(
        &self,
        limit: Limit,
        accepts: impl Fn(Option<f64>) -> bool,
    ) -> Option<OwnLimit> {
        let project = self.project();
        let eco = eco_constraints(self);
        let files = self.workspace.map(|files| match &eco {
            Some(path) => OwnLimits::of_file(files, project, path),
            None => OwnLimits::of(files, project),
        });
        let files = files.unwrap_or_default();
        let (files, command, setting, unit) = match limit {
            Limit::Transition => (
                files.transitions,
                "set_max_transition",
                "MAX_TRANSITION_CONSTRAINT",
                match project.backend_id.as_str() {
                    "orfs" => platform_time_unit_ns(&project.pdk),
                    _ => 1.0,
                },
            ),
            Limit::Capacitance => (
                files.capacitances,
                "set_max_capacitance",
                "MAX_CAPACITANCE_CONSTRAINT",
                1.0,
            ),
        };
        let in_files = files.into_iter().map(|own| OwnLimit {
            name: command,
            place: Some((own.path, own.line)),
            is_eco: eco.is_some(),
            value: own.value.map(|value| value * unit),
        });
        // The constraints of LibreLane itself have a setting for it.
        let settings = match project.backend_id.as_str() {
            "librelane" if eco.is_none() => map_setting(project, "extra_json").unwrap_or_default(),
            _ => Default::default(),
        };
        let value = settings.get(setting).and_then(|value| match value {
            Value::String(text) => text.trim().parse().ok(),
            value => value.as_f64(),
        });
        let in_settings = value.map(|value| OwnLimit {
            name: setting,
            place: None,
            is_eco: false,
            value: Some(value),
        });
        let all = in_files.chain(in_settings).filter(|own| accepts(own.value));
        let size = |own: &OwnLimit| own.value.unwrap_or(f64::INFINITY);
        all.min_by(|a, b| size(a).total_cmp(&size(b)))
    }
}

/// What the history says about where a run started.
fn resumed(metrics: &RunMetrics) -> Option<FlowResumeOptions> {
    serde_json::from_value(metrics.extra.get("flow_resume")?.clone()).ok()
}

/// The constraints of an ECO that a run has used instead of those of the project. They are its own, or those of an
/// earlier ECO whose results it started from.
fn eco_constraints(cx: &Context) -> Option<String> {
    // A backend may have other names for the last ones.
    const STAGES: [&str; 5] = ["synth", "floorplan", "place", "cts", "route"];
    let position = |id: &str| {
        let position = STAGES.iter().position(|stage| *stage == id);
        position.unwrap_or(STAGES.len())
    };
    // The metrics of a run that goes on may not be there yet.
    let own = cx.request.logs.iter().rev().find_map(|line| {
        let text = line.text.strip_prefix("ECO: ")?;
        let (_, path) = text.split_once("with the constraints of ")?;
        Some(path.trim().to_string())
    });
    if own.is_some() {
        return own;
    }
    let run = run_of(cx);
    let metrics = cx.request.metrics.as_ref();
    let resume = resumed(metrics.or(run.as_ref().map(|run| &run.metrics))?)?;
    if resume.eco_sdc_path.is_some() {
        return resume.eco_sdc_path;
    }
    let mut from = position(resume.from_node_id.as_deref()?);
    let project = cx.project();
    let runs = load_runs(cx.workspace?.root(), &project.id).ok()?;
    let runs = runs.iter().rev();
    let earlier = runs
        .skip_while(|other| run.as_ref().is_some_and(|run| other.run_id != run.run_id))
        .skip(usize::from(run.is_some()))
        .filter(|run| run.backend_id == project.backend_id);
    for run in earlier {
        // One that started at the beginning has the constraints of the project.
        let resume = resumed(&run.metrics)?;
        let start = position(resume.from_node_id.as_deref()?);
        // What was changed for a later stage, or for the same one, is not part of the results before it.
        if start < from {
            if resume.eco_sdc_path.is_some() {
                return resume.eco_sdc_path;
            }
            from = start;
        }
    }
    None
}

/// The limit in nanoseconds in `Max transition time from SDC is 0.040ns. Best achievable ...`. OpenROAD says that of
/// the limits in Liberty files as well.
pub(crate) fn reported_transition(evidence: &Evidence) -> Option<f64> {
    let (_, rest) = evidence.text.split_once("from SDC is ")?;
    let end = rest.find(|c: char| !c.is_ascii_digit() && !"+-.e".contains(c));
    let (number, unit) = rest.split_at(end.unwrap_or(rest.len()));
    let unit = match unit.trim_start() {
        unit if unit.starts_with("ps") => 1e-3,
        unit if unit.starts_with("ns") || unit.is_empty() => 1.0,
        _ => return None,
    };
    let number: f64 = number.trim_end_matches('.').parse().ok()?;
    Some(number * unit)
}

/// Whether a printed number can be this one. It has three digits after the point.
pub(crate) fn is_same(printed: f64, value: f64) -> bool {
    (printed - value).abs() <= (value.abs() * 0.01).max(6e-4)
}
