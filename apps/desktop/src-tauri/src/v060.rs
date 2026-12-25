//! Commands for the signoff of digital designs: formal equivalence, regressions with coverage, and
//! tapeout packages. They are the counterparts of the server's HTTP endpoints. Contract:
//! `docs/V060_CONTRACT.md`.

use openhighway_core::{
    CancelLvsResponse, LecRequest, LecResult, RegressionRecord, RegressionRequest,
    TapeoutExportRequest, TapeoutExportResponse,
};

use crate::workspace::{Answer, Desktop, answer};

/// Answers when the comparison has ended. Its log is reported through `app-event`.
#[tauri::command]
pub async fn run_formal_lec(state: Desktop<'_>, req: LecRequest) -> Answer<LecResult> {
    answer(state.runs.run_formal_lec(req).await)
}

/// Answers when the comparison has stopped, or at once if there is none. `run_formal_lec` then fails.
// The UI passes `project_id`, unlike the arguments of older commands.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_formal_lec(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<CancelLvsResponse> {
    Ok(state.runs.cancel_formal_lec(&project_id).await)
}

/// Answers at once. The regression goes on in the background, and `app-event` tells how it proceeds.
#[tauri::command]
pub async fn start_rtl_regression(
    state: Desktop<'_>,
    req: RegressionRequest,
) -> Answer<RegressionRecord> {
    answer(state.runs.start_rtl_regression(req).await)
}

/// Answers when all simulations have stopped.
// `reg_id`, as above.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_rtl_regression(state: Desktop<'_>, reg_id: String) -> Answer<RegressionRecord> {
    answer(state.runs.cancel_rtl_regression(&reg_id).await)
}

// `project_id`, as above.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_rtl_regressions(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<Vec<RegressionRecord>> {
    answer(state.runs.list_rtl_regressions(project_id).await)
}

/// Answers when the package is written.
#[tauri::command]
pub async fn export_tapeout_package(
    state: Desktop<'_>,
    req: TapeoutExportRequest,
) -> Answer<TapeoutExportResponse> {
    answer(state.runs.export_tapeout_package(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v060-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let layout = ".openhighway-work/p1/results/sky130hd/counter/base/6_final.gds";
        std::fs::create_dir_all(root.join(layout).parent().unwrap()).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                run_formal_lec,
                cancel_formal_lec,
                start_rtl_regression,
                cancel_rtl_regression,
                list_rtl_regressions,
                export_tapeout_package,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        let cancelled = ok("cancel_formal_lec", json!({ "project_id": "p1" }));
        assert_eq!(cancelled, json!({ "cancelled": false }));
        let error = failed("cancel_rtl_regression", json!({ "reg_id": "reg-0" }));
        assert!(error.contains("reg-0"), "{error}");
        assert_eq!(
            ok("list_rtl_regressions", json!({ "project_id": "p1" })),
            json!([])
        );
        for (command, wrong, expected) in [
            ("cancel_formal_lec", "projectId", "project_id"),
            ("cancel_rtl_regression", "regId", "reg_id"),
            ("list_rtl_regressions", "projectId", "project_id"),
        ] {
            let error = failed(command, json!({ wrong: "p1" }));
            assert!(error.contains(expected), "{error}");
        }

        let request = |more: Value| {
            let mut req = json!({ "project": {
                "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
                "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
                "target": { "kind": "local" }, "macros": [],
                "config": { "clock_port": "clk", "clock_period_ns": 10.0 },
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            } });
            let more = more.as_object().unwrap().clone();
            req.as_object_mut().unwrap().extend(more);
            json!({ "req": req })
        };
        let error = failed(
            "run_formal_lec",
            request(json!({ "target_stage": "post_pnr" })),
        );
        assert!(error.contains("place and route"), "{error}");
        let error = failed(
            "start_rtl_regression",
            request(json!({ "max_parallel": 4 })),
        );
        assert!(error.contains("has no testbenches"), "{error}");
        let error = failed("export_tapeout_package", request(json!({})));
        assert!(error.contains("no final GDSII"), "{error}");
        std::fs::write(root.join(layout), "layout").unwrap();
        let export = request(json!({ "output_path": "out/counter.zip", "include_sources": true }));
        let package = ok("export_tapeout_package", export);
        assert_eq!(package["zip_path"], "out/counter.zip");
        assert_eq!(package["checklist"][0]["status"], "pass");
        assert!(root.join("out/counter.zip").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
}
