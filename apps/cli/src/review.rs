//! `openhighway overlays`, `inspect`, `cdc`, `sdc` and `trr`.

use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, DiagnosticSeverity, HeatmapKind, LayoutInspectHit,
    LayoutInspectRequest, LayoutSignoffOverlays, SdcAuditRequest, SdcAuditResponse,
    TrrReportRequest, TrrReportResponse,
};
use openhighway_executor::RunManager;
use openhighway_reports::{inspect_layout_point, layout_overlays, sdc_audit};
use openhighway_rtl::cdc_audit;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::Workspace;
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use crate::Error;
use crate::run::{INTERRUPTED, stop_requested};
use crate::verify::exit_code;

pub(crate) fn print<T: Serialize>(
    answer: &T,
    json: bool,
    describe: impl Fn(&T) -> String,
) -> Result<(), Error> {
    match json {
        true => println!("{}", serde_json::to_string_pretty(answer)?),
        false => print!("{}", describe(answer)),
    }
    Ok(())
}

fn severity(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}

pub(crate) fn notes(warnings: &[String]) -> String {
    let notes = warnings.iter().map(|warning| format!("Note: {warning}\n"));
    notes.collect()
}

pub(crate) fn overlays(root: PathBuf, project_id: &str, json: bool) -> Result<ExitCode, Error> {
    let layouts = LayoutStore::new(root.clone());
    let overlays = layout_overlays(&root, project_id, &layouts)?;
    print(&overlays, json, describe_overlays)?;
    Ok(ExitCode::SUCCESS)
}

fn describe_overlays(overlays: &LayoutSignoffOverlays) -> String {
    let mut text = String::new();
    for marker in &overlays.markers {
        let [x0, y0, x1, y1] = marker.bounds_um;
        text += &format!(
            "{:<8} ({x0:.3}, {y0:.3}) - ({x1:.3}, {y1:.3}) {}\n",
            severity(marker.severity),
            marker.label
        );
    }
    for map in &overlays.heatmaps {
        let kind = match map.kind {
            HeatmapKind::IrDrop => "IR drop",
            HeatmapKind::DynamicIrDrop => "Dynamic IR drop",
            HeatmapKind::Congestion => "Congestion",
            HeatmapKind::Density => "Density",
        };
        text += &format!(
            "{kind}: {} x {} cells, {:.3} to {:.3} {}\n",
            map.cols, map.rows, map.min_value, map.max_value, map.unit
        );
    }
    if overlays.markers.is_empty() && overlays.heatmaps.is_empty() {
        text += "There is no layout yet\n";
    }
    text + &notes(&overlays.warnings)
}

pub(crate) fn inspect(
    root: PathBuf,
    request: &LayoutInspectRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    let layouts = LayoutStore::new(root.clone());
    let found = inspect_layout_point(&root, &layouts, request)?;
    print(&found, json, |found| match found.hits.is_empty() {
        true => "There is nothing at this point\n".into(),
        false => found.hits.iter().map(describe_hit).collect(),
    })?;
    Ok(ExitCode::SUCCESS)
}

fn describe_hit(hit: &LayoutInspectHit) -> String {
    let [x0, y0, x1, y1] = hit.bounds_um;
    let mut text = format!("{:<8} {}", hit.kind, hit.name);
    for detail in [&hit.cell_type, &hit.layer, &hit.orientation] {
        if let Some(detail) = detail {
            text += &format!(", {detail}");
        }
    }
    text += &format!(", ({x0:.3}, {y0:.3}) - ({x1:.3}, {y1:.3})");
    if !hit.nets.is_empty() {
        text += &format!(", nets: {}", hit.nets.join(" "));
    }
    if let Some(slack) = hit.worst_slack_ns {
        text += &format!(", worst slack {slack:.3} ns");
    }
    text + "\n"
}

pub(crate) fn cdc(root: PathBuf, request: &CdcAuditRequest, json: bool) -> Result<ExitCode, Error> {
    let audit = cdc_audit(&Workspace::open(&root)?, request)?;
    print(&audit, json, describe_crossings)?;
    Ok(exit_code(audit.passed))
}

/// What an audit is worth.
fn about(note: Option<&str>) -> String {
    note.map(|note| format!("{note}\n")).unwrap_or_default()
}

fn describe_crossings(audit: &CdcAuditResponse) -> String {
    let mut text = String::new();
    for violation in &audit.violations {
        let place = match (&violation.file_path, violation.line) {
            (Some(path), Some(line)) => format!("{path}:{line}: "),
            (Some(path), None) => format!("{path}: "),
            _ => String::new(),
        };
        text += &format!(
            "{place}{}: {} [{}]\n  {}\n",
            severity(violation.severity),
            violation.message,
            violation.rule_id,
            violation.recommendation
        );
    }
    for cell in &audit.matrix {
        text += &format!(
            "{} to {}: {} crossings, {} synchronized, {} violations\n",
            cell.src_clock,
            cell.dst_clock,
            cell.crossing_count,
            cell.synced_count,
            cell.violation_count
        );
    }
    text += &notes(&audit.warnings);
    if audit.incomplete {
        text += "Incomplete: not all of the design was seen, so it cannot pass\n";
    }
    text += &about(audit.coverage_note.as_deref());
    text + &format!(
        "{} clocks and {} asynchronous resets, read with {} in {} ms\n{}\n",
        audit.clocks.len(),
        audit.resets.len(),
        audit.engine,
        audit.duration_ms,
        if audit.passed { "Passed" } else { "Failed" }
    )
}

pub(crate) fn sdc(root: PathBuf, request: &SdcAuditRequest, json: bool) -> Result<ExitCode, Error> {
    let audit = sdc_audit(&Workspace::open(&root)?, request)?;
    print(&audit, json, describe_constraints)?;
    Ok(exit_code(audit.passed))
}

fn describe_constraints(audit: &SdcAuditResponse) -> String {
    let mut text = String::new();
    for issue in &audit.issues {
        let severity = severity(issue.severity);
        text += &format!(
            "{severity}: {} [{}]\n  {}\n",
            issue.title, issue.code, issue.detail
        );
    }
    for clock in &audit.defined_clocks {
        let period = clock.period_ns.map(|ns| format!(", {ns} ns"));
        // Not known if the port does not exist.
        let place = match clock.ports.is_empty() {
            true => String::new(),
            false => format!(" at {}", clock.ports.join(" ")),
        };
        let period = period.unwrap_or_default();
        text += &format!("Clock {}{period}{place}\n", clock.name);
    }
    if let Some(path) = &audit.sdc_path {
        text += &format!("Constraints: {path}\n");
    }
    text += &about(audit.coverage_note.as_deref());
    text + &format!("{}\n", audit.summary)
}

pub(crate) async fn trr(
    root: PathBuf,
    runs: &RunManager,
    request: TrrReportRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    let layouts = Arc::new(LayoutStore::new(root));
    let report = tokio::select! {
        report = runs.generate_trr_report(request, layouts) => report?,
        _ = stop_requested() => return Ok(ExitCode::from(INTERRUPTED)),
    };
    print(&report, json, describe_report)?;
    Ok(exit_code(report.ready_for_tapeout))
}

fn describe_report(report: &TrrReportResponse) -> String {
    let mut text = String::new();
    for item in &report.checklist {
        text += &format!("{:<8} {}: {}\n", item.status, item.name, item.detail);
    }
    text += &notes(&report.warnings);
    text += match report.ready_for_tapeout {
        true => "Ready for tapeout\n",
        false => "Not ready for tapeout\n",
    };
    text + &format!(
        "Report: {} ({:.1} MB)\n",
        report.html_path,
        report.size_bytes as f64 / 1e6
    )
}
