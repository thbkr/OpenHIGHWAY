//! Commands for floorplans, starter constraints, the exact RTL scan and external viewers: the
//! counterparts of the server's HTTP endpoints. Contract: `docs/V040_CONTRACT.md`.

use openhighway_core::{
    DeepScanRequest, DeepScanResponse, ExternalViewerStatus, FloorplanValidationRequest,
    FloorplanValidationResponse, GenerateSdcRequest, GenerateSdcResponse, InspectMacroLefRequest,
    MacroLefInfo,
};

use crate::workspace::{Answer, Desktop, answer};

#[tauri::command(async)]
pub fn inspect_macro_lef(state: Desktop, req: InspectMacroLefRequest) -> Answer<MacroLefInfo> {
    let workspace = state.workspace();
    answer(workspace.and_then(|w| openhighway_viz_core::inspect_macro_lef(&w, &req.lef_path)))
}

/// What is wrong with a floorplan is the result.
#[tauri::command(async)]
pub fn validate_floorplan(
    state: Desktop,
    req: FloorplanValidationRequest,
) -> Answer<FloorplanValidationResponse> {
    let workspace = state.workspace();
    answer(workspace.map(|w| openhighway_viz_core::validate_floorplan(&w, &req.project)))
}

#[tauri::command(async)]
pub fn generate_starter_sdc(
    state: Desktop,
    req: GenerateSdcRequest,
) -> Answer<GenerateSdcResponse> {
    let workspace = state.workspace();
    answer(workspace.and_then(|w| openhighway_rtl::generate_starter_sdc(&w, &req)))
}

/// Answers when the compiler has ended, or at once if the design has not changed.
#[tauri::command]
pub async fn deep_scan_rtl(state: Desktop<'_>, req: DeepScanRequest) -> Answer<DeepScanResponse> {
    answer(state.runs.deep_scan_rtl(req).await)
}

/// None of them is started.
#[tauri::command(async)]
pub fn check_external_viewers() -> Vec<ExternalViewerStatus> {
    openhighway_workspace::external_viewers()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v040-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let lef = "MACRO ram\n  CLASS BLOCK ;\n  SIZE 100 BY 50 ;\nEND ram\n";
        let rtl = "module top(input clk, input spi_clk, output [3:0] q); endmodule";
        std::fs::write(root.join("ram.lef"), lef).unwrap();
        std::fs::write(root.join("top.v"), rtl).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                inspect_macro_lef,
                validate_floorplan,
                generate_starter_sdc,
                deep_scan_rtl,
                check_external_viewers,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();

        let info = ok(
            "inspect_macro_lef",
            json!({ "req": { "lef_path": "ram.lef" } }),
        );
        assert_eq!(info["width_um"], 100.0);
        let outside = json!({ "req": { "lef_path": "../ram.lef" } });
        assert!(invoke(&window, "inspect_macro_lef", outside).is_err());

        let project = json!({
            "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
            "backend_id": "orfs", "top_module": "top", "source_files": ["top.v"],
            "target": { "kind": "local" }, "config": {},
            "macros": [{ "name": "ram", "lef_path": "ram.lef", "gds_path": "" }],
            "floorplan": {
                "die_area_um": [0, 0, 200, 100],
                "macro_placements": [
                    { "instance_name": "u_ram", "macro_name": "rom", "x_um": 0, "y_um": 0 },
                ],
            },
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
        });
        let args = json!({ "req": { "project": project } });
        let checked = ok("validate_floorplan", args.clone());
        assert_eq!(checked["valid"], json!(false), "{checked}");
        let issues = checked["issues"].as_array().unwrap();
        let is_unknown = |issue: &Value| issue["code"] == "missing_macro_ref";
        assert!(issues.iter().any(is_unknown), "{checked}");
        let sdc = ok("generate_starter_sdc", args.clone());
        assert_eq!(sdc["path"], "constraints/p1_top.sdc");
        assert!(root.join("constraints/p1_top.sdc").is_file());
        let scan = ok("deep_scan_rtl", args);
        assert_eq!(scan["report"]["estimated_io_pins"], 6, "{scan}");
        let viewers = ok("check_external_viewers", json!({}));
        let names = viewers.as_array().unwrap().iter().map(|v| &v["viewer"]);
        let expected = [
            "open_road_gui",
            "k_layout",
            "surfer",
            "xschem",
            "magic",
            "vs_code",
        ];
        assert!(names.eq(expected.iter()), "{viewers}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
