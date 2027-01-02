//! Checks the names of the lowest and the highest layer for wires. OpenROAD finds out only after synthesis that a PDK
//! has no such layer.

use openhighway_core::{ProjectManifest, QuickFix, QuickFixAction};
use openhighway_workspace::{map_setting, routing_layers};
use serde_json::json;

use crate::preflight::text;

/// Settings of ORFS that replace the layers of the platform.
const OTHER_LAYERS: [&str; 2] = ["TECH_LEF", "METAL_OPTION"];

/// A problem with the layers.
pub(crate) struct LayerProblem {
    pub(crate) code: &'static str,
    pub(crate) title: &'static str,
    pub(crate) detail: String,
    pub(crate) fix: QuickFix,
}

fn set(key: &str, layer: Option<&str>) -> QuickFix {
    let (label, description) = match layer {
        Some(layer) => (
            format!("Use '{layer}'"),
            format!("Sets {key} to '{layer}'."),
        ),
        None => (
            "Use the default of the PDK".into(),
            format!("Clears {key}, so that the PDK decides."),
        ),
    };
    QuickFix {
        id: format!("fix-{}", key.to_ascii_lowercase().replace('_', "-")),
        label,
        description,
        action: QuickFixAction::SetConfig {
            key: key.into(),
            value: json!(layer.unwrap_or_default()),
            rerun_from_node: None,
        },
    }
}

/// The layer that is most likely meant: `Metal4` or `m4` instead of `met4`.
fn similar(name: &str, layers: &[&'static str]) -> Option<&'static str> {
    let digits = |name: &str| {
        let number = name.trim_start_matches(|c: char| !c.is_ascii_digit());
        number.parse::<u32>().ok()
    };
    // The rules of ihp-sg13g2 also call them `TM1` and `TM2`.
    let is_top = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("top") || name.starts_with("tm")
    };
    let number = digits(name);
    let mut all = layers.iter().copied();
    all.clone()
        .find(|layer| layer.eq_ignore_ascii_case(name))
        .or_else(|| {
            number?;
            // Neither a local interconnect nor another kind of layer has the same numbers.
            all.find(|layer| {
                !layer.starts_with("li") && digits(layer) == number && is_top(layer) == is_top(name)
            })
        })
}

/// Compares the layers in the settings `keys`, the lowest one and the highest one, with those of the PDK. `extra` is
/// the setting with further ones.
pub(crate) fn layer_problems(
    project: &ProjectManifest,
    keys: [&str; 2],
    extra: &str,
) -> Vec<LayerProblem> {
    let pdk = project.pdk.trim();
    let Some(layers) = routing_layers(pdk) else {
        return vec![];
    };
    let extra = map_setting(project, extra).unwrap_or_default();
    if OTHER_LAYERS.iter().any(|name| extra.contains_key(*name)) {
        return vec![];
    }
    let mut problems = Vec::new();
    let positions = keys.map(|key| {
        let name = text(project, key);
        if name.is_empty() {
            return None;
        }
        let position = layers.iter().position(|layer| *layer == name);
        if position.is_none() {
            problems.push(LayerProblem {
                code: "unknown_routing_layer",
                title: "Routing layer is not in the PDK",
                detail: format!(
                    "'{key}' is '{name}', but '{pdk}' has no routing layer with this name. It has: {}.",
                    layers.join(", ")
                ),
                fix: set(key, similar(&name, layers)),
            });
        }
        position
    });
    if let [Some(lowest), Some(highest)] = positions
        && lowest > highest
    {
        let [low, high] = keys;
        problems.push(LayerProblem {
            code: "routing_layer_order",
            title: "Lowest routing layer is above the highest one",
            detail: format!(
                "'{low}' is '{}', which is above '{}' of '{high}', so no layer is left for wires.",
                layers[lowest], layers[highest]
            ),
            fix: set(low, None),
        });
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preflight;
    use openhighway_core::{DiagnosticSeverity, PreflightRequest};
    use openhighway_workspace::Workspace;
    use serde_json::Value;

    /// The code, the detail and the suggested value of each problem.
    fn check(backend: &str, pdk: &str, config: Value) -> Vec<(String, String, Value)> {
        let project = json!({
            "id": "p", "name": "p", "domain": "digital", "top_module": "chip",
            "source_files": [], "pdk": pdk, "backend_id": backend,
            "target": { "kind": "local" }, "config": config, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let project = serde_json::from_value(project).unwrap();
        let workspace = Workspace::open(&std::env::temp_dir()).unwrap();
        let response = preflight(&workspace, &PreflightRequest { project }).unwrap();
        let issues = response.issues.into_iter();
        let issues = issues.filter(|issue| issue.code.contains("routing_layer"));
        let found = issues.map(|issue| {
            assert!(matches!(issue.severity, DiagnosticSeverity::Error));
            let fix = issue.quick_fix.unwrap();
            let QuickFixAction::SetConfig { value, .. } = fix.action else {
                panic!("not a setting");
            };
            (issue.code, issue.detail, value)
        });
        found.collect()
    }

    #[test]
    fn layers_that_a_pdk_has_are_fine() {
        for (backend, pdk, low, high) in [
            ("orfs", "sky130hd", "li1", "met5"),
            ("orfs", "sky130hd", "", ""),
            ("orfs", "sky130hs", "met1", "met4"),
            ("orfs", "gf180", "Metal2", "Metal5"),
            ("orfs", "asap7", "M2", "M7"),
            ("orfs", "nangate45", "metal2", "metal10"),
            ("orfs", "ihp-sg13g2", "Metal2", "TopMetal2"),
            // One layer is enough, and nobody knows the layers of this one.
            ("orfs", "sky130hd", "met2", "met2"),
            ("orfs", "gt2n", "M2", "whatever"),
        ] {
            let config = json!({ "min_routing_layer": low, "max_routing_layer": high });
            assert!(check(backend, pdk, config).is_empty(), "{pdk} {low} {high}");
        }
        let config = json!({ "RT_MIN_LAYER": "met1", "RT_MAX_LAYER": "met4" });
        assert!(check("librelane", "sky130A", config).is_empty());
        let other = json!({ "max_routing_layer": "MetalTop", "extra_mk_vars": { "METAL_OPTION": "6LM_1TM" } });
        assert!(check("orfs", "gf180", other).is_empty());
    }

    #[test]
    fn unknown_layers_are_told_with_those_that_exist() {
        for (backend, pdk, key, name, suggestion) in [
            ("orfs", "sky130hd", "max_routing_layer", "met6", ""),
            ("orfs", "sky130hd", "max_routing_layer", "Metal4", "met4"),
            ("orfs", "sky130hd", "min_routing_layer", "MET1", "met1"),
            ("orfs", "gf180", "min_routing_layer", "met2", "Metal2"),
            ("orfs", "asap7", "max_routing_layer", "metal7", "M7"),
            (
                "orfs",
                "ihp-sg13g2",
                "max_routing_layer",
                "topmetal1",
                "TopMetal1",
            ),
            (
                "orfs",
                "ihp-sg13g2",
                "max_routing_layer",
                "tm2",
                "TopMetal2",
            ),
            ("librelane", "ihp-sg13g2", "RT_MAX_LAYER", "met5", "Metal5"),
            ("librelane", "gf180mcuD", "RT_MIN_LAYER", "poly", ""),
        ] {
            let found = check(backend, pdk, json!({ key: name }));
            let [(code, detail, value)] = &found[..] else {
                panic!("{pdk} {name}: {found:?}");
            };
            assert_eq!(code, "unknown_routing_layer");
            let all = routing_layers(pdk).unwrap().join(", ");
            for part in [key, name, pdk, &all] {
                assert!(detail.contains(part), "{detail}");
            }
            assert_eq!(value, suggestion, "{pdk} {name}");
        }
    }

    #[test]
    fn the_lowest_layer_is_below_the_highest() {
        let config = json!({ "min_routing_layer": "met4", "max_routing_layer": "met2" });
        let found = check("orfs", "sky130hd", config);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "routing_layer_order");
        assert!(found[0].1.contains("above 'met2'"), "{}", found[0].1);
    }
}
