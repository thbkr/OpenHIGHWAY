//! Commands for creating projects, stored logs, testbenches, netlists and layout databases: the
//! counterparts of the server's HTTP endpoints. Contract: `docs/V033_CONTRACT.md`.

use openhighway_core::{
    CreateProjectRequest, ExtractOdbDefRequest, ExtractOdbDefResponse, InspectTestbenchesRequest,
    InspectTestbenchesResponse, LogLine, NetlistSummary, OpenedProject,
};
use openhighway_reports::netlist_summary;
use openhighway_workspace::load_run_log;

use crate::workspace::{Answer, Desktop, answer};

/// The directory of the new project becomes the workspace.
#[tauri::command(async)]
pub fn create_project(state: Desktop, req: CreateProjectRequest) -> Answer<OpenedProject> {
    answer(state.runs.backend(&req.backend_id).map(|_| ()))?;
    state.entered(openhighway_rtl::create_project(&state.projects, &req))
}

/// Empty for runs without a stored log.
// Run ids are unique. The project is an argument because the UI always sends it.
#[tauri::command(async)]
#[allow(unused_variables)]
pub fn get_run_logs(state: Desktop, project_id: String, run_id: String) -> Answer<Vec<LogLine>> {
    answer(load_run_log(&state.projects.workspace_root(), &run_id))
}

#[tauri::command(async)]
pub fn inspect_testbenches(
    state: Desktop,
    req: InspectTestbenchesRequest,
) -> Answer<InspectTestbenchesResponse> {
    let workspace = state.workspace();
    answer(workspace.and_then(|w| openhighway_rtl::inspect_testbenches(&w, &req)))
}

/// Empty as long as nothing has been synthesized.
#[tauri::command(async)]
pub fn get_netlist_summary(state: Desktop, project_id: String) -> Answer<NetlistSummary> {
    let root = state.projects.workspace_root();
    answer(netlist_summary(&root, &project_id))
}

/// Answers when OpenROAD has written the layout, or at once if there is a current one.
#[tauri::command]
pub async fn extract_odb_def(
    state: Desktop<'_>,
    req: ExtractOdbDefRequest,
) -> Answer<ExtractOdbDefResponse> {
    answer(state.runs.extract_odb_def(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        // The application refuses to create projects among temporary files.
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/v033-test-{}", std::process::id()));
        let root = base.join("before");
        std::fs::create_dir_all(&root).unwrap();
        let source = base.join("counter.v");
        let testbench = base.join("tb_counter.v");
        let counter = "module counter(input clk, output [3:0] q); endmodule";
        std::fs::write(&source, counter).unwrap();
        let bench = "module tb_counter; reg clk; counter dut(.clk(clk)); endmodule";
        std::fs::write(&testbench, bench).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                create_project,
                get_run_logs,
                inspect_testbenches,
                get_netlist_summary,
                extract_odb_def,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();

        let mut req = json!({
            "name": "My Counter", "destination_dir": base, "domain": "digital",
            "backend_id": "unknown", "pdk": "sky130hd", "import_paths": [source, testbench],
        });
        assert!(invoke(&window, "create_project", json!({ "req": req })).is_err());
        req["backend_id"] = json!("orfs");
        let opened = ok("create_project", json!({ "req": req }));
        let project = &opened["project"];
        assert_eq!(project["top_module"], "counter");
        assert_eq!(project["source_files"], json!(["sources/rtl/counter.v"]));
        assert_eq!(project["sim_files"], json!(["sim/tb_counter.v"]));

        // Everything after that takes place in the new workspace.
        let id = &project["id"];
        let inspected = ok(
            "inspect_testbenches",
            json!({ "req": { "project": project } }),
        );
        let bench = &inspected["testbenches"][0];
        assert_eq!(bench["target_dut"], "counter", "{inspected}");
        assert_eq!(bench["recommended_sources"], json!(["sources/rtl/counter.v"]));
        let summary = ok("get_netlist_summary", json!({ "projectId": id }));
        assert_eq!(summary["total_instances"], 0);
        let logs = json!({ "projectId": id, "runId": "run-1" });
        assert_eq!(ok("get_run_logs", logs), json!([]));
        let req = json!({ "project": project, "odb_path": "none.odb" });
        let missing = invoke(&window, "extract_odb_def", json!({ "req": req }));
        assert!(missing.unwrap_err().as_str().unwrap().contains("none.odb"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
