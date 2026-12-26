//! Commands for design reports, RTL files, checks before a run, and cleaning up: the counterparts
//! of the server's HTTP endpoints. Contract: `docs/V032_CONTRACT.md`.

use openhighway_core::{
    CleanWorkResponse, DesignReport, ImportFilelistRequest, ImportFilelistResponse,
    ImportFilesRequest, ImportFilesResponse, PreflightRequest, PreflightResponse,
    RevealPathResponse, RtlScanReport, RtlScanRequest,
};
use openhighway_reports::run_report;
use openhighway_rtl::scan;
use openhighway_workspace::{FingerprintRequest, FingerprintResponse, fingerprint_now, reveal};

use tauri::ipc::Request;

use crate::workspace::{Answer, Desktop, answer, argument, project_id};

/// The report that was kept of the run `run_id`, or the latest one. Empty as long as there are no results.
#[tauri::command(async)]
pub fn get_design_report(state: Desktop, request: Request) -> Answer<DesignReport> {
    let root = state.projects.workspace_root();
    let run_id = argument(&request, "run_id");
    answer(run_report(&root, project_id(&request)?, run_id))
}

#[tauri::command(async)]
pub fn scan_rtl_project(state: Desktop, req: RtlScanRequest) -> Answer<RtlScanReport> {
    answer(state.workspace().and_then(|w| scan(&w, &req)))
}

#[tauri::command(async)]
pub fn import_filelist(
    state: Desktop,
    req: ImportFilelistRequest,
) -> Answer<ImportFilelistResponse> {
    let list = state.workspace();
    answer(list.and_then(|w| openhighway_rtl::import_filelist(&w, &req)))
}

/// Copies files and directories from anywhere on this computer.
#[tauri::command(async)]
pub fn import_files_to_workspace(
    state: Desktop,
    req: ImportFilesRequest,
) -> Answer<ImportFilesResponse> {
    answer(state.projects.import_files(&req))
}

#[tauri::command]
pub async fn preflight_project(
    state: Desktop<'_>,
    req: PreflightRequest,
) -> Answer<PreflightResponse> {
    answer(match state.workspace() {
        Ok(workspace) => state.runs.preflight(workspace, req).await,
        Err(e) => Err(e),
    })
}

/// Tells whether the results of a run are outdated. Contract: `docs/V084_UX_HARDENING_CONTRACT.md`.
#[tauri::command(async)]
pub fn fingerprint_project(state: Desktop, req: FingerprintRequest) -> Answer<FingerprintResponse> {
    answer(fingerprint_now(&state.projects.workspace_root(), &req))
}

#[tauri::command]
pub async fn clean_project_work(
    state: Desktop<'_>,
    project_id: String,
    keep_history: Option<bool>,
) -> Answer<CleanWorkResponse> {
    let keep_history = keep_history.unwrap_or(true);
    answer(state.runs.clean_project(project_id, keep_history).await)
}

#[tauri::command(async)]
pub fn reveal_in_file_manager(state: Desktop, path: String) -> Answer<RevealPathResponse> {
    answer(state.workspace().and_then(|w| reveal(&w, &path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let base = std::env::temp_dir().join(format!("openhighway-rtl-ui-{}", std::process::id()));
        let root = base.join("workspace");
        std::fs::create_dir_all(&root).unwrap();
        let counter = "module counter(input clk, output [3:0] q); endmodule";
        let source = base.join("counter.v");
        std::fs::write(&source, counter).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                get_design_report,
                scan_rtl_project,
                import_filelist,
                import_files_to_workspace,
                preflight_project,
                fingerprint_project,
                clean_project_work,
                reveal_in_file_manager,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();

        let import = json!({ "req": { "source_paths": [source], "target_dir": "rtl" } });
        assert_eq!(
            ok("import_files_to_workspace", import),
            json!({ "imported_paths": ["rtl/counter.v"], "skipped": [] })
        );
        let scanned = ok("scan_rtl_project", json!({ "req": { "paths": [] } }));
        assert_eq!(scanned["suggested_top_module"], "counter");
        std::fs::write(root.join("a.f"), "rtl/counter.v").unwrap();
        let list = ok("import_filelist", json!({ "req": { "path": "a.f" } }));
        assert_eq!(list["source_files"], json!(["rtl/counter.v"]));
        let project = json!({
            "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
            "backend_id": "orfs", "top_module": "counter", "source_files": ["rtl/counter.v"],
            "target": { "kind": "local" }, "config": { "flow_home": "/nonexistent" }, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let checked = ok(
            "preflight_project",
            json!({ "req": { "project": project } }),
        );
        assert_eq!(checked["ready"], false);
        assert_eq!(checked["issues"][0]["code"], "missing_tool");
        let fingerprint = || {
            let args = json!({ "req": { "project": project } });
            ok("fingerprint_project", args)["sources_fingerprint"].clone()
        };
        let before = fingerprint();
        assert_eq!(before.as_str().unwrap().len(), 64);
        assert_eq!(fingerprint(), before);
        std::fs::write(root.join("rtl/counter.v"), "module counter; endmodule").unwrap();
        assert_ne!(fingerprint(), before);
        let report = ok("get_design_report", json!({ "projectId": "p1" }));
        assert_eq!(report["critical_paths"], json!([]));

        let work = root.join(".openhighway-work/p1");
        std::fs::create_dir_all(&work).unwrap();
        let mut kept = report.clone();
        kept["stage"] = json!("synth");
        std::fs::create_dir_all(work.join("runs/run-1")).unwrap();
        std::fs::write(work.join("runs/run-1/report.json"), kept.to_string()).unwrap();
        for (args, expected) in [
            (json!({ "projectId": "p1", "runId": "run-1" }), &kept),
            (json!({ "projectId": "p1", "run_id": "run-1" }), &kept),
            (json!({ "project_id": "p1", "run_id": "run-1" }), &kept),
            (json!({ "projectId": "p1", "runId": "run-2" }), &report),
            (json!({ "projectId": "p1", "runId": null }), &report),
        ] {
            assert_eq!(ok("get_design_report", args.clone()), *expected, "{args}");
        }
        let missing = invoke(&window, "get_design_report", json!({}));
        assert!(
            missing
                .unwrap_err()
                .as_str()
                .unwrap()
                .contains("project_id")
        );

        std::fs::write(work.join("runs.json"), "[]").unwrap();
        std::fs::write(work.join("a.log"), "12345").unwrap();
        let cleaned = json!({ "cleaned": true, "removed_bytes": 5 });
        let args = json!({ "projectId": "p1", "keepHistory": true });
        assert_eq!(ok("clean_project_work", args), cleaned);
        assert!(work.join("runs.json").exists());
        let args = json!({ "projectId": "p1", "keepHistory": false });
        ok("clean_project_work", args);
        assert!(!work.exists());

        let missing = invoke(&window, "reveal_in_file_manager", json!({ "path": "none" }));
        assert!(missing.unwrap_err().as_str().unwrap().contains("none"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
