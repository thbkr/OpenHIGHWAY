//! How many cells a layout has. The tools count fill and tap cells as well, which are no part of any
//! netlist from a synthesis, and which soon are the most.

use openhighway_core::{LogSeverity, RunMetrics};
use openhighway_executor::ExecContext;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// `RunMetrics::extra` key holding how many cells there are of each kind: `total`, `logic`, and those
/// that are only `physical` by their class.
pub const INSTANCE_COUNTS_KEY: &str = "instance_counts";

/// Classes of OpenROAD without a function in the circuit.
const PHYSICAL: &[&str] = &[
    "fill_cell",
    "tap_cell",
    "antenna_cell",
    "endcap_cell",
    "cover_cell",
    "pad_spacer_cell",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceCounts {
    pub total: u64,
    /// Including macros, and the buffers that place and route adds.
    pub logic: u64,
    /// Only those that there are.
    pub physical: BTreeMap<String, u64>,
}

impl InstanceCounts {
    /// Reads the metrics of OpenROAD, whose names begin with `prefix`. Before there is a layout, and in
    /// earlier versions, there are no classes, and everything counts as logic.
    pub fn read(metrics: &Value, prefix: &str) -> Option<Self> {
        let count = |name: &str| {
            let count = metrics.get(name)?.as_f64()?;
            Some(count.max(0.0) as u64)
        };
        let all = format!("{prefix}design__instance__count");
        let total = count(&all)?;
        // ORFS has no colon in its names.
        let of_class = |class: &&str| {
            let names = [":", "__"].map(|separator| format!("{all}__class{separator}{class}"));
            let count = names.iter().find_map(|name| count(name))?;
            (count > 0).then(|| (class.to_string(), count))
        };
        let physical: BTreeMap<String, u64> = PHYSICAL.iter().filter_map(of_class).collect();
        Some(Self {
            total,
            logic: total.checked_sub(physical.values().sum())?,
            physical,
        })
    }

    pub fn to_json(&self) -> Value {
        json!({ "total": self.total, "logic": self.logic, "physical": self.physical })
    }
}

/// Tells what the instance count of a layout leaves out, if there is anything.
pub async fn log_instance_counts(ctx: &ExecContext, metrics: &RunMetrics) {
    if let Some(text) = describe(metrics) {
        ctx.log(LogSeverity::Info, text).await;
    }
}

fn describe(metrics: &RunMetrics) -> Option<String> {
    let counts = metrics.extra.get(INSTANCE_COUNTS_KEY)?;
    let kinds = counts["physical"].as_object().filter(|p| !p.is_empty())?;
    let kinds = kinds.iter().map(|(class, count)| {
        let class = class.trim_end_matches("_cell").replace('_', " ");
        format!("{count} {class}")
    });
    Some(format!(
        "The layout has {} cells. The instance count is that of the {} cells of the logic, including buffers that were added after the synthesis, and does not include physical cells ({}).",
        counts["total"],
        counts["logic"],
        kinds.collect::<Vec<_>>().join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_cells_are_no_instances_of_the_logic() {
        // Those of ORFS and LibreLane.
        for (prefix, separator) in [("finish__", "__"), ("", ":")] {
            let name =
                |class: &str| format!("{prefix}design__instance__count__class{separator}{class}");
            let mut metrics = json!({ name("fill_cell"): 158, name("tap_cell"): 16.0,
                name("antenna_cell"): 0, name("sequential_cell"): 22, name("clock_buffer"): 60 });
            metrics[format!("{prefix}design__instance__count")] = json!(256);
            let counts = InstanceCounts::read(&metrics, prefix).unwrap();
            assert_eq!((counts.total, counts.logic), (256, 82));
            let physical = json!({ "fill_cell": 158, "tap_cell": 16 });
            assert_eq!(counts.to_json()["physical"], physical);

            let extra = BTreeMap::from([(INSTANCE_COUNTS_KEY.to_string(), counts.to_json())]);
            let text = describe(&RunMetrics {
                extra,
                ..RunMetrics::default()
            })
            .unwrap();
            assert!(text.contains("has 256 cells"), "{text}");
            assert!(text.contains("of the 82 cells of the logic"), "{text}");
            assert!(text.contains("(158 fill, 16 tap)"), "{text}");
        }
    }

    #[test]
    fn without_classes_all_cells_count() {
        let metrics = json!({ "synth__design__instance__count": 60 });
        let counts = InstanceCounts::read(&metrics, "synth__").unwrap();
        assert_eq!((counts.total, counts.logic), (60, 60));
        let extra = BTreeMap::from([(INSTANCE_COUNTS_KEY.to_string(), counts.to_json())]);
        assert_eq!(
            describe(&RunMetrics {
                extra,
                ..RunMetrics::default()
            }),
            None
        );
        assert_eq!(InstanceCounts::read(&metrics, "cts__"), None);
    }
}
