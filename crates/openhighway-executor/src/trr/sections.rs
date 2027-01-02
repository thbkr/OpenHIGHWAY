//! What the report tells, section by section. Those without any results are left out: the checklist
//! already says what is missing.

use openhighway_core::{
    AnalogCornerMetrics, CdcAuditResponse, LecTargetStage, OverlayKind, SdcAuditResponse,
};
use serde_json::Value;
use std::collections::BTreeSet;

use super::Review;
use super::page::{
    Badge, Cell, Page, code, count, margin, number, severity, shown, status, text, verdict,
};
use crate::analog::{AnalogSignoff, LayoutCheck};
use crate::tapeout::{AnalogEvidence, Status, gaps, is_advisory, name_of, shown as shown_time};

/// Violations of the layout, and differences of LEC. The files of the tools have all of them.
const MAX_EXAMPLES: usize = 25;
/// Measurements of analog circuits in one table.
const MAX_SPECS: usize = 8;

fn place(path: Option<&String>, line: Option<u32>) -> Cell {
    code(match (path, line) {
        (Some(path), Some(line)) => format!("{path}:{line}"),
        (Some(path), None) => path.clone(),
        _ => "–".into(),
    })
}

fn um(bounds: &[f64; 4]) -> Cell {
    let middle = [(bounds[0] + bounds[2]) / 2.0, (bounds[1] + bounds[3]) / 2.0];
    text(format!("({:.2}, {:.2})", middle[0], middle[1]))
}

impl Review<'_> {
    pub(super) fn write(&self, page: &mut Page, warnings: &[String]) {
        self.summary(page, warnings);
        self.signoff_checklist(page);
        self.layout_snapshot(page);
        self.figures(page);
        self.timing(page);
        self.ir_drop(page);
        if let Some(power) = &self.power {
            power.write(page);
        }
        self.violations(page);
        self.hierarchy(page);
        self.equivalence(page);
        self.regression(page);
        if let Some(audit) = &self.cdc {
            crossings(page, audit);
        }
        if let Some(audit) = &self.sdc {
            constraints(page, audit);
        }
        if let Some(analog) = self.analog {
            analog_layout(page, analog);
        }
        self.analog_corners(page);
        self.monte_carlo(page);
    }

    fn summary(&self, page: &mut Page, warnings: &[String]) {
        page.section("Executive Summary");
        let project = &self.subject.project;
        let run = self.run.as_ref();
        let run = run.map(|run| {
            let note = match (&self.evidence.run, &self.evidence.layout) {
                (Some(_), _) => "",
                // Its simulations are not about any layout.
                _ if self.analog.is_some() => "",
                (None, Some(_)) => ", which did not make the final layout",
                (None, None) => ", without a final layout",
            };
            let time = run.started_at.format("%Y-%m-%d %H:%M UTC");
            format!("{} ({time}{note})", run.run_id)
        });
        let flow = self
            .layout
            .map(|layout| &layout.flow)
            .or(self.subject.flow.as_ref());
        let tools = flow
            .map(|flow| self.subject.tool_versions(flow))
            .unwrap_or_default();
        let tools = tools
            .iter()
            .map(|(tool, version)| format!("{tool} {version}"));
        let layout = self.evidence.layout.as_ref().map(|(path, _)| path);
        let checked = self.analog.and_then(AnalogEvidence::layout);
        let layout = layout.or(checked.map(|checked| &checked.layout_path));
        page.facts(&[
            ("Project", project.name.clone()),
            ("Top module", self.subject.top().into()),
            ("PDK", project.pdk.clone()),
            ("Flow", project.backend_id.clone()),
            ("Run", run.unwrap_or_default()),
            ("Layout", layout.cloned().unwrap_or_default()),
            ("Tools", tools.collect::<Vec<_>>().join(", ")),
        ]);
        let failed = self.checklist.iter();
        let failed = failed.filter(|item| item.status == name_of(Status::Fail));
        let failed = failed.map(|item| format!("{}: {}", item.name, item.detail));
        let failed: Vec<String> = failed.collect();
        if !failed.is_empty() {
            page.heading("To fix before the tapeout");
            page.list(&failed);
        }
        if !warnings.is_empty() {
            page.heading("To be aware of");
            page.list(warnings);
        }
    }

    fn signoff_checklist(&self, page: &mut Page) {
        page.section("Signoff Checklist");
        let items = self.checklist.iter();
        let rows = items.map(|item| {
            let name = match is_advisory(&item.name) {
                true => format!("{} (advisory pre-check)", item.name),
                false => item.name.clone(),
            };
            vec![text(name), status(&item.status), text(&*item.detail)]
        });
        page.table(&["Check", "Result", "Detail"], rows.collect());
        if self.checklist.iter().any(|item| is_advisory(&item.name)) {
            page.note("Advisory pre-checks are built into OpenHIGHWAY. They can keep a design from being ready, but a pass does not replace the signoff tools.");
        }
    }

    fn layout_snapshot(&self, page: &mut Page) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        page.section("Layout Snapshot");
        let [width, height] = snapshot.size_um.map(|um| shown(Some(um), 1));
        let caption = format!("{}, {width} × {height} µm", snapshot.document_id);
        let title = format!("Layout of {}", self.subject.top());
        page.picture(&snapshot.png_base64, &title, &caption);
    }

    /// Power, performance and area.
    fn figures(&self, page: &mut Page) {
        let digital = self
            .run
            .as_ref()
            .and_then(|run| run.metrics.digital.as_ref());
        let power = self.report.power.as_ref();
        if digital.is_none() && power.is_none() {
            return;
        }
        page.section("Power, Performance and Area");
        let d = digital.cloned().unwrap_or_default();
        let as_number = |count: Option<u64>| count.map(|count| count as f64);
        // Those that a flow does not count among the cells of the design.
        let counts = self.run.as_ref();
        let counts = counts.and_then(|run| run.metrics.extra.get("instance_counts"));
        let physical = counts.and_then(|counts| counts["physical"].as_object());
        let physical = physical.map(|kinds| kinds.values().filter_map(Value::as_f64).sum());
        page.figures(&[
            ("Die area", d.die_area_um2, 0, "µm²"),
            ("Core area", d.core_area_um2, 0, "µm²"),
            ("Utilization", d.utilization_pct, 1, "%"),
            ("Cells", as_number(d.instance_count), 0, ""),
            ("Fill and tap cells", physical, 0, ""),
            ("Flip-flops", as_number(d.sequential_count), 0, ""),
            ("Wire length", d.total_wirelength_um, 0, "µm"),
            ("Setup WNS", d.wns_ns, 3, "ns"),
            ("Setup TNS", d.tns_ns, 3, "ns"),
            ("Hold WNS", d.hold_wns_ns, 3, "ns"),
            ("Highest clock", d.fmax_mhz, 1, "MHz"),
            (
                "Total power",
                d.total_power_mw.or(power.and_then(|p| p.total_mw)),
                3,
                "mW",
            ),
        ]);
        if let Some(power) = power {
            page.figures(&[
                ("Internal power", power.internal_mw, 3, "mW"),
                ("Switching power", power.switching_mw, 3, "mW"),
                ("Leakage power", power.leakage_mw, 6, "mW"),
            ]);
        }
    }

    /// The reports may be about an earlier stage than the layout.
    fn stage_note(&self, page: &mut Page) {
        if self.evidence.report.is_none()
            && let Some(stage) = &self.report.stage
        {
            page.note(&format!(
                "From the stage '{stage}', not from the final layout."
            ));
        }
    }

    fn timing(&self, page: &mut Page) {
        let corners = &self.report.sta_corners;
        if !corners.is_empty() {
            page.section("Static Timing by Corner");
            self.stage_note(page);
            let rows = corners.iter().map(|c| {
                vec![
                    code(&*c.corner_name),
                    margin(c.setup_wns_ns, 3),
                    margin(c.setup_tns_ns, 3),
                    margin(c.hold_wns_ns, 3),
                    margin(c.hold_tns_ns, 3),
                    count(c.max_slew_violations),
                    count(c.max_cap_violations),
                    number(c.total_power_mw, 3),
                    verdict(c.passed),
                ]
            });
            let titles = [
                "Corner",
                "#Setup WNS (ns)",
                "#Setup TNS (ns)",
                "#Hold WNS (ns)",
                "#Hold TNS (ns)",
                "#Slew",
                "#Capacitance",
                "#Power (mW)",
                "Result",
            ];
            page.table(&titles, rows.collect());
        }
        let paths = &self.report.critical_paths;
        if !paths.is_empty() {
            page.section("Critical Paths");
            self.stage_note(page);
            let rows = paths.iter().map(|path| {
                vec![
                    text(format!("{} {}", path.path_type, path.rank)),
                    code(&*path.startpoint),
                    code(&*path.endpoint),
                    code(path.clock_group.as_deref().unwrap_or("–")),
                    code(path.corner.as_deref().unwrap_or("–")),
                    margin(Some(path.slack_ns), 3),
                    count(path.logic_levels.map(u64::from)),
                ]
            });
            let titles = [
                "Path",
                "From",
                "To",
                "Clock",
                "Corner",
                "#Slack (ns)",
                "#Levels",
            ];
            page.table(&titles, rows.collect());
        }
    }

    fn ir_drop(&self, page: &mut Page) {
        let nets = &self.report.ir_drop;
        if nets.is_empty() {
            return;
        }
        page.section("Static IR Drop");
        self.stage_note(page);
        let rows = nets.iter().map(|net| {
            vec![
                code(&*net.net_name),
                code(net.corner_name.as_deref().unwrap_or("–")),
                number(net.supply_v, 2),
                number(Some(net.worst_drop_mv), 3),
                number(net.avg_drop_mv, 3),
                number(net.drop_pct, 2),
                // Up to twice the budget is a warning in the checklist.
                status(if net.passed { "pass" } else { "warn" }),
            ]
        });
        let titles = [
            "Net",
            "Corner",
            "#Supply (V)",
            "#Worst (mV)",
            "#Average (mV)",
            "#Worst (%)",
            "Within 5 %",
        ];
        page.table(&titles, rows.collect());
    }

    /// DRC, LVS and antennas.
    fn violations(&self, page: &mut Page) {
        let digital = self
            .evidence
            .run
            .as_ref()
            .and_then(|run| run.metrics.digital.as_ref());
        let markers = self.overlays.iter().flat_map(|overlays| &overlays.markers);
        let markers: Vec<_> = markers
            .filter(|m| m.kind != OverlayKind::TimingPath)
            .collect();
        if digital.is_none() && markers.is_empty() {
            return;
        }
        page.section("Physical Verification");
        if let Some(digital) = digital {
            let by_tool = self.evidence.drc_counts().into_iter();
            let mut rows: Vec<(String, Option<u64>)> = by_tool
                .map(|(tool, count)| (format!("DRC ({tool})"), Some(count)))
                .collect();
            if rows.is_empty() {
                // Of the router, as the checklist says.
                rows.push(("DRC (router)".into(), digital.drc_violations));
            }
            rows.push(("LVS".into(), digital.lvs_errors));
            rows.push(("Antennas".into(), digital.antenna_violations));
            let rows = rows.into_iter().map(|(name, errors)| {
                let result = match errors {
                    None => status("missing"),
                    Some(errors) => verdict(errors == 0),
                };
                vec![text(name), count(errors), result]
            });
            page.table(&["Check", "#Errors", "Result"], rows.collect());
        }
        if markers.is_empty() {
            return;
        }
        page.heading("Violations in the layout");
        let rows = markers.iter().take(MAX_EXAMPLES).map(|marker| {
            vec![
                code(marker.rule.as_deref().unwrap_or("–")),
                text(&*marker.label),
                um(&marker.bounds_um),
                place(marker.source_file.as_ref(), marker.source_line),
            ]
        });
        page.table(
            &["Rule", "Violation", "Place (µm)", "Report"],
            rows.collect(),
        );
        if markers.len() > MAX_EXAMPLES {
            page.note(&format!(
                "{} more are in the reports of the tools.",
                markers.len() - MAX_EXAMPLES
            ));
        }
    }

    fn hierarchy(&self, page: &mut Page) {
        let modules = &self.report.hierarchy_area;
        if modules.is_empty() {
            return;
        }
        page.section("Area by Module");
        let rows = modules.iter().map(|module| {
            vec![
                code(&*module.module_name),
                count(Some(module.instance_count)),
                count(module.sequential_count),
                number(module.area_um2, 1),
                number(module.area_pct, 1),
            ]
        });
        let titles = [
            "Module",
            "#Cells",
            "#Flip-flops",
            "#Area (µm²)",
            "#Share (%)",
        ];
        page.table(&titles, rows.collect());
    }

    fn equivalence(&self, page: &mut Page) {
        let proofs = &self.evidence.proofs;
        if proofs.is_empty() {
            return;
        }
        page.section("Formal Equivalence (LEC)");
        let rows = proofs.iter().map(|proof| {
            let result = &proof.saved.result;
            let stage = match result.target_stage {
                LecTargetStage::PostPnr => "After place and route",
                LecTargetStage::PostSynth => "After synthesis",
            };
            vec![
                text(stage),
                code(&*result.netlist_path),
                code(&*result.engine),
                count(Some(result.checked_points)),
                count(Some(result.unproven_points)),
                match proof.is_current() {
                    true => verdict(result.passed),
                    false => status("warn"),
                },
                text(match proof.outdated {
                    None => &*result.detail,
                    Some(outdated) => outdated.reason(),
                }),
            ]
        });
        let titles = [
            "Stage",
            "Netlist",
            "Engine",
            "#Compared",
            "#Not proven",
            "Result",
            "Detail",
        ];
        page.table(&titles, rows.collect());
        let mismatches = proofs.iter().filter(|proof| proof.is_current());
        let mismatches = mismatches.flat_map(|proof| &proof.saved.result.mismatches);
        let rows = mismatches.take(MAX_EXAMPLES);
        let rows: Vec<_> = rows
            .map(|m| vec![code(&*m.signal), text(&*m.reason)])
            .collect();
        if !rows.is_empty() {
            page.heading("Differences");
            page.table(&["Signal", "Reason"], rows);
        }
    }

    fn regression(&self, page: &mut Page) {
        let Some(regression) = &self.regression else {
            return;
        };
        page.section("RTL Regression and Coverage");
        page.paragraph(&format!(
            "{} of {} tests passed on {}.",
            regression.passed_tests,
            regression.total_tests,
            regression.started_at.format("%Y-%m-%d %H:%M UTC")
        ));
        let rows = regression.results.iter().map(|test| {
            vec![
                count(Some(u64::from(test.index))),
                code(&*test.testbench_file),
                text(&*test.simulator_used),
                number(test.duration_ms.map(|ms| ms as f64 / 1e3), 2),
                verdict(test.status == "passed"),
                text(test.error.as_deref().unwrap_or_default()),
            ]
        });
        let titles = [
            "#No.",
            "Testbench",
            "Simulator",
            "#Time (s)",
            "Result",
            "Error",
        ];
        page.table(&titles, rows.collect());
        let Some(coverage) = &regression.coverage else {
            return;
        };
        page.heading("Coverage");
        page.figures(&[
            ("Lines", Some(coverage.line_coverage_pct), 1, "%"),
            ("Toggles", Some(coverage.toggle_coverage_pct), 1, "%"),
        ]);
        let rows = coverage.files.iter().map(|file| {
            let of = |hit: u32, total: u32| Cell::from_counts(hit, total);
            vec![
                code(&*file.file_path),
                of(file.lines_hit, file.lines_total),
                number(Some(file.line_pct), 1),
                of(file.toggles_hit, file.toggles_total),
                number(Some(file.toggle_pct), 1),
            ]
        });
        let titles = ["File", "#Lines", "#Lines (%)", "#Toggles", "#Toggles (%)"];
        page.table(&titles, rows.collect());
    }

    fn analog_corners(&self, page: &mut Page) {
        let corners = self.run.as_ref().map(|run| &run.metrics.analog_corners);
        let Some(corners) = corners.filter(|corners| !corners.is_empty()) else {
            return;
        };
        page.section("Analog PVT Corners");
        type Column = (&'static str, usize, fn(&AnalogCornerMetrics) -> Option<f64>);
        const COLUMNS: [Column; 6] = [
            ("#DC gain (dB)", 1, |c| c.dc_gain_db),
            ("#UGBW (MHz)", 3, |c| c.ugbw_hz.map(|hz| hz / 1e6)),
            ("#Phase margin (°)", 1, |c| c.phase_margin_deg),
            ("#Gain margin (dB)", 1, |c| c.gain_margin_db),
            ("#Power (mW)", 4, |c| c.power_mw),
            ("#Noise (µV rms)", 2, |c| c.integrated_noise_uvrms),
        ];
        // Only what was measured.
        let columns = COLUMNS
            .iter()
            .filter(|(.., get)| corners.iter().any(|c| get(c).is_some()));
        let columns: Vec<&Column> = columns.collect();
        let specs = corners.iter().flat_map(|corner| corner.custom_specs.keys());
        let specs: BTreeSet<&String> = specs.collect();
        let specs: Vec<&String> = specs.into_iter().take(MAX_SPECS).collect();
        let rows = corners.iter().map(|corner| {
            let mut row = vec![
                code(&*corner.corner_name),
                text(&*corner.process),
                number(Some(corner.voltage_v), 2),
                number(Some(corner.temperature_c), 0),
            ];
            row.extend(
                columns
                    .iter()
                    .map(|(_, digits, get)| number(get(corner), *digits)),
            );
            let values = specs.iter().map(|spec| corner.custom_specs.get(*spec));
            row.extend(values.map(|value| match value {
                Some(value) => Cell::from_measurement(*value),
                None => number(None, 0),
            }));
            row.push(verdict(corner.passed));
            row
        });
        let mut titles = vec!["Corner", "Process", "#Supply (V)", "#Temperature (°C)"];
        titles.extend(columns.iter().map(|(title, ..)| *title));
        let names: Vec<String> = specs.iter().map(|spec| format!("#{spec}")).collect();
        titles.extend(names.iter().map(String::as_str));
        titles.push("Result");
        page.table(&titles, rows.collect());
    }

    fn monte_carlo(&self, page: &mut Page) {
        let Some(record) = &self.monte_carlo else {
            return;
        };
        page.section("Monte Carlo Yield");
        page.figures(&[
            ("Yield", Some(record.overall_yield_pct), 1, "%"),
            ("Passed", Some(f64::from(record.passed_trials)), 0, "trials"),
            (
                "Simulated",
                Some(f64::from(record.completed_trials)),
                0,
                "trials",
            ),
        ]);
        let mode = serde_json::to_value(record.mode).ok();
        let mode = mode
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .replace('_', " ");
        page.note(&format!(
            "Corner {}, variation: {mode}, seed {}.",
            record.corner, record.seed
        ));
        if let Some(warning) = &record.warning {
            page.note(warning);
        }
        let rows = record.stats.iter().map(|stat| {
            let value = Cell::from_measurement;
            let limit = |limit: Option<f64>| limit.map_or(number(None, 0), value);
            vec![
                code(&*stat.name),
                text(stat.unit.as_deref().unwrap_or_default()),
                value(stat.mean),
                value(stat.std_dev),
                value(stat.sigma3_low),
                value(stat.sigma3_high),
                limit(stat.limit_min),
                limit(stat.limit_max),
                number(Some(stat.yield_pct), 1),
            ]
        });
        let titles = [
            "Measurement",
            "Unit",
            "#Mean",
            "#σ",
            "#-3σ",
            "#+3σ",
            "#Lowest allowed",
            "#Highest allowed",
            "#Yield (%)",
        ];
        page.table(&titles, rows.collect());
    }
}

/// DRC, LVS and the extraction of an analog layout.
fn analog_layout(page: &mut Page, analog: &AnalogEvidence) {
    let AnalogSignoff { drc, lvs, pex, .. } = &analog.signoff;
    let mut rows = Vec::new();
    let mut add = |name: &str, about: &LayoutCheck, result: Cell, detail: &str| {
        rows.push(vec![
            text(name),
            code(&*about.layout_path),
            code(&*about.cell_name),
            text(shown_time(about.started_at)),
            result,
            text(detail),
        ]);
    };
    if let Some(saved) = drc {
        let result = &saved.result;
        add("DRC", &saved.about, verdict(result.passed), &result.detail);
    }
    if let Some(saved) = lvs {
        let result = &saved.result;
        add("LVS", &saved.about, verdict(result.passed), &result.detail);
    }
    if let Some(saved) = pex {
        let result = &saved.result;
        let detail = format!(
            "{}: {} capacitors, {} resistors",
            result.pex_netlist_path, result.parasitic_caps, result.parasitic_resistors
        );
        let status = status(if result.port_order_matched {
            "pass"
        } else {
            "warn"
        });
        add("Parasitics", &saved.about, status, &detail);
    }
    if rows.is_empty() {
        return;
    }
    page.section("Analog Physical Verification");
    let titles = ["Check", "Layout", "Cell", "Time", "Result", "Detail"];
    page.table(&titles, rows);
    let rules = drc.iter().flat_map(|saved| &saved.result.rules);
    let rows = rules.take(MAX_EXAMPLES);
    let rows: Vec<_> = rows
        .map(|rule| vec![text(&*rule.rule), count(Some(rule.count))])
        .collect();
    if !rows.is_empty() {
        page.heading("Violated design rules");
        page.table(&["Rule", "#Violations"], rows);
    }
}

/// What a built-in audit is worth.
fn about_audit(page: &mut Page, note: Option<&str>, otherwise: &str) {
    let badge = Badge::warning("Advisory pre-check");
    page.flagged(&badge, note.unwrap_or(otherwise));
}

fn crossings(page: &mut Page, audit: &CdcAuditResponse) {
    page.section("CDC/RDC Audit");
    about_audit(
        page,
        audit.coverage_note.as_deref(),
        "It does not replace dedicated formal CDC signoff.",
    );
    if let Some(gaps) = gaps(audit) {
        page.flagged(&Badge::warning("Incomplete"), &gaps);
    }
    let engine = match audit.engine.as_str() {
        "yosys_netlist" => "Netlist of the last synthesis",
        _ => "RTL sources",
    };
    page.facts(&[
        ("Read from", engine.into()),
        ("Clocks", audit.clocks.join(", ")),
        ("Asynchronous resets", audit.resets.join(", ")),
    ]);
    if audit.matrix.is_empty() {
        page.paragraph("No signal goes from one clock to another.");
    } else {
        let rows = audit.matrix.iter().map(|cell| {
            let as_count = |number: u32| count(Some(u64::from(number)));
            vec![
                code(&*cell.src_clock),
                code(&*cell.dst_clock),
                as_count(cell.crossing_count),
                as_count(cell.synced_count),
                as_count(cell.violation_count),
            ]
        });
        let titles = ["From", "To", "#Signals", "#Synchronized", "#Violations"];
        page.table(&titles, rows.collect());
    }
    if !audit.violations.is_empty() {
        page.heading("Violations");
        let rows = audit.violations.iter().map(|v| {
            vec![
                severity(v.severity),
                code(&*v.rule_id),
                code(match v.bit_width {
                    0 | 1 => v.signal.clone(),
                    bits => format!("{} ({bits} bits)", v.signal),
                }),
                place(v.file_path.as_ref(), v.line),
                text(format!(
                    "{}. {}",
                    v.message.trim_end_matches('.'),
                    v.recommendation
                )),
            ]
        });
        let titles = ["Severity", "Rule", "Signal", "Place", "Problem"];
        page.table(&titles, rows.collect());
    }
    if !audit.warnings.is_empty() {
        page.heading("Notes");
        page.list(&audit.warnings);
    }
}

fn constraints(page: &mut Page, audit: &SdcAuditResponse) {
    page.section("SDC Audit");
    about_audit(
        page,
        audit.coverage_note.as_deref(),
        "It does not replace the timing analysis in OpenSTA.",
    );
    page.paragraph(&format!("{}.", audit.summary.trim_end_matches('.')));
    let endpoints = match audit.unconstrained_endpoints {
        // Or not known.
        0 => String::new(),
        count => shown(Some(count as f64), 0),
    };
    page.facts(&[
        (
            "Constraints",
            audit
                .sdc_path
                .clone()
                .unwrap_or_else(|| "made by the flow".into()),
        ),
        (
            "Inputs without delay",
            audit.unconstrained_inputs.join(", "),
        ),
        (
            "Outputs without delay",
            audit.unconstrained_outputs.join(", "),
        ),
        ("Unconstrained endpoints", endpoints),
    ]);
    if !audit.defined_clocks.is_empty() {
        let rows = audit.defined_clocks.iter().map(|clock| {
            let frequency = clock.period_ns.filter(|ns| *ns > 0.0).map(|ns| 1e3 / ns);
            vec![
                code(&*clock.name),
                number(clock.period_ns, 3),
                number(frequency, 1),
                code(clock.ports.join(", ")),
            ]
        });
        page.table(
            &["Clock", "#Period (ns)", "#MHz", "Defined at"],
            rows.collect(),
        );
    }
    if !audit.issues.is_empty() {
        let rows = audit.issues.iter().map(|issue| {
            vec![
                severity(issue.severity),
                text(&*issue.title),
                text(&*issue.detail),
            ]
        });
        page.table(&["Severity", "Issue", "Detail"], rows.collect());
    }
}
