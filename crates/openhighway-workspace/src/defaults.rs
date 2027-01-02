//! Settings of a project that say nothing, because the flow does the same without them.

use openhighway_core::ProjectManifest;
use serde_json::{Value, json};

use crate::maps::parse_map;
use crate::straps::BUILD_AS_MACRO;

/// Settings that are maps, or the text of one.
pub(crate) const MAPS: [&str; 2] = ["extra_mk_vars", "extra_json"];

/// What a backend takes for a setting that a project does not have: the default in its schema. None if there is
/// none, or if it depends on something else, such as the PDK.
///
/// The backends depend on this crate, so it cannot ask them. Their tests make sure that both say the same.
pub fn default_setting(backend_id: &str, key: &str) -> Option<Value> {
    Some(match (backend_id, key) {
        ("orfs", "hdl_frontend") => json!("auto"),
        ("orfs", "synth_hierarchical") => json!(false),
        ("orfs", "clock_port") => json!("clk"),
        ("orfs", "clock_period_ns") => json!(10.0),
        ("orfs", "core_utilization") => json!(40),
        ("orfs", "place_density") => json!(0.60),
        ("orfs", "abc_area") => json!("delay"),
        ("librelane", "CLOCK_PORT") => json!("clk"),
        ("librelane", "CLOCK_PERIOD") => json!(10.0),
        ("librelane", "USE_SLANG") => json!("auto"),
        ("librelane", "SYNTH_STRATEGY") => json!(""),
        ("librelane", "SYNTH_NO_FLAT") => json!(false),
        ("librelane", "GRT_REPAIR_ANTENNAS") => json!("default"),
        ("librelane", "RUN_MAGIC_DRC" | "RUN_KLAYOUT_DRC" | "RUN_LVS") => json!("default"),
        ("orfs" | "librelane", BUILD_AS_MACRO) => json!(false),
        ("spice", "corners") => json!("tt_25c,ss_125c,ff_m40c"),
        ("spice", "load_cap_pf") => json!(1.0),
        ("spice", "output_node") => json!("out"),
        ("spice", "load_pdk_models") => json!(true),
        ("spice", "max_parallel") => json!(4),
        _ => return None,
    })
}

/// Those settings of the active backend that make a difference. A project that says what the default is means the
/// same as one that leaves it out, and so does one with a blank field.
pub(crate) fn effective_settings(
    project: &ProjectManifest,
) -> impl Iterator<Item = (&String, &Value)> {
    project.config.iter().filter(|(key, value)| {
        let is_empty_map = || MAPS.contains(&key.as_str()) && is_empty_map(value);
        let default = || default_setting(&project.backend_id, key);
        !(is_blank(value) || is_empty_map() || default().is_some_and(|d| is_same(&d, value)))
    })
}

/// Backends treat such a value like a missing one.
pub(crate) fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn is_empty_map(value: &Value) -> bool {
    parse_map(value).is_some_and(|map| map.is_empty())
}

/// Whether both say the same. A number that is written as text is something else in every other fingerprint, too.
fn is_same(default: &Value, value: &Value) -> bool {
    match (default, value) {
        // The UI writes `10` for the `10.0` of a schema.
        (Value::Number(default), Value::Number(value)) => default.as_f64() == value.as_f64(),
        (Value::String(default), Value::String(value)) => default.trim() == value.trim(),
        _ => default == value,
    }
}
