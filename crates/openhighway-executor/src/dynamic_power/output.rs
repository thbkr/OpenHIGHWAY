//! What the script of the power analysis found.

use openhighway_core::{
    CoreError, DynamicPowerResult, HeatmapKind, IrDropNetSummary, LayoutHeatmap, Result,
};
use openhighway_reports::{ir_drop_heatmap, ir_drop_summaries, sta};
use openhighway_workspace::work_dir;

use super::{DIR, DynamicPower, REPORT};
use crate::PowerDesign;

/// The corner of designs that have only one, as in the other reports.
const CORNER: &str = "typical";

/// The content of `facts.txt`: a line for each fact, with tabs between its words.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Facts {
    /// The script got to its end.
    pub(super) is_complete: bool,
    /// Why the activity file could not be read.
    pub(super) unread: Option<String>,
    /// Neither the tool nor an older version of the command knows the format.
    is_unsupported: bool,
    has_no_window: bool,
    /// How many nets have activity from the file, and how many there are.
    nets: Option<(u64, u64)>,
    /// Bounds of the die and height of the rows.
    die: Option<([f64; 4], f64)>,
    /// Macros without a timing model.
    no_timing: Vec<String>,
    /// Why there is no IR drop at all.
    skipped: Option<String>,
    /// Names of nets with the reason.
    unsolved: Vec<(String, String)>,
    /// Nets, whether they are the high side of the supply, and the files with their voltages.
    pub(super) solved: Vec<(String, bool, String)>,
}

impl Facts {
    pub(super) fn parse(text: &str) -> Self {
        let mut facts = Self::default();
        for line in text.lines() {
            let words: Vec<&str> = line.split('\t').collect();
            match words[..] {
                ["done"] => facts.is_complete = true,
                ["unread", message] => facts.unread = Some(message.into()),
                ["unsupported"] => facts.is_unsupported = true,
                ["no_window"] => facts.has_no_window = true,
                ["nets", annotated, total] => {
                    facts.nets = annotated.parse().ok().zip(total.parse().ok());
                }
                ["die", ref numbers @ ..] => {
                    let numbers = numbers.iter().map(|word| word.parse::<f64>().ok());
                    if let Some([x1, y1, x2, y2, row]) =
                        numbers.collect::<Option<Vec<_>>>().as_deref()
                        && x1 < x2
                        && y1 < y2
                        && *row > 0.0
                    {
                        facts.die = Some(([*x1, *y1, *x2, *y2], *row));
                    }
                }
                ["no_timing", name] => facts.no_timing.push(name.into()),
                ["no_supply", name, known] => {
                    facts.skipped = Some(match known {
                        "" => format!("the layout has no power grid with a net '{name}'"),
                        known => {
                            format!("'{name}' is not one of the supply nets, which are {known}")
                        }
                    });
                }
                ["no_grid"] => facts.skipped = Some("the layout has no power grid".into()),
                ["no_solver"] => {
                    facts.skipped = Some("this version of OpenROAD cannot analyze it".into());
                }
                ["unsolved", net, message] => facts.unsolved.push((net.into(), message.into())),
                ["solved", net, kind, ref file @ ..] => {
                    let file = file.concat();
                    facts.solved.push((net.into(), kind == "POWER", file));
                }
                _ => {}
            }
        }
        facts
    }
}

/// Everything that the tools told.
#[derive(Debug, Default)]
pub(super) struct Output {
    pub(super) design: PowerDesign,
    pub(super) facts: Facts,
    /// `report_power` without and with the activity.
    pub(super) before: String,
    pub(super) after: String,
    /// How many pins have an activity.
    pub(super) annotation: String,
    pub(super) log: Vec<String>,
}

/// `[WARNING STA-1452] clock clk vcd period 10.000 differs from SDC clock period 2.000`, or from OpenSTA alone
/// `Warning 1452: …`.
fn clock_warning(line: &str) -> Option<String> {
    let (_, text) = line.split_once("clock ")?;
    let (clock, text) = text.split_once(" vcd period ")?;
    let (period, expected) = text.split_once(" differs from SDC clock period ")?;
    Some(format!(
        "The period of clock '{clock}' is {} in the activity file, but {} in the constraints. The clock network switches as the constraints say, and everything else as in the simulation, so simulate with the period of the constraints for the power at that speed",
        period.trim(),
        expected.trim()
    ))
}

/// `[WARNING STA-1453] clock clk pin clk has no vcd transitions.`
fn idle_clock_warning(line: &str) -> Option<String> {
    let (text, _) = line.split_once(" has no vcd transitions")?;
    let (_, clock) = text.split_once("clock ")?;
    let clock = clock.split_whitespace().next()?;
    Some(format!(
        "Clock '{clock}' does not switch in the activity file, at least not in this time window. Its network switches as the constraints say"
    ))
}

fn percent(part: u64, total: u64) -> f64 {
    part as f64 / total as f64 * 100.0
}

/// Whether so few nets have an activity from the file that it may be about another design. The simulation of the
/// RTL covers the ports and registers, which are about 5 to 15 % of the nets.
pub(crate) fn is_low_coverage(annotated: u64, total: u64) -> bool {
    const LEAST_PERCENT: f64 = 5.0;
    /// Perhaps only a clock and a reset, which any other design has as well. Tiny designs have no more.
    const FEW: u64 = 2;
    const MANY: u64 = 20;
    percent(annotated, total) < LEAST_PERCENT || (total >= MANY && annotated <= FEW)
}

impl Output {
    /// The message for a code that Tcl knows, such as `PSM-0069`.
    fn message<'a>(&'a self, code: &'a str) -> &'a str {
        let start = format!("[ERROR {code}]");
        let mut lines = self.log.iter();
        let line = lines.find_map(|line| line.trim().strip_prefix(&start));
        line.map_or(code, str::trim)
    }

    /// The warnings of the tools that matter for the power, each only once.
    fn tool_warnings(&self) -> Vec<String> {
        let mut warnings: Vec<String> = Vec::new();
        for line in &self.log {
            let found = clock_warning(line).or_else(|| idle_clock_warning(line));
            warnings.extend(found.filter(|warning| !warnings.contains(warning)));
        }
        warnings
    }

    /// Pins with an activity from the file, and all pins, from a table with a line for each origin.
    fn pins(&self) -> Option<(u64, u64)> {
        let counts = self.annotation.lines().filter_map(|line| {
            let mut words = line.split_whitespace();
            let (origin, count) = (words.next()?, words.next()?.parse::<u64>().ok()?);
            words.next().is_none().then_some((origin, count))
        });
        let counts: Vec<(&str, u64)> = counts.collect();
        let sum = |is_wanted: fn(&str) -> bool| {
            let counts = counts.iter().filter(|(origin, _)| is_wanted(origin));
            counts.map(|(_, count)| count).sum::<u64>()
        };
        let total = sum(|_| true);
        (total > 0).then(|| (sum(|origin| ["vcd", "saif"].contains(&origin)), total))
    }

    fn ir_drop_warnings(&self, is_wanted: bool) -> Vec<String> {
        if !is_wanted {
            return vec![];
        }
        if !self.design.is_routed {
            return vec!["The dynamic IR drop was skipped, because it needs the power grid of a routed layout. Run the flow up to routing first".into()];
        }
        if let Some(reason) = &self.facts.skipped {
            return vec![format!("The dynamic IR drop was skipped: {reason}")];
        }
        let unsolved = self.facts.unsolved.iter().map(|(net, message)| {
            format!(
                "OpenROAD could not analyze the dynamic IR drop of '{net}': {}",
                self.message(message)
            )
        });
        unsolved.collect()
    }

    /// The map of the net that the user wants, or else of the power net with the worst drop.
    fn heatmap(&self, job: &DynamicPower, summaries: &[IrDropNetSummary]) -> Option<LayoutHeatmap> {
        let summary = |net: &str| summaries.iter().find(|summary| summary.net_name == net);
        let drop = |net: &str| summary(net).map_or(0.0, |summary| summary.worst_drop_mv);
        let solved = self.facts.solved.iter();
        let rank = |is_power: bool, net: &str| (is_power, drop(net));
        let (net, _, file) = solved.max_by(|a, b| {
            let (a, b) = (rank(a.1, &a.0), rank(b.1, &b.0));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        })?;
        ir_drop_heatmap(
            HeatmapKind::DynamicIrDrop,
            &format!("Dynamic IR Drop ({net})"),
            &job.workspace_root.join(file),
            summary(net).and_then(|summary| summary.supply_v),
            self.facts.die,
        )
    }

    /// The part of the simulation that was analyzed, in nanoseconds. None for all of it.
    fn window(&self, job: &DynamicPower) -> Option<[f64; 2]> {
        let is_used = !self.facts.has_no_window && !self.facts.is_unsupported;
        let window = job.window.as_ref().filter(|_| is_used);
        window.map(|window| window.ns)
    }

    /// Tells if hardly anything in the file is about this design.
    fn coverage_warning(&self, job: &DynamicPower) -> Option<String> {
        let nets = self.facts.nets.filter(|(_, total)| *total > 0);
        let (annotated, total) = nets.or_else(|| self.pins())?;
        if self.facts.is_unsupported {
            return None;
        }
        let (scope, scopes) = (&job.scope, &job.scopes);
        let is_unused =
            |share: Option<(u64, u64)>| share.is_none_or(|(annotated, _)| annotated == 0);
        if is_unused(nets) && is_unused(self.pins()) {
            return Some(format!(
                "Nothing in scope '{scope}' of the activity file belongs to a net of the design, so this is only an estimate as without the file. Choose the scope that is the design: {scopes}"
            ));
        }
        if !is_low_coverage(annotated, total) {
            return None;
        }
        let percent = percent(annotated, total);
        let what = if nets.is_some() { "nets" } else { "pins" };
        let digits = if percent < 1.0 { 2 } else { 1 };
        Some(format!(
            "Very low activity coverage ({annotated} of {total} {what}, {percent:.digits$}%) — verify that the VCD/SAIF file and DUT scope match this design; power and IR drop results are mostly vectorless estimates. Scope '{scope}' was used, and the file has: {scopes}"
        ))
    }

    fn report(&self, job: &DynamicPower) -> String {
        let mut text = format!(
            "Dynamic power of {} (OpenHIGHWAY)\nStage:         {}\nActivity file: {}\nScope:         {}\n",
            job.project.top_module, self.design.stage, job.activity_path, job.scope
        );
        if !self.facts.is_unsupported {
            text += &match self.window(job) {
                Some([start, end]) => format!("Time window:   {start} ns to {end} ns\n"),
                None => "Time window:   full trace\n".into(),
            };
        }
        for (title, content) in [
            ("Power without the activity file", self.before.as_str()),
            ("Power with the activity file", &self.after),
            ("Pins by the origin of their activity", &self.annotation),
            ("Output of the tools", &self.log.join("\n")),
        ] {
            if !content.trim().is_empty() {
                let line = "=".repeat(title.len());
                text += &format!("\n{line}\n{title}\n{line}\n{}\n", content.trim_end());
            }
        }
        text
    }

    /// Writes the report, so it blocks.
    pub(super) fn result(self, job: &DynamicPower) -> Result<DynamicPowerResult> {
        let dir = format!("{}/{DIR}", work_dir(&job.project.id));
        let unreadable = || CoreError::Backend {
            backend: job.project.backend_id.clone(),
            message: "the power report of the tools cannot be read".into(),
        };
        let dynamic_power = sta::power(&self.after).ok_or_else(unreadable)?;
        let mut warnings = job.warnings.clone();
        warnings.extend(self.design.warnings.iter().cloned());
        for name in &self.facts.no_timing {
            warnings.push(format!(
                "Macro '{name}' has no timing model, so its power is not included"
            ));
        }
        if self.facts.is_unsupported {
            let known = match job.format {
                openhighway_core::ActivityFormat::Saif => "SAIF files. Use a VCD file",
                openhighway_core::ActivityFormat::Vcd => "VCD files. Update OpenROAD",
            };
            warnings.push(format!(
                "The activity was not used, because the installed version of OpenSTA cannot read {known}"
            ));
        }
        if self.facts.has_no_window {
            warnings.push("The time window was ignored, because the installed version of OpenSTA cannot read a part of a VCD file".into());
        }
        warnings.extend(self.tool_warnings());
        let counts = self.facts.nets.filter(|(_, total)| *total > 0);
        // Older versions cannot tell the activity of a pin.
        let share = counts.or_else(|| self.pins());
        let coverage = share.map(|(annotated, total)| {
            let percent = percent(annotated, total);
            (percent * 100.0).round() / 100.0
        });
        warnings.extend(self.coverage_warning(job));
        warnings.extend(self.ir_drop_warnings(job.solve));
        let dynamic_ir_drop = match self.facts.solved.is_empty() {
            true => vec![],
            false => ir_drop_summaries(&self.log.join("\n"), CORNER),
        };
        let heatmap = self.heatmap(job, &dynamic_ir_drop);
        if heatmap.is_none() && !self.facts.solved.is_empty() {
            warnings.push(
                "There is no map of the dynamic IR drop, because its voltages cannot be read"
                    .into(),
            );
        }

        let report_path = format!("{dir}/{REPORT}");
        let root = &job.workspace_root;
        std::fs::create_dir_all(root.join(&dir))?;
        std::fs::write(root.join(&report_path), self.report(job))?;
        // The map has all that is needed of them, and they are large.
        for (_, _, file) in &self.facts.solved {
            let _ = std::fs::remove_file(root.join(file));
        }
        Ok(DynamicPowerResult {
            project_id: job.project.id.clone(),
            engine: match self.facts.solved.is_empty() {
                true => "opensta".into(),
                false => "opensta+pdnsim".into(),
            },
            activity_path: job.activity_path.clone(),
            format: job.format,
            scope: Some(job.scope.clone()),
            time_window_ns: self.window(job),
            stage: Some(self.design.stage.clone()),
            dynamic_power,
            static_power: sta::power(&self.before),
            toggle_coverage_pct: coverage,
            annotated_nets: counts.map(|(annotated, _)| annotated),
            total_nets: counts.map(|(_, total)| total),
            dynamic_ir_drop,
            heatmap,
            report_path: Some(report_path),
            sources_fingerprint: job.fingerprint.clone(),
            warnings,
            duration_ms: 0,
        })
    }
}
