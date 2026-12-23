//! `openhighway sweep`: runs a flow for every combination of config values.

use openhighway_core::{
    AppEvent, CoreError, SweepAxis, SweepPoint, SweepPointStatus, SweepRecord, SweepRequest,
};
use openhighway_executor::RunManager;
use serde_json::Value;
use std::process::ExitCode;

use crate::Error;
use crate::run::{INTERRUPTED, metric_lines, stop_requested};

/// Parses `key=1,2,3`. Values are JSON if possible, and text otherwise.
pub(crate) fn parse_axis(text: &str) -> Result<SweepAxis, String> {
    let (key, values) = text
        .split_once('=')
        .filter(|(key, _)| !key.trim().is_empty())
        .ok_or("expected KEY=VALUE,VALUE,...")?;
    let values = values.split(',').map(str::trim).filter(|v| !v.is_empty());
    let value = |text: &str| serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
    Ok(SweepAxis {
        key: key.trim().into(),
        label: String::new(),
        values: values.map(value).collect(),
    })
}

pub(crate) async fn run(
    runs: &RunManager,
    request: SweepRequest,
    json: bool,
) -> Result<ExitCode, Error> {
    let mut events = runs.subscribe();
    let sweep_id = runs.run_sweep(request)?;
    let mut interrupted = false;
    let mut shown: Vec<SweepPointStatus> = Vec::new();
    loop {
        let event = tokio::select! {
            event = events.next() => event.ok_or("the event stream ended early")?,
            _ = stop_requested() => {
                if !interrupted {
                    interrupted = true;
                    eprintln!("Cancelling, waiting for the tools to stop");
                    // It may have just finished.
                    match runs.cancel_sweep(&sweep_id) {
                        Ok(()) | Err(CoreError::NotFound(_)) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                continue;
            }
        };
        if json {
            println!("{}", serde_json::to_string(&event)?);
        }
        let sweep = match event {
            AppEvent::SweepUpdated { sweep } => sweep,
            AppEvent::Error { message } => {
                eprintln!("error: {message}");
                continue;
            }
            _ => continue,
        };
        if !json {
            for point in &sweep.points {
                let status = point.status;
                if shown
                    .get(point.index)
                    .copied()
                    .unwrap_or(SweepPointStatus::Pending)
                    != status
                {
                    println!("{}", point_line(&sweep, point));
                }
            }
            shown = sweep.points.iter().map(|p| p.status).collect();
        }
        if sweep.completed {
            if !json {
                print_frontier(&sweep);
            }
            let mut points = sweep.points.iter();
            return Ok(
                match points.all(|p| p.status == SweepPointStatus::Succeeded) {
                    true => ExitCode::SUCCESS,
                    false if interrupted => ExitCode::from(INTERRUPTED),
                    false => ExitCode::FAILURE,
                },
            );
        }
    }
}

fn point_line(sweep: &SweepRecord, point: &SweepPoint) -> String {
    let status = match point.status {
        SweepPointStatus::Pending => "pending",
        SweepPointStatus::Running => "running",
        SweepPointStatus::Succeeded => "succeeded",
        SweepPointStatus::Failed => "failed",
        SweepPointStatus::Cancelled => "cancelled",
    };
    let count = sweep.points.len();
    let mut line = format!("[{}/{count}] {}: {status}", point.index + 1, point.label);
    if let Some(error) = &point.error {
        line += &format!(" ({error})");
    }
    line
}

fn print_frontier(sweep: &SweepRecord) {
    println!("\nBest points:");
    for point in sweep.points.iter().filter(|p| p.is_pareto) {
        println!("  {}", point.label);
        for line in point.metrics.iter().flat_map(metric_lines) {
            println!("    {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn axes_have_a_key_and_values() {
        let axis = parse_axis("clock_period_ns = 5, 7.5,fast").unwrap();
        assert_eq!(axis.key, "clock_period_ns");
        assert_eq!(axis.values, [json!(5), json!(7.5), json!("fast")]);
        assert!(parse_axis("clock_period_ns").is_err());
        assert!(parse_axis("=1").is_err());
    }
}
