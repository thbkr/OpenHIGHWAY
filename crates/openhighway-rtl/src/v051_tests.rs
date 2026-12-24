//! Tests of the check for the GDSII streamout of LibreLane.

use openhighway_core::{
    DiagnosticSeverity, PreflightIssue, PreflightRequest, ProjectManifest, QuickFixAction,
};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};

use super::*;

const CODE: &str = "librelane_macro_streamout_tool";

fn project(pdk: &str, extra_json: Value) -> ProjectManifest {
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "mixed_signal", "pdk": pdk, "backend_id": "librelane",
        "top_module": "chip", "source_files": [], "target": { "kind": "local" },
        "config": { "extra_json": extra_json },
        "macros": [{ "name": "bias", "lef_path": "macros/bias.lef", "gds_path": "macros/bias.gds",
            "lib_path": null, "origin_um": null, "orientation": null }],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap()
}

fn issue(project: &ProjectManifest) -> Option<PreflightIssue> {
    let workspace = Workspace::open(&std::env::temp_dir()).unwrap();
    let project = project.clone();
    let response = preflight(&workspace, &PreflightRequest { project }).unwrap();
    let mut issues = response.issues.into_iter().filter(|i| i.code == CODE);
    let issue = issues.next();
    assert!(issues.next().is_none());
    issue
}

/// The new value of `extra_json`.
fn fixed(extra_json: Value) -> Value {
    let mut project = project("sky130A", extra_json);
    let fix = issue(&project).unwrap().quick_fix.unwrap();
    assert_eq!(fix.id, "set_librelane_klayout_streamout");
    let QuickFixAction::SetConfig {
        key,
        value,
        rerun_from_node: None,
    } = fix.action
    else {
        panic!("{:?}", fix.action);
    };
    assert_eq!(key, "extra_json");
    project.config.insert(key, value.clone());
    assert!(issue(&project).is_none(), "{value}");
    value
}

#[test]
fn macros_need_another_streamout_tool() {
    for pdk in ["sky130A", "sky130B", "gf180mcuC", "gf180mcuD"] {
        let mut project = project(pdk, json!({}));
        let found = issue(&project).unwrap();
        assert!(matches!(found.severity, DiagnosticSeverity::Warning));
        assert!(found.detail.contains(pdk) && found.quick_fix.is_some());
        project.domain = openhighway_core::DesignDomain::Digital;
        assert!(issue(&project).is_some());
        project.config.clear();
        assert!(issue(&project).is_some());

        let mut other = project.clone();
        other.backend_id = "orfs".into();
        assert!(issue(&other).is_none());
        project.macros.clear();
        assert!(issue(&project).is_none());
    }
    assert!(issue(&project("ihp-sg13g2", json!({}))).is_none());
    for tool in ["klayout", "magic"] {
        let settings = json!({ "PRIMARY_GDSII_STREAMOUT_TOOL": tool });
        assert!(issue(&project("sky130A", settings.clone())).is_none());
        assert!(issue(&project("sky130A", json!(settings.to_string()))).is_none());
    }
}

#[test]
fn the_fix_keeps_the_other_settings() {
    let klayout = json!({ "PRIMARY_GDSII_STREAMOUT_TOOL": "klayout" });
    for unset in [json!(null), json!({}), json!("")] {
        assert_eq!(fixed(unset), klayout);
    }
    let settings = json!({ "FP_SIZING": "absolute", "DIE_AREA": [0, 0, 120, 120] });
    let expected = json!({ "FP_SIZING": "absolute", "DIE_AREA": [0, 0, 120, 120],
        "PRIMARY_GDSII_STREAMOUT_TOOL": "klayout" });
    assert_eq!(fixed(settings.clone()), expected);
    // Text stays text.
    let text = fixed(json!(settings.to_string()));
    let value: Value = serde_json::from_str(text.as_str().unwrap()).unwrap();
    assert_eq!(value, expected);

    let broken = issue(&project("sky130A", json!("{ A: ")));
    assert!(broken.unwrap().quick_fix.is_none());
}
