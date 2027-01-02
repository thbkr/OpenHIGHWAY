//! Commands for looking at problems in a layout, for audits of clock domains and constraints, and
//! for the report before a tapeout. They are the counterparts of the server's HTTP endpoints.
//! Contract: `docs/V070_CONTRACT.md`.

use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, LayoutInspectRequest, LayoutInspectResponse,
    LayoutSignoffOverlays, SdcAuditRequest, SdcAuditResponse, TrrReportRequest, TrrReportResponse,
};
use openhighway_reports::layout_overlays;
use openhighway_rtl::cdc_audit;
use openhighway_workspace::{load_cdc_audit, load_sdc_audit};
use std::sync::Arc;

use crate::workspace::{Answer, Desktop, answer};

/// Empty as long as there are no results.
// The UI passes `project_id`, unlike the arguments of older commands.
#[tauri::command(async, rename_all = "snake_case")]
pub fn get_layout_overlays(state: Desktop, project_id: String) -> Answer<LayoutSignoffOverlays> {
    let root = state.projects.workspace_root();
    answer(layout_overlays(&root, &project_id, &state.layouts))
}

#[tauri::command(async)]
pub fn inspect_layout_point(
    state: Desktop,
    req: LayoutInspectRequest,
) -> Answer<LayoutInspectResponse> {
    let root = state.projects.workspace_root();
    let hits = openhighway_reports::inspect_layout_point(&root, &state.layouts, &req);
    answer(hits)
}

#[tauri::command(async)]
pub fn run_cdc_audit(state: Desktop, req: CdcAuditRequest) -> Answer<CdcAuditResponse> {
    answer(state.workspace().and_then(|w| cdc_audit(&w, &req)))
}

#[tauri::command(async)]
pub fn run_sdc_audit(state: Desktop, req: SdcAuditRequest) -> Answer<SdcAuditResponse> {
    let workspace = state.workspace();
    answer(workspace.and_then(|w| openhighway_reports::sdc_audit(&w, &req)))
}

/// The last result, or `null` if there is none. It is outdated if its fingerprint is not that of the project.
#[tauri::command(async)]
pub fn get_cdc_audit(state: Desktop, req: CdcAuditRequest) -> Answer<Option<CdcAuditResponse>> {
    let root = state.projects.workspace_root();
    answer(load_cdc_audit(&root, &req.project))
}

/// Like [`get_cdc_audit`], for the constraints.
#[tauri::command(async)]
pub fn get_sdc_audit(state: Desktop, req: SdcAuditRequest) -> Answer<Option<SdcAuditResponse>> {
    let root = state.projects.workspace_root();
    answer(load_sdc_audit(&root, &req.project))
}

/// Answers when the report is written.
#[tauri::command]
pub async fn generate_trr_report(
    state: Desktop<'_>,
    req: TrrReportRequest,
) -> Answer<TrrReportResponse> {
    let layouts = Arc::clone(&state.layouts);
    answer(state.runs.generate_trr_report(req, layouts).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v070-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let results = ".openhighway-work/p1/results/sky130hd/two_clocks/base";
        std::fs::create_dir_all(root.join(results)).unwrap();
        let write = |path: &str, content: &str| std::fs::write(root.join(path), content).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                get_layout_overlays,
                inspect_layout_point,
                run_cdc_audit,
                run_sdc_audit,
                get_cdc_audit,
                get_sdc_audit,
                generate_trr_report,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        // --- Overlays
        let empty = json!({ "project_id": "p2", "markers": [], "heatmaps": [], "warnings": [] });
        let overlays = |id: &str| ok("get_layout_overlays", json!({ "project_id": id }));
        assert_eq!(overlays("p2"), empty);
        let error = failed("get_layout_overlays", json!({ "projectId": "p1" }));
        assert!(error.contains("project_id"), "{error}");
        let layout = format!("{results}/6_final.def");
        write(
            &layout,
            "VERSION 5.8 ;\nDESIGN two_clocks ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 10000 10000 ) ;\nCOMPONENTS 1 ;\n\
             - u1 inv + PLACED ( 6000 6000 ) N ;\nEND COMPONENTS\nPINS 1 ;\n\
             - d + NET d + DIRECTION INPUT + USE SIGNAL + LAYER met2 ( 0 0 ) ( 500 500 )\n\
             + PLACED ( 2000 2000 ) N ;\nEND PINS\nEND DESIGN\n",
        );
        let cells = format!("{layout}.cells");
        write(&cells, "MACRO inv\n  SIZE 2 BY 1 ;\nEND inv\n");
        let maps = overlays("p1")["heatmaps"].clone();
        assert_eq!(maps[0]["bounds_um"], json!([0.0, 0.0, 10.0, 10.0]));

        // --- Inspector
        let point = json!({
            "document_id": layout, "project_id": "p1", "x_um": 2.2, "y_um": 2.2,
        });
        let found = ok("inspect_layout_point", json!({ "req": point }));
        assert_eq!(found["hits"][0]["kind"], "pin", "{found}");
        assert_eq!(found["hits"][0]["nets"], json!(["d"]));

        // --- Audits
        write(
            "two_clocks.v",
            "module two_clocks(input clk_a, input clk_b, input d, output reg q);\nreg r;\n\
             always @(posedge clk_a) r <= d;\nalways @(posedge clk_b) q <= r;\nendmodule\n",
        );
        let request = |more: Value| {
            let mut req = json!({ "project": {
                "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
                "backend_id": "orfs", "top_module": "two_clocks",
                "source_files": ["two_clocks.v"], "target": { "kind": "local" }, "macros": [],
                "config": { "clock_port": "clk_a", "clock_period_ns": 10.0 },
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            } });
            let more = more.as_object().unwrap().clone();
            req.as_object_mut().unwrap().extend(more);
            json!({ "req": req })
        };
        assert_eq!(ok("get_cdc_audit", request(json!({}))), Value::Null);
        let audit = ok("run_cdc_audit", request(json!({})));
        assert_eq!(audit["engine"], "rust_structural");
        assert_eq!(audit["passed"], false);
        assert_eq!(audit["violations"][0]["rule_id"], "cdc_unsync_single_bit");
        assert_eq!(audit["violations"][0]["line"], 4);
        let crossings = audit["sources_fingerprint"].clone();
        let audit = ok("run_sdc_audit", request(json!({})));
        assert_eq!(audit["defined_clocks"][0]["period_ns"], 10.0, "{audit}");
        // Both are compared to the fingerprint of the project as it is.
        let project = serde_json::from_value(request(json!({}))["req"].take()).unwrap();
        let now = openhighway_workspace::fingerprint_now(&root, &project).unwrap();
        assert_eq!(audit["sources_fingerprint"], json!(now.sources_fingerprint));
        assert_eq!(crossings, json!(now.sources_fingerprint));
        for command in ["get_cdc_audit", "get_sdc_audit"] {
            let last = ok(command, request(json!({})));
            assert_eq!(last["sources_fingerprint"], json!(now.sources_fingerprint));
        }

        // --- Report
        let to = |path: &str| request(json!({ "output_path": path }));
        let error = failed("generate_trr_report", to("review.pdf"));
        assert!(error.contains(".html"), "{error}");
        let report = ok("generate_trr_report", to("out/review.html"));
        assert_eq!(report["html_path"], "out/review.html");
        assert_eq!(report["ready_for_tapeout"], false);
        assert!(root.join("out/review.html").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
}
