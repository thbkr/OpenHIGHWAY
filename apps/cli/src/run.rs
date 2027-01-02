//! `openhighway run`: starts a flow and prints its events until it has finished.

use openhighway_core::{
    AnalyzeDiagnosticsRequest, AppEvent, FlowDiagnostic, FlowResumeOptions, LogLine, LogSeverity,
    NodeStatus, ProjectManifest, QuickFixAction, RunMetrics, RunRecord,
};
use openhighway_diagnostics::analyze_in;
use openhighway_executor::RunManager;
use openhighway_rtl::{unusable_constraints, unusable_sources};
use openhighway_workspace::Workspace;
use std::path::Path;
use std::process::ExitCode;

use crate::Error;

/// Exit code of programs stopped with Ctrl-C.
pub(crate) const INTERRUPTED: u8 = 130;
/// How many problems with files are shown.
const MAX_FILES: usize = 20;

/// Fails if the sources of a run or its constraints are missing or cannot be read. Synthesis would only say that
/// there is no rule to make them, or say so after it has run for a while. Runs that start in the middle of the flow
/// do not need them any more.
pub(crate) fn require_inputs(
    project: &ProjectManifest,
    resume: &FlowResumeOptions,
    root: &Path,
) -> Result<(), Error> {
    if resume.from_node_id.is_some() {
        return Ok(());
    }
    let workspace = Workspace::open(root)?;
    let mut unusable = unusable_sources(&workspace, project)?;
    let what = match unusable.is_empty() {
        true => "constraints",
        false => "sources",
    };
    unusable.extend(unusable_constraints(&workspace, project)?);
    if unusable.is_empty() {
        return Ok(());
    }
    let mut text = format!("the run was not started, because it cannot use its {what}:\n");
    for issue in unusable.iter().take(MAX_FILES) {
        text += &format!("  {}: {}\n", issue.title, issue.detail);
    }
    if unusable.len() > MAX_FILES {
        text += &format!("  and {} more\n", unusable.len() - MAX_FILES);
    }
    text += &format!(
        "The project directory is {}. Choose another one with --workspace.",
        root.display()
    );
    Err(text.into())
}

pub(crate) async fn run(
    runs: &RunManager,
    project: ProjectManifest,
    target_node_id: Option<String>,
    resume: FlowResumeOptions,
    root: &Path,
    json: bool,
) -> Result<ExitCode, Error> {
    let mut events = runs.subscribe();
    let run_id = runs.resume_run(project.clone(), target_node_id, resume)?;
    // To explain problems at the end.
    let mut analysis = AnalyzeDiagnosticsRequest {
        project,
        logs: Vec::new(),
        metrics: None,
        failed_node_id: None,
    };
    let mut interrupted = false;
    let mut has_started = false;
    loop {
        let event = tokio::select! {
            event = events.next() => event.ok_or("the event stream ended early")?,
            _ = stop_requested() => {
                if interrupted {
                    continue;
                }
                interrupted = true;
                eprintln!("Cancelling, waiting for the tools to stop");
                // It may have just finished.
                runs.cancel_run(&run_id);
                continue;
            }
        };
        // It is described again at its end, with the files of its stages.
        let is_known = has_started && matches!(event, AppEvent::RunStarted { .. });
        has_started |= matches!(event, AppEvent::RunStarted { .. });
        if json {
            println!("{}", serde_json::to_string(&event)?);
        } else if !is_known {
            print_event(&event, &analysis.logs);
        }
        match &event {
            AppEvent::LogBatch { lines, .. } => analysis.logs.extend_from_slice(lines),
            AppEvent::NodeStatusChanged {
                node_id,
                status: NodeStatus::Failed,
                ..
            } => {
                analysis.failed_node_id.get_or_insert(node_id.clone());
            }
            _ => {}
        }
        if let AppEvent::RunFinished { record } = event {
            if !json && !interrupted {
                analysis.metrics = Some(record.metrics.clone());
                print_diagnostics(root, &analysis);
            }
            return Ok(match record.succeeded {
                true => ExitCode::SUCCESS,
                false if interrupted => ExitCode::from(INTERRUPTED),
                false => ExitCode::FAILURE,
            });
        }
    }
}

/// Ctrl-C, or `kill` by a script or job scheduler. The tools run in process groups and
/// containers of their own, so they have to be stopped explicitly in both cases.
pub(crate) async fn stop_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// `logs` are the lines that were shown before.
fn print_event(event: &AppEvent, logs: &[LogLine]) {
    match event {
        AppEvent::RunStarted { run_id, .. } => println!("Started {run_id}"),
        AppEvent::NodeStatusChanged {
            node_id, status, ..
        } => println!("[{node_id}] {}", status_text(*status)),
        AppEvent::LogBatch { lines, .. } => {
            for line in lines {
                let level = match line.severity {
                    LogSeverity::Warning => "warning: ",
                    LogSeverity::Error => "error: ",
                    _ => "",
                };
                match &line.node_id {
                    Some(node) => println!("[{node}] {level}{}", line.text),
                    None => println!("{level}{}", line.text),
                }
            }
        }
        AppEvent::RunFinished { record } => print_record(record),
        AppEvent::Error { message } => eprintln!("error: {}", without_advice(message, logs)),
        // The final metrics are part of the record.
        _ => {}
    }
}

/// An error that was also logged, without the lines below it that would only be shown again. The first one stays,
/// because the log goes to another stream.
fn without_advice(message: &str, logs: &[LogLine]) -> String {
    let is_new = |line: &&str| !logs.iter().any(|log| log.text == **line);
    let mut lines = message.lines();
    let first = lines.next().unwrap_or_default();
    let lines = std::iter::once(first).chain(lines.filter(is_new));
    lines.collect::<Vec<_>>().join("\n")
}

/// Whether the log has told already what to do about a problem. Errors about Docker have the command for it.
fn is_told(diagnostic: &FlowDiagnostic, logs: &[LogLine]) -> bool {
    let told = |command: &str| {
        let mut commands = logs
            .iter()
            .filter_map(|log| log.text.strip_prefix("Command: "));
        commands.any(|known| known == command)
    };
    diagnostic.quick_fixes.iter().any(|fix| match &fix.action {
        QuickFixAction::RunCommandHint { command } => told(command),
        _ => false,
    })
}

fn print_diagnostics(root: &Path, analysis: &AnalyzeDiagnosticsRequest) {
    let workspace = Workspace::open(root).ok();
    let diagnostics = analyze_in(workspace.as_ref(), analysis).diagnostics;
    for diagnostic in diagnostics.iter().filter(|d| !is_told(d, &analysis.logs)) {
        println!("\n{}: {}", diagnostic.title, diagnostic.summary);
        if let Some(evidence) = &diagnostic.evidence {
            println!("  > {evidence}");
        }
        for fix in &diagnostic.quick_fixes {
            let detail = match &fix.action {
                QuickFixAction::SetConfig { key, value, .. } => format!(" ({key} = {value})"),
                QuickFixAction::RunCommandHint { command } => format!(": {command}"),
                _ => String::new(),
            };
            println!("  - {}{detail}", fix.label);
        }
    }
}

fn status_text(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Pending => "pending",
        NodeStatus::Queued => "queued",
        NodeStatus::Running => "running",
        NodeStatus::Succeeded => "succeeded",
        NodeStatus::SucceededWithWarnings => "succeeded with warnings",
        NodeStatus::Failed => "failed",
        NodeStatus::Skipped => "skipped",
        NodeStatus::Cancelled => "cancelled",
    }
}

fn print_record(record: &RunRecord) {
    let outcome = if record.succeeded {
        "Finished"
    } else {
        "Did not finish"
    };
    println!(
        "\n{outcome} after {:.1} s",
        record.duration_secs.unwrap_or_default()
    );
    for line in metric_lines(&record.metrics) {
        println!("  {line}");
    }
}

pub(crate) fn metric_lines(metrics: &RunMetrics) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(m) = &metrics.digital {
        let count = |n: Option<u64>| n.map(|n| n as f64);
        let rows = [
            ("Die area", m.die_area_um2, "um²"),
            ("Synthesis area", m.synth_area_um2, "um²"),
            ("Utilization", m.utilization_pct, "%"),
            ("Instances", count(m.instance_count), ""),
            ("Flip-flops", count(m.sequential_count), ""),
            ("Setup WNS", m.wns_ns, "ns"),
            ("Setup TNS", m.tns_ns, "ns"),
            ("Hold WNS", m.hold_wns_ns, "ns"),
            ("Fmax", m.fmax_mhz, "MHz"),
            ("Power", m.total_power_mw, "mW"),
            ("DRC violations", count(m.drc_violations), ""),
            ("LVS errors", count(m.lvs_errors), ""),
            ("Antenna violations", count(m.antenna_violations), ""),
        ];
        for (name, value, unit) in rows {
            if let Some(value) = value {
                lines.push(format!("{name}: {} {unit}", short(value)).trim_end().into());
            }
        }
        let physical = metrics.extra.get("instance_counts").map(|c| &c["physical"]);
        let physical = physical.and_then(serde_json::Value::as_object);
        for (class, count) in physical.into_iter().flatten() {
            lines.push(format!("Not among the instances: {count} {class}s").replace('_', " "));
        }
    }
    for c in &metrics.analog_corners {
        let mut line = format!(
            "{}: {}, {} V, {} °C",
            c.corner_name,
            if c.passed { "passed" } else { "failed" },
            c.voltage_v,
            c.temperature_c
        );
        let fields = [
            ("gain", c.dc_gain_db, " dB"),
            ("UGBW", c.ugbw_hz, " Hz"),
            ("phase margin", c.phase_margin_deg, "°"),
            ("power", c.power_mw, " mW"),
        ];
        for (name, value, unit) in fields {
            if let Some(value) = value {
                line += &format!(", {name} {}{unit}", short(value));
            }
        }
        for (name, value) in &c.custom_specs {
            line += &format!(", {name} {}", short(*value));
        }
        lines.push(line);
        lines.extend(
            c.failed_specs
                .iter()
                .map(|spec| format!("  missed: {spec}")),
        );
        lines.extend(c.warnings.iter().map(|text| format!("  warning: {text}")));
    }
    if let Some(layout) = metrics
        .extra
        .get("layout_document")
        .and_then(|v| v.as_str())
    {
        lines.push(format!("Layout: {layout}"));
    }
    lines
}

/// Four significant digits, without an exponent for everyday magnitudes.
fn short(value: f64) -> String {
    let magnitude = value.abs();
    if value.fract() == 0.0 && magnitude < 1e6 {
        format!("{value}")
    } else if (1e-3..1e6).contains(&magnitude) {
        let digits = 3 - magnitude.log10().floor() as i32;
        format!("{value:.*}", digits.max(0) as usize)
    } else {
        format!("{value:.3e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::AnalogCornerMetrics;

    #[test]
    fn numbers_keep_four_significant_digits() {
        let shown = [0.0, 87.0, 1698.6, 81.0712, -0.31234, 1.59193e10, 7.2e-7].map(short);
        let expected = [
            "0", "87", "1699", "81.07", "-0.3123", "1.592e10", "7.200e-7",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn corners_are_listed_with_their_measurements() {
        let metrics = RunMetrics {
            analog_corners: vec![AnalogCornerMetrics {
                corner_name: "ss_125c".into(),
                voltage_v: 1.62,
                temperature_c: 125.0,
                dc_gain_db: Some(60.0),
                custom_specs: [("slew".to_string(), 2.5)].into(),
                failed_specs: vec!["dc_gain_db: 60 < 70".into()],
                warnings: vec!["Fixed 1.8V supply ignored corner VDD (1.62V)".into()],
                ..AnalogCornerMetrics::default()
            }],
            ..RunMetrics::default()
        };
        assert_eq!(
            metric_lines(&metrics),
            [
                "ss_125c: failed, 1.62 V, 125 °C, gain 60 dB, slew 2.500",
                "  missed: dc_gain_db: 60 < 70",
                "  warning: Fixed 1.8V supply ignored corner VDD (1.62V)",
            ]
        );
    }
}
