//! Units of the reports of ORFS.

use openhighway_rtl::platform_time_unit_ns;
use serde_json::Value;

/// Recorded in `metadata.json` by recent ORFS versions, otherwise implied by the platform.
pub fn time_unit_ns(metadata: &Value) -> f64 {
    let units = [("ps", 1e-3), ("ns", 1.0), ("us", 1e3)];
    recorded(metadata, "run__flow__platform__time_units", &units)
        .unwrap_or_else(|| platform_time_unit_ns(platform(metadata)))
}

/// The same for capacitances, in pF.
pub(crate) fn capacitance_unit_pf(metadata: &Value, platform: &str) -> f64 {
    let units = [("fF", 1e-3), ("pF", 1.0), ("nF", 1e3)];
    recorded(metadata, "run__flow__platform__capacitance_units", &units).unwrap_or(match platform {
        "asap7" | "nangate45" => 1e-3,
        _ => 1.0,
    })
}

fn platform(metadata: &Value) -> &str {
    let platform = metadata.get("run__flow__platform").and_then(Value::as_str);
    platform.unwrap_or_default()
}

/// `1ns`, or only `ns`
fn recorded(metadata: &Value, key: &str, units: &[(&str, f64)]) -> Option<f64> {
    let text = metadata.get(key)?.as_str()?;
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &text[digits.len()..];
    let (_, scale) = units.iter().find(|(name, _)| *name == unit)?;
    match digits.trim() {
        "" => Some(*scale),
        factor => Some(scale * factor.parse::<f64>().ok()?),
    }
}
