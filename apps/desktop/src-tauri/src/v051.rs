//! Commands for analog layouts: verification, extraction of parasitics, and hard macros for digital
//! flows. They are the counterparts of the server's HTTP endpoints. Contract: `docs/V051_CONTRACT.md`.

use openhighway_core::{
    AnalogPexRequest, AnalogPexResult, AnalogVerifyRequest, AnalogVerifyResult, CancelLvsResponse,
    PackageAnalogMacroRequest, PackageAnalogMacroResponse,
};

use openhighway_workspace::{load_analog_pex, load_analog_verify};
use tauri::ipc::Request;

use crate::workspace::{Answer, Desktop, answer, project_id};

/// Answers when the verification has ended. Its log is reported through `app-event`.
#[tauri::command]
pub async fn run_analog_verify(
    state: Desktop<'_>,
    req: AnalogVerifyRequest,
) -> Answer<AnalogVerifyResult> {
    answer(state.runs.run_analog_verify(req).await)
}

/// The latest verification. Contract: `docs/V085_HARDENING_CONTRACT.md`.
#[tauri::command(async)]
pub fn get_analog_verify(state: Desktop, request: Request) -> Answer<Option<AnalogVerifyResult>> {
    let root = state.projects.workspace_root();
    answer(load_analog_verify(&root, project_id(&request)?))
}

/// Answers when the verification has stopped, or at once if there is none. `run_analog_verify` then
/// fails.
// The UI passes `project_id`, unlike the arguments of older commands.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_analog_verify(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<CancelLvsResponse> {
    Ok(state.runs.cancel_analog_verify(&project_id).await)
}

/// Answers when the extraction has ended. Its log is reported through `app-event`.
#[tauri::command]
pub async fn extract_analog_pex(
    state: Desktop<'_>,
    req: AnalogPexRequest,
) -> Answer<AnalogPexResult> {
    answer(state.runs.extract_analog_pex(req).await)
}

/// The latest extraction. Contract: `docs/V099_CONTRACT.md`.
#[tauri::command(async)]
pub fn get_analog_pex(state: Desktop, project_id: String) -> Answer<Option<AnalogPexResult>> {
    let root = state.projects.workspace_root();
    answer(load_analog_pex(&root, &project_id))
}

/// Answers when the extraction has stopped, or at once if there is none. `extract_analog_pex` then
/// fails.
// `project_id` as above.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_analog_pex(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<CancelLvsResponse> {
    Ok(state.runs.cancel_analog_pex(&project_id).await)
}

/// Answers when all files of the macro are written. Its log is reported through `app-event`.
#[tauri::command]
pub async fn package_analog_macro(
    state: Desktop<'_>,
    req: PackageAnalogMacroRequest,
) -> Answer<PackageAnalogMacroResponse> {
    answer(state.runs.package_analog_macro(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v051-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                run_analog_verify,
                get_analog_verify,
                cancel_analog_verify,
                extract_analog_pex,
                get_analog_pex,
                cancel_analog_pex,
                package_analog_macro,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        for command in ["cancel_analog_verify", "cancel_analog_pex"] {
            let cancelled = ok(command, json!({ "project_id": "p1" }));
            assert_eq!(cancelled, json!({ "cancelled": false }));
            let error = failed(command, json!({ "projectId": "p1" }));
            assert!(error.contains("project_id"), "{error}");
        }

        let request = |pdk: &str| {
            json!({ "req": { "layout_path": "layout/none.gds", "project": {
                "id": "p1", "name": "Demo", "domain": "analog", "pdk": pdk,
                "backend_id": "spice", "top_module": "stage", "source_files": ["stage.spice"],
                "target": { "kind": "local" }, "config": {}, "macros": [],
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            } } })
        };
        for command in ["run_analog_verify", "extract_analog_pex"] {
            let result = ok(command, request("nangate45"));
            assert_eq!(result["supported"], false, "{result}");
        }
        assert!(failed("package_analog_macro", request("nangate45")).contains("nangate45"));
        for command in [
            "run_analog_verify",
            "extract_analog_pex",
            "package_analog_macro",
        ] {
            let error = failed(command, request("sky130A"));
            assert!(error.contains("none.gds"), "{command}: {error}");
        }

        let get = |args: Value| ok("get_analog_verify", args);
        assert_eq!(get(json!({ "project_id": "p1" })), Value::Null);
        let verified = json!({
            "supported": true, "pdk_mapped": "sky130A", "cell_name": "stage",
            "layout_path": "stage.gds", "drc": null, "lvs": null, "passed": true,
            "duration_ms": 1, "detail": "No violations.",
        });
        let work = root.join(".openhighway-work/p1");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("analog_verify.json"), verified.to_string()).unwrap();
        assert_eq!(get(json!({ "project_id": "p1" })), verified);
        assert_eq!(get(json!({ "projectId": "p1" })), verified);
        assert!(failed("get_analog_verify", json!({})).contains("project_id"));

        let get = |id: &str| ok("get_analog_pex", json!({ "projectId": id }));
        assert_eq!(get("p1"), Value::Null);
        std::fs::write(work.join("stage.spice"), "").unwrap();
        let extracted = json!({
            "supported": true, "pdk_mapped": "sky130A", "cell_name": "stage", "mode": "c_only",
            "pex_netlist_path": ".openhighway-work/p1/stage.spice", "parasitic_caps": 2,
            "parasitic_resistors": 0, "port_order_matched": true, "schematic_ports": ["in"],
            "extracted_ports": ["in"], "warnings": [], "duration_ms": 1,
            "sources_fingerprint": "f1",
        });
        std::fs::write(work.join("analog_pex.json"), extracted.to_string()).unwrap();
        assert_eq!((get("p1"), get("p2")), (extracted, Value::Null));
        std::fs::remove_dir_all(root).unwrap();
    }
}
