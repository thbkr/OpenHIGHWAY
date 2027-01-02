//! Seeds of random numbers among the settings of a project. Runs that only differ in them show how much the
//! results of the tools vary without any change of the design.

use openhighway_core::{ConfigValues, ProjectManifest, Result, RunRecord};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

use crate::defaults::{MAPS, is_blank};
use crate::fingerprint::sources_fingerprint;
use crate::maps::parse_map;

/// Entry of `RunRecord.metrics.extra` for runs whose settings have seeds: the fingerprint of their inputs
/// without these.
pub const SEEDLESS_FINGERPRINT_KEY: &str = "seedless_fingerprint";

/// `GPL_RANDOM_SEED`, `GRT_SEED`, `seed`
fn is_seed(key: &str) -> bool {
    key.to_ascii_lowercase().contains("seed")
}

/// The seeds among some settings by their name, such as `extra_mk_vars.GRT_SEED`. Blank ones are left out.
pub fn seeds(config: &ConfigValues) -> BTreeMap<String, Value> {
    let mut seeds = BTreeMap::new();
    for (key, value) in config {
        if is_seed(key) {
            seeds.insert(key.clone(), value.clone());
        } else if let Some(map) = map_in(key, value) {
            let inner = map.into_iter().filter(|(name, _)| is_seed(name));
            seeds.extend(inner.map(|(name, value)| (format!("{key}.{name}"), value)));
        }
    }
    seeds.retain(|_, value| !is_blank(value));
    seeds
}

/// Everything else. Maps stay what they are, either an object or the text of one.
pub fn without_seeds(config: &ConfigValues) -> ConfigValues {
    let others = config.iter().filter(|(key, _)| !is_seed(key));
    let others = others.map(|(key, value)| {
        let mut value = value.clone();
        if let Some(mut map) = map_in(key, &value)
            && map.keys().any(|name| is_seed(name))
        {
            map.retain(|name, _| !is_seed(name));
            let is_text = value.is_string();
            value = Value::Object(map);
            if is_text {
                value = Value::String(value.to_string());
            }
        }
        (key.clone(), value)
    });
    others.collect()
}

fn map_in(key: &str, value: &Value) -> Option<serde_json::Map<String, Value>> {
    MAPS.contains(&key).then(|| parse_map(value)).flatten()
}

/// Like [`sources_fingerprint`], as if the project had no seeds. It is that of the same project with other seeds,
/// or with none. None if there are no seeds, because then both are the same.
pub fn seedless_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<String>> {
    let config = without_seeds(&project.config);
    if config == project.config {
        return Ok(None);
    }
    let project = ProjectManifest {
        config,
        ..project.clone()
    };
    sources_fingerprint(workspace_root, &project).map(Some)
}

/// What [`seedless_fingerprint`] was when a run started, or else the whole fingerprint. None for runs of versions
/// before 1.2.0 that had seeds, and for those without any fingerprint.
pub fn seedless_fingerprint_of(run: &RunRecord) -> Option<&str> {
    if let Some(recorded) = run.metrics.extra.get(SEEDLESS_FINGERPRINT_KEY) {
        return recorded.as_str();
    }
    let has_seeds = run
        .config_snapshot
        .as_ref()
        .is_some_and(|c| !seeds(c).is_empty());
    run.sources_fingerprint.as_deref().filter(|_| !has_seeds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(value: Value) -> ConfigValues {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn finds_seeds_among_the_settings_of_a_flow() {
        let all = config(json!({
            "clock_period_ns": 5.0,
            "PL_RANDOM_SEED": 3,
            "extra_mk_vars": { "GRT_SEED": "7", "GPL_RANDOM_SEED": "", "ABC_AREA": "1" },
            "extra_json": "{\"synth_seed\": 1, \"FP_SIZING\": \"relative\"}",
            "notes": { "seed": "not a setting of the flow" },
        }));
        let found = serde_json::to_value(seeds(&all)).unwrap();
        assert_eq!(
            found,
            json!({ "PL_RANDOM_SEED": 3, "extra_mk_vars.GRT_SEED": "7", "extra_json.synth_seed": 1 })
        );
        let others = config(json!({
            "clock_period_ns": 5.0,
            "extra_mk_vars": { "ABC_AREA": "1" },
            "extra_json": "{\"FP_SIZING\":\"relative\"}",
            "notes": { "seed": "not a setting of the flow" },
        }));
        assert_eq!(without_seeds(&all), others);
        // What has no seeds stays as it was written.
        let text = config(json!({ "extra_json": "{ \"A\": 1 }", "extra_mk_vars": "broken" }));
        assert_eq!(without_seeds(&text), text);
        assert!(seeds(&text).is_empty());
    }
}
