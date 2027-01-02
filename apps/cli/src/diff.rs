//! `openhighway diff`: what is different between two runs.

use clap::Args;
use openhighway_core::{
    AnalogCornerDelta, ConfigDiffEntry, DeltaVerdict, MetricDelta, PathSlackDelta, RunDiffRequest,
    RunDiffResponse, SeedNoiseEstimate,
};
use openhighway_reports::diff_runs;
use openhighway_workspace::read_project;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::review::{notes, print};
use crate::{Error, WorkspaceArgs};

#[derive(Args)]
pub(crate) struct DiffArgs {
    /// Project file (.ohw, or .json of earlier versions)
    project: PathBuf,
    /// Id of the run to compare with. An unknown id, such as `?`, lists the last runs
    #[arg(value_name = "BASE_RUN_ID")]
    base: String,
    /// Id of the run to judge
    #[arg(value_name = "COMPARE_RUN_ID")]
    compare: String,
    #[command(flatten)]
    workspace: WorkspaceArgs,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: DiffArgs) -> Result<ExitCode, Error> {
    let project = read_project(&args.project)?;
    let request = RunDiffRequest {
        project_id: project.id,
        base_run_id: args.base,
        compare_run_id: args.compare,
    };
    let response = diff_runs(&args.workspace.root()?, &request)?;
    print(&response, args.json, describe)?;
    Ok(ExitCode::SUCCESS)
}

fn describe(diff: &RunDiffResponse) -> String {
    let mut text = format!(
        "Base:    {} ({}), {} with {}\nCompare: {} ({}), {} with {}\n",
        diff.base_label,
        diff.base_run_id,
        diff.base_backend_id,
        diff.base_pdk,
        diff.compare_label,
        diff.compare_run_id,
        diff.compare_backend_id,
        diff.compare_pdk
    );
    if !diff.digital_metrics.is_empty() {
        text += &table("Metrics", &diff.digital_metrics);
    }
    for corner in &diff.analog_corners {
        text += &table(&describe_corner(corner), &corner.metrics);
    }
    if !diff.corner_timing.is_empty() {
        text += "\nCorners (setup WNS, hold WNS in ns)\n";
        for corner in &diff.corner_timing {
            text += &format!(
                "  {:<24} {:>10} -> {:<10} {:>10} -> {:<10} {}\n",
                corner.corner_name,
                number(corner.base_setup_wns_ns),
                number(corner.compare_setup_wns_ns),
                number(corner.base_hold_wns_ns),
                number(corner.compare_hold_wns_ns),
                verdict(corner.verdict)
            );
        }
    }
    if !diff.path_deltas.is_empty() {
        text += "\nCritical paths (slack in ns)\n";
        text += &diff
            .path_deltas
            .iter()
            .map(describe_path)
            .collect::<String>();
    }
    if !diff.config_diffs.is_empty() {
        text += "\nSettings\n";
        text += &diff
            .config_diffs
            .iter()
            .map(describe_setting)
            .collect::<String>();
    }
    text += "\n";
    text += &diff
        .seed_noise
        .as_ref()
        .map(describe_noise)
        .unwrap_or_default();
    text + &notes(&diff.warnings)
}

fn table(title: &str, metrics: &[MetricDelta]) -> String {
    let mut text = format!("\n{title}\n");
    for metric in metrics {
        let percent = metric.delta_pct.map(|percent| format!("({percent:+.1}%)"));
        let band = metric
            .noise_band
            .map(|band| format!(", noise ±{}", number(Some(band))));
        let name = match metric.unit.is_empty() {
            true => metric.label.clone(),
            false => format!("{} [{}]", metric.label, metric.unit),
        };
        let delta = metric.delta.map(|delta| match delta > 0.0 {
            true => format!("+{}", number(Some(delta))),
            false => number(Some(delta)),
        });
        text += &format!(
            "  {name:<28} {:>12} -> {:<12} {:>12} {:<10} {}{}\n",
            number(metric.base_value),
            number(metric.compare_value),
            delta.unwrap_or_default(),
            percent.unwrap_or_default(),
            verdict(metric.verdict),
            band.unwrap_or_default()
        );
    }
    text
}

fn describe_corner(corner: &AnalogCornerDelta) -> String {
    let passed = |passed: Option<bool>| match passed {
        Some(true) => "passed",
        Some(false) => "failed",
        None => "not simulated",
    };
    format!(
        "Corner {}: {} -> {}",
        corner.corner_name,
        passed(corner.base_passed),
        passed(corner.compare_passed)
    )
}

fn describe_path(path: &PathSlackDelta) -> String {
    format!(
        "  {:<16} {:<5} {:>9} -> {:<9} {} -> {}\n",
        path.status.replace('_', " "),
        path.path_type,
        number(path.base_slack_ns),
        number(path.compare_slack_ns),
        path.startpoint,
        path.endpoint
    )
}

fn describe_setting(entry: &ConfigDiffEntry) -> String {
    let value = |value: &Option<String>| value.clone().unwrap_or("(none)".into());
    format!(
        "  {}: {} -> {}\n",
        entry.key,
        value(&entry.base_value),
        value(&entry.compare_value)
    )
}

fn describe_noise(noise: &SeedNoiseEstimate) -> String {
    let band = match noise.confidence_pct {
        Some(percent) => format!("The noise is the {percent}% interval"),
        None => "The noise is".into(),
    };
    format!(
        "{band} from {} runs that only differ in their seeds: {}\n",
        noise.sample_count,
        noise.run_ids.join(", ")
    )
}

fn verdict(verdict: DeltaVerdict) -> &'static str {
    match verdict {
        DeltaVerdict::Improved => "improved",
        DeltaVerdict::Regressed => "regressed",
        DeltaVerdict::Unchanged => "unchanged",
        DeltaVerdict::WithinNoise => "within noise",
        DeltaVerdict::Changed => "changed",
    }
}

/// At most six digits, or a dash for a number that is not known.
fn number(value: Option<f64>) -> String {
    let Some(value) = value else {
        return "-".into();
    };
    match value.abs() {
        0.0 => "0".into(),
        1e-4..1e9 => ((value * 1e4).round() / 1e4).to_string(),
        _ => format!("{value:.4e}"),
    }
}
