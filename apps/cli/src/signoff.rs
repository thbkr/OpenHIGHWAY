//! `openhighway lec`, `openhighway regress` and `openhighway tapeout`.

use openhighway_core::{
    AppEvent, CoverageSummary, LecRequest, LecResult, RegressionRecord, RegressionRequest,
    RegressionTestOutcome, TapeoutExportRequest, TapeoutExportResponse,
};
use openhighway_executor::RunManager;
use std::process::ExitCode;

use crate::Error;
use crate::run::{INTERRUPTED, stop_requested};
use crate::verify::exit_code;

pub(crate) async fn lec(
    runs: &RunManager,
    request: LecRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    // Dropping the work stops its processes.
    let result = tokio::select! {
        result = runs.run_formal_lec(request) => result?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(INTERRUPTED));
        }
    };
    match json {
        true => println!("{}", serde_json::to_string_pretty(&result)?),
        false => print!("{}", describe_lec(&result)),
    }
    Ok(exit_code(result.passed))
}

fn describe_lec(result: &LecResult) -> String {
    let mut text = String::new();
    for mismatch in &result.mismatches {
        text += &format!("{}: {}\n", mismatch.signal, mismatch.reason);
    }
    text += &format!("{}\nNetlist: {}\n", result.detail, result.netlist_path);
    text += &format!(
        "Compared with {} in {:.1} s\n",
        result.engine,
        result.duration_ms as f64 / 1e3
    );
    if !result.blackboxed_macros.is_empty() {
        text += &format!("Black boxes: {}\n", result.blackboxed_macros.join(", "));
    }
    if result.svf_guidance_used == Some(true) {
        text += "The synthesis told how it has coded the state machines\n";
    }
    if let Some(path) = &result.report_path {
        text += &format!("Report: {path}\n");
    }
    text
}

/// Runs a regression, and prints how each test ends.
pub(crate) async fn regress(
    runs: &RunManager,
    request: RegressionRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    let mut events = runs.subscribe();
    let reg_id = runs.start_rtl_regression(request).await?.reg_id;
    let mut printed = Vec::new();
    let mut interrupted = false;
    loop {
        let event = tokio::select! {
            event = events.next() => event.ok_or("the event stream ended early")?,
            _ = stop_requested() => {
                if !interrupted {
                    interrupted = true;
                    eprintln!("Cancelling, waiting for the simulators to stop");
                    // An error means that it has just finished.
                    let _ = runs.cancel_rtl_regression(&reg_id).await;
                }
                continue;
            }
        };
        let AppEvent::RegressionUpdated { run } = event else {
            continue;
        };
        if json {
            println!("{}", serde_json::to_string(&run)?);
        } else {
            for test in &run.results {
                let has_ended = !["pending", "running"].contains(&test.status.as_str());
                if has_ended && !printed.contains(&test.index) {
                    printed.push(test.index);
                    println!("{}", describe_test(test));
                }
            }
        }
        if run.completed {
            if !json {
                print!("{}", describe_regression(&run));
            }
            return Ok(match run.cancelled {
                true => ExitCode::from(INTERRUPTED),
                false => exit_code(run.failed_tests == 0),
            });
        }
    }
}

fn describe_test(test: &RegressionTestOutcome) -> String {
    let mut text = format!("{:<9} {}", test.status, test.testbench_file);
    if let Some(top) = &test.top_module {
        text += &format!(" ({top})");
    }
    if let Some(ms) = test.duration_ms {
        text += &format!(", {} in {:.1} s", test.simulator_used, ms as f64 / 1e3);
    }
    if let Some(error) = &test.error {
        text += &format!("\n          {error}");
    }
    text
}

fn describe_regression(run: &RegressionRecord) -> String {
    let mut text = format!(
        "{} of {} tests passed, {} failed\n",
        run.passed_tests, run.total_tests, run.failed_tests
    );
    if let Some(coverage) = &run.coverage {
        text += &describe_coverage(coverage);
    }
    text
}

fn describe_coverage(coverage: &CoverageSummary) -> String {
    let mut text = format!("{:>14}  {:>14}\n", "Lines", "Toggles");
    let mut row = |name: &str, counts: [(u32, u32, f64); 2]| {
        let cells = counts.map(|(hit, total, pct)| format!("{hit}/{total} {pct:.0}%"));
        text += &format!("{:>14}  {:>14}  {name}\n", cells[0], cells[1]);
    };
    for file in &coverage.files {
        let lines = (file.lines_hit, file.lines_total, file.line_pct);
        let toggles = (file.toggles_hit, file.toggles_total, file.toggle_pct);
        row(&file.file_path, [lines, toggles]);
    }
    let lines = (
        coverage.total_lines_hit,
        coverage.total_lines,
        coverage.line_coverage_pct,
    );
    let toggles = (
        coverage.total_toggles_hit,
        coverage.total_toggles,
        coverage.toggle_coverage_pct,
    );
    row("all files", [lines, toggles]);
    if let Some(warning) = &coverage.warning {
        text += &format!("Note: {warning}\n");
    }
    text
}

pub(crate) async fn tapeout(
    runs: &RunManager,
    request: TapeoutExportRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    // Dropping the work stops it.
    let package = tokio::select! {
        package = runs.export_tapeout_package(request) => package?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(INTERRUPTED));
        }
    };
    match json {
        true => println!("{}", serde_json::to_string_pretty(&package)?),
        false => print!("{}", describe_package(&package)),
    }
    Ok(exit_code(package.ready_for_tapeout))
}

fn describe_package(package: &TapeoutExportResponse) -> String {
    let mut text = String::new();
    for item in &package.checklist {
        text += &format!("{:<8} {}: {}\n", item.status, item.name, item.detail);
    }
    for warning in &package.warnings {
        text += &format!("Note: {warning}\n");
    }
    text += match package.ready_for_tapeout {
        true => "Ready for tapeout\n",
        false => "Not ready for tapeout\n",
    };
    text += &format!(
        "Package: {} ({} files, {:.1} MB)\nSHA-256: {}\n",
        package.zip_path,
        package.files.len(),
        package.size_bytes as f64 / 1e6,
        package.archive_sha256
    );
    text
}
