//! What the simulations and the checks of the layout say about an analog circuit.

use chrono::{DateTime, Utc};
use openhighway_core::{AnalogCornerMetrics, MonteCarloRecord, PexMode, RunRecord};
use openhighway_workspace::{load_monte_carlo, load_runs};
use serde_json::Value;

use super::readiness::{Check, Checklist, Status};
use super::subject::Subject;
use crate::analog::{AnalogSignoff, LayoutCheck, analog_signoff};

/// Three standard deviations of a normal distribution.
const GOOD_YIELD_PCT: f64 = 99.7;
const MIN_YIELD_PCT: f64 = 90.0;
/// Names that are listed in one line.
const MAX_NAMES: usize = 5;

/// What is known about an analog circuit.
#[derive(Default)]
pub(crate) struct AnalogEvidence {
    /// The latest one that simulated corners.
    pub(crate) run: Option<RunRecord>,
    /// The latest one with the extracted netlist.
    post_layout: Option<RunRecord>,
    /// What has changed since the corners were simulated.
    changed: Option<String>,
    /// Number of corners in the settings.
    corners: usize,
    pub(crate) signoff: AnalogSignoff,
    /// Why the results do not count: those of DRC, LVS and the extraction.
    outdated: [Option<String>; 3],
    pub(crate) monte_carlo: Option<MonteCarloRecord>,
    /// Whether the circuit has changed since the Monte Carlo analysis.
    is_yield_outdated: bool,
}

impl Subject {
    /// Judges an analog circuit.
    pub(crate) fn assess_analog(&self, warnings: &mut Vec<String>) -> (AnalogEvidence, Checklist) {
        let evidence = self.analog_evidence(warnings);
        let (root, pdk) = (&self.workspace_root, &self.project.pdk);
        let checklist = Checklist::new(root, pdk, evidence.checks());
        let missing = checklist.missing();
        if !missing.is_empty() {
            warnings.push(format!("Not checked: {}.", missing.join(", ")));
        }
        (evidence, checklist)
    }

    fn analog_evidence(&self, warnings: &mut Vec<String>) -> AnalogEvidence {
        let (root, project) = (&self.workspace_root, &self.project);
        let mut runs = load_runs(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The run history cannot be read: {e}"));
            vec![]
        });
        runs.retain(|run| {
            !run.metrics.analog_corners.is_empty()
                && run.pdk == project.pdk
                && run.backend_id == project.backend_id
        });
        let analyses = load_monte_carlo(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The Monte Carlo analyses cannot be read: {e}"));
            vec![]
        });
        let mut analyses: Vec<MonteCarloRecord> = analyses
            .into_iter()
            .filter(|analysis| analysis.completed && analysis.completed_trials > 0)
            .collect();
        // One that was cancelled says less than an earlier one with all trials.
        let whole = analyses.iter().rposition(|analysis| !analysis.cancelled);
        let monte_carlo = match whole {
            Some(index) => Some(analyses.swap_remove(index)),
            None => analyses.pop(),
        };

        let signoff = analog_signoff(root, &project.id);
        let checks = [
            signoff.drc.as_ref().map(|saved| &saved.about),
            signoff.lvs.as_ref().map(|saved| &saved.about),
            signoff.pex.as_ref().map(|saved| &saved.about),
        ];
        let latest = checks.iter().flatten().max_by_key(|check| check.started_at);
        let outdated = [0, 1, 2].map(|index| {
            // The rules of the layout do not depend on the schematic.
            let needs_schematic = index > 0;
            self.why_outdated(checks[index]?, latest?, needs_schematic)
        });
        let extracted = signoff.pex.as_ref().map(|saved| saved.about.started_at);
        let is_post_layout = |run: &&RunRecord| {
            let view = run.metrics.extra.get("sim_view").and_then(Value::as_str);
            view == Some("post_layout_pex") && extracted.is_some_and(|time| run.started_at > time)
        };
        let run = runs.last().cloned();
        AnalogEvidence {
            post_layout: runs.iter().rfind(is_post_layout).cloned(),
            changed: run.as_ref().and_then(|run| self.changes_since(run)),
            run,
            corners: self.config.keys().filter(|name| name.contains('/')).count(),
            is_yield_outdated: monte_carlo
                .as_ref()
                .is_some_and(|analysis| !self.changed_since(analysis.started_at).is_empty()),
            signoff,
            outdated,
            monte_carlo,
        }
    }

    /// Why a check of a layout does not count any more.
    fn why_outdated(
        &self,
        check: &LayoutCheck,
        latest: &LayoutCheck,
        needs_schematic: bool,
    ) -> Option<String> {
        if check.pdk != self.project.pdk.trim() {
            return Some(format!("It was done with the PDK '{}'.", check.pdk));
        }
        if !check.is_current(&self.workspace_root) {
            let layout = &check.layout_path;
            return Some(format!("The layout '{layout}' has changed since then."));
        }
        if !check.is_same(latest) {
            return Some(format!(
                "It is about '{}' ({}), but the latest check is about '{}' ({}).",
                check.layout_path, check.cell_name, latest.layout_path, latest.cell_name
            ));
        }
        let changed = match needs_schematic {
            true => self.changed_since(check.started_at),
            false => vec![],
        };
        (!changed.is_empty())
            .then(|| format!("Sources were changed since then: {}.", changed.join(", ")))
    }
}

/// `tt, ss, ff and 2 more`
fn names<'a>(corners: impl Iterator<Item = &'a AnalogCornerMetrics>) -> String {
    let names: Vec<&str> = corners.map(|corner| corner.corner_name.as_str()).collect();
    let shown = names[..names.len().min(MAX_NAMES)].join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Whether all corners of a run meet their specifications.
fn judge_corners(run: &RunRecord) -> (Status, String) {
    let corners = &run.metrics.analog_corners;
    let failed = || corners.iter().filter(|corner| !corner.passed);
    match failed().count() {
        0 if !run.succeeded => (
            Status::Fail,
            "The simulation of the corners did not come to its end.".into(),
        ),
        0 => (
            Status::Pass,
            format!("Corners that passed: {}.", names(corners.iter())),
        ),
        count => (
            Status::Fail,
            format!(
                "{count} of {} corners failed: {}.",
                corners.len(),
                names(failed())
            ),
        ),
    }
}

/// The result of a check, unless something has changed since then.
fn unless_outdated(
    (status, detail): (Status, String),
    outdated: Option<&String>,
) -> (Status, String) {
    match outdated {
        Some(reason) => (
            Status::Outdated,
            format!("{detail} {reason} Repeat the check."),
        ),
        None => (status, detail),
    }
}

impl AnalogEvidence {
    /// The layout that was checked last.
    pub(crate) fn layout(&self) -> Option<&LayoutCheck> {
        let AnalogSignoff { drc, lvs, pex, .. } = &self.signoff;
        let checks = [
            drc.as_ref().map(|saved| &saved.about),
            lvs.as_ref().map(|saved| &saved.about),
            pex.as_ref().map(|saved| &saved.about),
        ];
        checks.into_iter().flatten().max_by_key(|c| c.started_at)
    }

    /// All checks, in the order of the contract.
    pub(crate) fn checks(&self) -> Vec<Check> {
        vec![
            Check::required("PVT Corners", self.corners()),
            // Not every circuit has transistors whose operating point says something.
            Check::optional("Operating Point (.op) Bias", self.operating_point()),
            Check::required("Analog DRC (Magic)", self.rules()),
            Check::required("Analog LVS (Netgen)", self.schematic()),
            Check::required("Post-Layout PEX", self.parasitics()),
            Check::optional("Monte Carlo Yield", self.yields()),
        ]
    }

    fn corners(&self) -> (Status, String) {
        let Some(run) = &self.run else {
            let detail = "No corner of this circuit was simulated.";
            return (Status::Missing, detail.into());
        };
        let (status, mut detail) = judge_corners(run);
        if status == Status::Fail {
            return (status, detail);
        }
        if let Some(changed) = &self.changed {
            return (
                Status::Outdated,
                format!("{detail} {changed} Repeat the check."),
            );
        }
        let simulated = run.metrics.analog_corners.len();
        if simulated < self.corners {
            detail += &format!(" The settings have {} corners.", self.corners);
            return (Status::Outdated, detail);
        }
        if let Some(warning) = run.metrics.extra.get("supply_warning") {
            detail += &format!(" {}", warning.as_str().unwrap_or_default());
            return (Status::Warn, detail);
        }
        if simulated == 1 {
            detail += " A single corner says nothing about variations of process, voltage and temperature.";
            return (Status::Warn, detail);
        }
        (status, detail)
    }

    fn operating_point(&self) -> (Status, String) {
        let corners = self.run.as_ref().map(|run| &run.metrics.analog_corners);
        let corners = corners.into_iter().flatten();
        let known: Vec<(&AnalogCornerMetrics, u32)> = corners
            .filter_map(|corner| Some((corner, corner.non_sat_mosfets?)))
            .collect();
        let Some(most) = known.iter().map(|(_, count)| *count).max() else {
            let detail = "The operating points of the transistors are not known.";
            return (Status::Missing, detail.into());
        };
        let result = match most {
            0 => (
                Status::Pass,
                format!(
                    "All transistors are in saturation. Corners: {}.",
                    known.len()
                ),
            ),
            _ => (
                // Switches, for example, are supposed to be.
                Status::Warn,
                format!(
                    "Up to {most} transistors are not in saturation ({}). Check that they are not supposed to be.",
                    names(
                        known
                            .iter()
                            .filter(|(_, count)| *count > 0)
                            .map(|(c, _)| *c)
                    )
                ),
            ),
        };
        unless_outdated(result, self.changed.as_ref())
    }

    fn rules(&self) -> (Status, String) {
        let Some(saved) = &self.signoff.drc else {
            let detail = "The layout was not checked for violations of design rules.";
            return (Status::Missing, detail.into());
        };
        let status = match saved.result.passed {
            true => Status::Pass,
            false => Status::Fail,
        };
        let detail = format!("{}: {}", saved.about.layout_path, saved.result.detail);
        unless_outdated((status, detail), self.outdated[0].as_ref())
    }

    fn schematic(&self) -> (Status, String) {
        let Some(saved) = &self.signoff.lvs else {
            let detail = "The layout was not compared to the schematic.";
            return (Status::Missing, detail.into());
        };
        let status = match saved.result.passed {
            true => Status::Pass,
            false => Status::Fail,
        };
        let detail = format!("{}: {}", saved.about.layout_path, saved.result.detail);
        unless_outdated((status, detail), self.outdated[1].as_ref())
    }

    /// Parasitics are only of use if the circuit was simulated with them.
    fn parasitics(&self) -> (Status, String) {
        let Some(saved) = &self.signoff.pex else {
            let detail = "No parasitics were extracted from the layout.";
            return (Status::Missing, detail.into());
        };
        let result = &saved.result;
        let mode = match result.mode {
            PexMode::COnly => "capacitances only",
            PexMode::Rc => "resistances and capacitances",
        };
        let mut detail = format!(
            "{}: {} capacitors and {} resistors ({mode}).",
            result.pex_netlist_path, result.parasitic_caps, result.parasitic_resistors
        );
        if let Some(reason) = &self.outdated[2] {
            return (
                Status::Outdated,
                format!("{detail} {reason} Repeat the check."),
            );
        }
        let Some(run) = &self.post_layout else {
            detail += " No corner was simulated with this netlist.";
            return (Status::Warn, detail);
        };
        let (status, corners) = judge_corners(run);
        detail += &format!(" {corners}");
        match status {
            Status::Pass if !result.port_order_matched => {
                detail += " Its ports are not those of the schematic.";
                (Status::Warn, detail)
            }
            status => (status, detail),
        }
    }

    fn yields(&self) -> (Status, String) {
        let Some(analysis) = &self.monte_carlo else {
            let detail = "There is no Monte Carlo analysis of this circuit.";
            return (Status::Missing, detail.into());
        };
        let has_limits = |s: &openhighway_core::MonteCarloSpecStats| {
            s.limit_min.is_some() || s.limit_max.is_some()
        };
        let is_limited = analysis.stats.iter().any(has_limits);
        let yield_pct = analysis.overall_yield_pct;
        let trials = format!(
            "{} of {} trials passed in the corner {}",
            analysis.passed_trials, analysis.completed_trials, analysis.corner
        );
        let warning = analysis.warning.as_deref().unwrap_or_default();
        let (status, mut detail) = match is_limited {
            false => (Status::Warn, "The yield is not known.".into()),
            true if yield_pct < MIN_YIELD_PCT => {
                (Status::Fail, format!("{yield_pct:.1} %: {trials}."))
            }
            true if yield_pct < GOOD_YIELD_PCT || !warning.is_empty() => {
                (Status::Warn, format!("{yield_pct:.1} %: {trials}."))
            }
            true => (Status::Pass, format!("{yield_pct:.1} %: {trials}.")),
        };
        if !warning.is_empty() {
            detail += &format!(" {warning}");
        }
        let outdated = self
            .is_yield_outdated
            .then(|| "Sources were changed since then.".to_string());
        unless_outdated((status, detail), outdated.as_ref())
    }
}

/// When a check of the layout was made.
pub(crate) fn shown(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}
