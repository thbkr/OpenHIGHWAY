//! What is different in the settings of two runs.

use openhighway_core::{ConfigDiffEntry, ConfigValues, RunRecord};
use openhighway_workspace::{default_setting, parse_map, seeds, without_seeds};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use super::which;

/// Names, such as `extra_mk_vars.GRT_SEED`, and values.
type Settings = BTreeMap<String, String>;

/// Whether more is better for a quantity that has a limit.
pub(super) type Limits = BTreeMap<String, bool>;

/// All differences, and what could not be compared.
pub(super) fn diff(base: &RunRecord, compare: &RunRecord) -> (Vec<ConfigDiffEntry>, Vec<String>) {
    let (mut entries, mut warnings) = (Vec::new(), Vec::new());
    let mut not_recorded = |what: &str, is_recorded: fn(&RunRecord) -> bool| {
        if let Some(runs) = which(!is_recorded(base), !is_recorded(compare)) {
            warnings.push(format!(
                "The {what} is not compared, because it was not recorded for {runs}"
            ));
        }
    };
    not_recorded("configuration", |run| run.config_snapshot.is_some());
    not_recorded("floorplan", |run| run.floorplan_snapshot.is_some());

    if let (Some(a), Some(b)) = (&base.config_snapshot, &compare.config_snapshot) {
        let (a, b) = (of_config(a), of_config(b));
        // A setting that is left out means its default.
        let default = |run: &RunRecord, key: &str| {
            default_setting(&run.backend_id, key)
                .as_ref()
                .and_then(text)
        };
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            let a = a.get(key).cloned().or_else(|| default(base, key));
            let b = b.get(key).cloned().or_else(|| default(compare, key));
            entries.extend(entry("config", key, a, b));
        }
    }
    if let (Some(a), Some(b)) = (of_floorplan(base), of_floorplan(compare)) {
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            entries.extend(entry(
                "floorplan",
                key,
                a.get(key).cloned(),
                b.get(key).cloned(),
            ));
        }
    }
    let attributes: [(&str, fn(&RunRecord) -> Option<String>); 4] = [
        ("pdk", |run| Some(run.pdk.clone())),
        ("backend_id", |run| Some(run.backend_id.clone())),
        ("target_node_id", |run| run.target_node_id.clone()),
        ("sim_view", |run| text(&json!(run.sim_view))),
    ];
    for (key, value) in attributes {
        entries.extend(entry("project", key, value(base), value(compare)));
    }
    (entries, warnings)
}

fn entry(
    section: &str,
    key: &str,
    base_value: Option<String>,
    compare_value: Option<String>,
) -> Option<ConfigDiffEntry> {
    (base_value != compare_value).then(|| ConfigDiffEntry {
        section: section.into(),
        key: key.into(),
        base_value,
        compare_value,
    })
}

/// Whether two runs have different seeds, and everything else that is recorded of them is the same.
pub(super) fn only_seeds_differ(base: &RunRecord, compare: &RunRecord) -> bool {
    let of = |run: &RunRecord| run.config_snapshot.as_ref().map(seeds);
    of(base) != of(compare) && Setup::of(base) == Setup::of(compare)
}

/// Everything besides the sources and the seeds that the results of a run depend on.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Setup {
    pub(super) backend_id: String,
    pub(super) pdk: String,
    pub(super) target_node_id: Option<String>,
    /// Where the run has started, if that is not the beginning.
    resumed: Option<Value>,
    settings: Option<Settings>,
    floorplan: Option<Settings>,
}

impl Setup {
    pub(super) fn of(run: &RunRecord) -> Self {
        let settings = run.config_snapshot.as_ref().map(|config| {
            let mut settings = of_config(&without_seeds(config));
            settings.retain(|key, value| {
                let default = default_setting(&run.backend_id, key);
                default.as_ref().and_then(text).as_ref() != Some(value)
            });
            settings
        });
        Self {
            backend_id: run.backend_id.clone(),
            pdk: run.pdk.clone(),
            target_node_id: run.target_node_id.clone(),
            resumed: run.metrics.extra.get("flow_resume").cloned(),
            settings,
            floorplan: of_floorplan(run),
        }
    }
}

fn of_config(config: &ConfigValues) -> Settings {
    let mut settings = Settings::new();
    for (key, value) in config {
        // Maps may be written as text.
        let is_map = value
            .as_str()
            .is_some_and(|text| text.trim_start().starts_with('{'));
        match parse_map(value).filter(|_| is_map) {
            Some(map) => flatten(key, &Value::Object(map), &mut settings),
            None => flatten(key, value, &mut settings),
        }
    }
    settings
}

fn of_floorplan(run: &RunRecord) -> Option<Settings> {
    let mut settings = Settings::new();
    let floorplan = serde_json::to_value(run.floorplan_snapshot.as_ref()?).ok()?;
    for (key, value) in floorplan.as_object()? {
        flatten(key, value, &mut settings);
    }
    Some(settings)
}

/// Macros, pads and edges are found by their name, whatever their order is.
fn flatten(path: &str, value: &Value, settings: &mut Settings) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                flatten(&format!("{path}.{key}"), value, settings);
            }
        }
        Value::Array(items) if items.iter().any(Value::is_object) => {
            let mut seen: BTreeMap<String, usize> = BTreeMap::new();
            for (index, item) in items.iter().enumerate() {
                let keys = ["instance_name", "edge"];
                let named = keys
                    .iter()
                    .find_map(|key| Some((key, item.get(key)?.as_str()?)));
                let mut item = item.clone();
                let mut name = (index + 1).to_string();
                if let (Some((key, own)), Some(item)) = (named, item.as_object_mut()) {
                    name = own.into();
                    item.remove(*key);
                }
                let number = seen.entry(name.clone()).or_default();
                *number += 1;
                if *number > 1 {
                    name += &format!("#{number}");
                }
                flatten(&format!("{path}.{name}"), &item, settings);
            }
        }
        value => {
            if let Some(text) = text(value) {
                settings.insert(path.into(), text);
            }
        }
    }
}

/// None for what backends treat like a missing value.
fn text(value: &Value) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::String(text) => text.trim().into(),
        // `10.0` and `10` are the same.
        Value::Number(number) if number.is_f64() => number.as_f64()?.to_string(),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().filter_map(text).collect();
            items.join(", ")
        }
        value => value.to_string(),
    };
    Some(text).filter(|text| !text.is_empty())
}

/// From the specifications of an analog run, such as `slew_rate >= 5, settling_time <= 2e-6`.
pub(super) fn limits(run: &RunRecord) -> Limits {
    let specs = run
        .config_snapshot
        .as_ref()
        .and_then(|config| config.get("specs"));
    let specs = specs.and_then(text).unwrap_or_default();
    let limits = specs.split([',', '\n', ';']).filter_map(|spec| {
        let (name, is_minimum) = match (spec.split_once(">="), spec.split_once("<=")) {
            (Some((name, _)), None) => (name, true),
            (None, Some((name, _))) => (name, false),
            _ => return None,
        };
        Some((name.trim().to_ascii_lowercase(), is_minimum))
    });
    limits.collect()
}
