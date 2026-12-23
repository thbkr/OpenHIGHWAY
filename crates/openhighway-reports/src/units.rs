//! Time unit of the reports of ORFS.

use serde_json::Value;

/// ASAP7 libraries use picoseconds, those of the other platforms nanoseconds.
pub fn platform_time_unit_ns(platform: &str) -> f64 {
    if platform == "asap7" { 1e-3 } else { 1.0 }
}

/// Recorded in `metadata.json` by recent ORFS versions, otherwise implied by the platform.
pub fn time_unit_ns(metadata: &Value) -> f64 {
    let text = |key: &str| metadata.get(key).and_then(Value::as_str);
    if let Some(unit) = text("run__flow__platform__time_units") {
        let digits = unit.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let scale = match &unit[digits.len()..] {
            "ps" => Some(1e-3),
            "ns" => Some(1.0),
            "us" => Some(1e3),
            _ => None,
        };
        let factor = if digits.is_empty() {
            Some(1.0)
        } else {
            digits.trim().parse::<f64>().ok()
        };
        if let (Some(scale), Some(factor)) = (scale, factor) {
            return scale * factor;
        }
    }
    platform_time_unit_ns(text("run__flow__platform").unwrap_or_default())
}
