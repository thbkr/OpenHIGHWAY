//! Commands for schematics of critical paths and modules, and for the comparison of two runs. They are the
//! counterparts of the server's HTTP endpoints. Contract: `docs/V120_CONTRACT.md`.

use openhighway_core::{
    ModuleSchematicRequest, ModuleSchematicResponse, PathSchematicsRequest, PathSchematicsResponse,
    RunDiffRequest, RunDiffResponse,
};

use crate::workspace::{Answer, Desktop, answer};

// `async` runs it on a worker thread, like all of them: a window must not freeze while a large layout is read.
#[tauri::command(async)]
pub fn get_path_schematics(
    state: Desktop,
    req: PathSchematicsRequest,
) -> Answer<PathSchematicsResponse> {
    let root = state.projects.workspace_root();
    let schematics = openhighway_reports::path_schematics(&root, &state.layouts, &req);
    answer(schematics)
}

#[tauri::command(async)]
pub fn get_module_schematic(
    state: Desktop,
    req: ModuleSchematicRequest,
) -> Answer<ModuleSchematicResponse> {
    let root = state.projects.workspace_root();
    let schematic = openhighway_reports::module_schematic(&root, &state.layouts, &req);
    answer(schematic)
}

#[tauri::command(async)]
pub fn diff_runs(state: Desktop, req: RunDiffRequest) -> Answer<RunDiffResponse> {
    let root = state.projects.workspace_root();
    answer(openhighway_reports::diff_runs(&root, &req))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v120-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join(".openhighway-work/p");
        let [reports, results] =
            ["reports", "results"].map(|dir| work.join(dir).join("sky130hd/top/base"));
        for dir in [&reports, &results] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let timing =
            include_str!("../../../../crates/openhighway-reports/src/fixtures/orfs_timing.rpt");
        std::fs::write(reports.join("6_openhighway_timing.rpt"), timing).unwrap();
        let netlist =
            "module top (a, y);\n  input a;\n  output y;\n  inv_1 u1 (.A(a), .Y(y));\nendmodule\n";
        std::fs::write(results.join("1_synth.v"), netlist).unwrap();
        let run = |id: &str, hour: u32| {
            json!({
                "run_id": id, "label": id, "project_id": "p", "backend_id": "orfs", "pdk": "sky130hd",
                "started_at": format!("2026-01-01T0{hour}:00:00Z"), "finished_at": null,
                "duration_secs": null, "succeeded": true,
                "metrics": { "digital": null, "analog_corners": [], "extra": {} },
                "config_snapshot": { "clock_period_ns": hour },
            })
        };
        let runs = json!([run("run-1", 1), run("run-2", 2)]);
        std::fs::write(work.join("runs.json"), runs.to_string()).unwrap();

        let window = window(
            &root,
            tauri::generate_handler![get_path_schematics, get_module_schematic, diff_runs],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        // All that is optional may be missing or null.
        for req in [
            json!({ "project_id": "p" }),
            json!({ "project_id": "p", "run_id": null, "max_paths": null }),
            json!({ "project_id": "p", "run_id": "run-2", "max_paths": 30 }),
        ] {
            let found = ok("get_path_schematics", json!({ "req": req }));
            assert_eq!(found["paths"][0]["path_id"], "setup-1", "{found}");
            assert_eq!(found["paths"][0]["nodes"][0]["symbol"], "dff");
        }
        for req in [
            json!({ "project_id": "p" }),
            json!({ "project_id": "p", "module_name": "top", "focus_instance": "u1", "max_nodes": 40 }),
        ] {
            let found = ok("get_module_schematic", json!({ "req": req }));
            assert_eq!(found["module_name"], "top", "{found}");
            assert_eq!(found["total_cells"], 1);
        }
        let compare = |id: &str| {
            let req = json!({ "project_id": "p", "base_run_id": "run-1", "compare_run_id": id });
            json!({ "req": req })
        };
        let diff = ok("diff_runs", compare("run-2"));
        assert_eq!(diff["compare_run_id"], "run-2");
        assert_eq!(diff["config_diffs"][0]["key"], "clock_period_ns", "{diff}");

        let error = failed("diff_runs", compare("run-3"));
        assert!(error.contains("run-3"), "{error}");
        let req = json!({ "project_id": "p", "run_id": "run-3" });
        let error = failed("get_path_schematics", json!({ "req": req }));
        assert!(error.contains("run-3"), "{error}");
        let req = json!({ "project_id": "p", "module_name": "alu" });
        let error = failed("get_module_schematic", json!({ "req": req }));
        assert!(error.contains("alu"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
