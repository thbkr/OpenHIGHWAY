//! `openhighway sim` and `openhighway waves`: RTL simulation and a look at waveforms.

use openhighway_core::{RtlSimRequest, WaveformInfo};
use openhighway_executor::RunManager;
use openhighway_waveform::WaveformStore;
use std::process::ExitCode;

use crate::Error;
use crate::run::stop_requested;

pub(crate) async fn simulate(runs: &RunManager, request: RtlSimRequest) -> Result<ExitCode, Error> {
    // Dropping the simulation stops it.
    let result = tokio::select! {
        result = runs.run_rtl_sim(request) => result?,
        _ = stop_requested() => {
            runs.shutdown().await;
            return Ok(ExitCode::from(crate::run::INTERRUPTED));
        }
    };
    print!("{}", result.stdout);
    eprint!("{}", result.stderr);
    if let Some(error) = &result.error {
        eprintln!("error: {error}");
    }
    for warning in &result.warnings {
        eprintln!("warning: {warning}");
    }
    let seconds = result.duration_ms as f64 / 1e3;
    let cached = if result.cache_hit { " (cached)" } else { "" };
    println!("{}{cached} took {seconds:.1} s", result.simulator_used);
    if let Some(path) = &result.waveform_path {
        println!("Waveform: {path}");
    }
    Ok(match result.succeeded {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

pub(crate) fn describe(waveforms: &WaveformStore, id: &str, json: bool) -> Result<ExitCode, Error> {
    let info = waveforms.describe(id)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
    } else {
        print!("{}", summary(&info));
    }
    Ok(ExitCode::SUCCESS)
}

fn summary(info: &WaveformInfo) -> String {
    let [start, end] = info.x_bounds;
    let mut text = format!(
        "{} from {start} to {end} {}\n",
        info.x_axis_label, info.x_unit
    );
    for signal in &info.signals {
        text += &format!("  {}", signal.id);
        if signal.bit_width > 1 {
            text += &format!(" [{} bit]", signal.bit_width);
        }
        if let Some(unit) = &signal.unit {
            text += &format!(" ({unit})");
        }
        text.push('\n');
    }
    text
}
