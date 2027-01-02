//! `openhighway lint` and `openhighway lvs`.

use openhighway_core::{
    DiagnosticSeverity, LvsResult, RtlLintRequest, RtlLintResponse, RunLvsRequest,
};
use openhighway_executor::RunManager;
use std::process::ExitCode;

use crate::Error;
use crate::run::{INTERRUPTED, stop_requested};

pub(crate) async fn lint(
    runs: &RunManager,
    request: RtlLintRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    // Dropping the work stops its processes.
    let result = tokio::select! {
        result = runs.lint_rtl(request) => result?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(INTERRUPTED));
        }
    };
    match json {
        true => println!("{}", serde_json::to_string_pretty(&result)?),
        false => print!("{}", describe_lint(&result)),
    }
    Ok(exit_code(result.passed))
}

pub(crate) async fn lvs(
    runs: &RunManager,
    request: RunLvsRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    let result = tokio::select! {
        result = runs.run_lvs(request) => result?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(INTERRUPTED));
        }
    };
    match json {
        true => println!("{}", serde_json::to_string_pretty(&result)?),
        false => print!("{}", describe_lvs(&result)),
    }
    Ok(exit_code(result.passed))
}

pub(crate) fn exit_code(passed: bool) -> ExitCode {
    match passed {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

fn describe_lint(result: &RtlLintResponse) -> String {
    let mut text = String::new();
    for issue in &result.issues {
        if let Some(path) = &issue.file_path {
            text += path;
            for number in [issue.line, issue.column].into_iter().flatten() {
                text += &format!(":{number}");
            }
            text += ": ";
        }
        let severity = match issue.severity {
            DiagnosticSeverity::Error => "error",
            _ => "warning",
        };
        text += &format!("{severity}: [{}] {}\n", issue.code, issue.message);
    }
    text + &format!(
        "{}: {} errors, {} warnings in {:.1} s\n",
        result.tool_used,
        result.error_count,
        result.warning_count,
        result.duration_ms as f64 / 1e3
    )
}

pub(crate) fn describe_lvs(result: &LvsResult) -> String {
    let mut text = String::new();
    for mismatch in &result.mismatches {
        text += &format!("{}: {}\n", mismatch.kind, mismatch.summary);
    }
    text += &format!("{}\n", result.detail);
    if let (Some(nets), Some(devices)) = (result.matched_nets, result.matched_devices) {
        text += &format!("Matched: {nets} nets, {devices} devices\n");
    }
    if let Some(path) = &result.report_path {
        text += &format!("Report: {path}\n");
    }
    text
}
