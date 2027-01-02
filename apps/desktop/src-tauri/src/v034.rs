//! Commands for stopping simulations, edges of waveforms, lint and LVS: the counterparts of the
//! server's HTTP endpoints. Contracts: `docs/V034_CONTRACT.md`, `docs/V035_CONTRACT.md` for stopping LVS, and
//! `docs/V099_CONTRACT.md` for its latest result.

use openhighway_core::{
    CancelLvsResponse, CancelSimResponse, LvsResult, RtlLintRequest, RtlLintResponse,
    RunLvsRequest, WaveformEdgeRequest, WaveformEdgeResponse,
};
use openhighway_workspace::load_lvs_result;

use crate::workspace::{Answer, Desktop, answer};

/// Answers when the simulation has stopped, or at once if there is none.
#[tauri::command]
pub async fn cancel_rtl_sim(state: Desktop<'_>, project_id: String) -> Answer<CancelSimResponse> {
    Ok(state.runs.cancel_rtl_sim(&project_id).await)
}

#[tauri::command(async)]
pub fn find_waveform_edge(
    state: Desktop,
    req: WaveformEdgeRequest,
) -> Answer<WaveformEdgeResponse> {
    answer(state.waveforms.find_edge(&req))
}

/// Answers when the linter has ended.
#[tauri::command]
pub async fn lint_rtl_project(state: Desktop<'_>, req: RtlLintRequest) -> Answer<RtlLintResponse> {
    answer(state.runs.lint_rtl(req).await)
}

/// Answers when the comparison has ended.
#[tauri::command]
pub async fn run_post_lvs(state: Desktop<'_>, req: RunLvsRequest) -> Answer<LvsResult> {
    answer(state.runs.run_lvs(req).await)
}

/// The latest comparison.
#[tauri::command(async)]
pub fn get_post_lvs(state: Desktop, project_id: String) -> Answer<Option<LvsResult>> {
    let root = state.projects.workspace_root();
    answer(load_lvs_result(&root, &project_id))
}

/// Answers when the comparison has stopped, or at once if there is none. `run_post_lvs` then fails.
#[tauri::command]
pub async fn cancel_post_lvs(state: Desktop<'_>, project_id: String) -> Answer<CancelLvsResponse> {
    Ok(state.runs.cancel_lvs(&project_id).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// However many windows subscribe.
    #[test]
    fn windows_get_every_event_once() {
        use tauri::Listener;
        let name = format!("openhighway-desktop-events-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![crate::subscribe_events, run_post_lvs],
        );
        let (tx, events) = std::sync::mpsc::channel();
        for name in crate::APP_EVENTS {
            let tx = tx.clone();
            window.listen_any(name, move |event| {
                let _ = tx.send((name, event.payload().to_string()));
            });
        }
        invoke(&window, "subscribe_events", json!({})).unwrap();
        invoke(&window, "subscribe_events", json!({})).unwrap();
        let project = json!({
            "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
            "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
            "target": { "kind": "local" }, "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        // There is no layout, which its log says.
        invoke(
            &window,
            "run_post_lvs",
            json!({ "req": { "project": project } }),
        )
        .unwrap_err();
        let wait = std::time::Duration::from_secs;
        for name in crate::APP_EVENTS {
            let (received, payload) = events.recv_timeout(wait(10)).unwrap();
            let event: Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(received, name);
            assert_eq!(event["event"], "log_batch");
            assert_eq!(event["run_id"], "lvs-p1");
            assert_eq!(event["lines"][0]["node_id"], "lvs");
        }
        assert!(events.recv_timeout(wait(1)).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v034-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                analysis::describe_waveform,
                cancel_rtl_sim,
                find_waveform_edge,
                lint_rtl_project,
                run_post_lvs,
                get_post_lvs,
                cancel_post_lvs,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        for command in ["cancel_rtl_sim", "cancel_post_lvs"] {
            let cancelled = ok(command, json!({ "projectId": "p1" }));
            assert_eq!(cancelled, json!({ "cancelled": false }));
        }

        let demo = "demo_waveform";
        let info = ok("describe_waveform", json!({ "documentId": demo }));
        let mut req = json!({
            "document_id": demo, "signal_id": info["signals"][0]["id"],
            "from_x": info["x_bounds"][0], "direction": "next",
        });
        let edge = ok("find_waveform_edge", json!({ "req": req }));
        assert_eq!(edge["found"], true, "{edge}");
        assert!(edge["x"].as_f64() > info["x_bounds"][0].as_f64());
        req["signal_id"] = json!("none");
        assert!(failed("find_waveform_edge", json!({ "req": req })).contains("none"));

        let mut project = json!({
            "id": "p1", "name": "Demo", "domain": "digital", "pdk": "nangate45",
            "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
            "target": { "kind": "local" }, "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let lint = json!({ "req": { "project": project, "files": [] } });
        assert!(failed("lint_rtl_project", lint).contains("counter.v"));
        let lvs = ok("run_post_lvs", json!({ "req": { "project": project } }));
        assert_eq!(lvs["supported"], false, "{lvs}");
        project["pdk"] = json!("sky130hd");
        let lvs = json!({ "req": { "project": project, "gds_path": "none.gds" } });
        assert!(failed("run_post_lvs", lvs).contains("none.gds"));

        let get = |id: &str| ok("get_post_lvs", json!({ "projectId": id }));
        assert_eq!(get("p1"), Value::Null);
        let saved = json!({
            "supported": true, "passed": true, "pdk_mapped": "sky130A", "error_count": 0,
            "matched_nets": 5, "matched_devices": 7, "mismatches": [], "report_path": null,
            "duration_ms": 1, "detail": "The circuits match.",
        });
        let work = root.join(".openhighway-work/p1");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("lvs_result.json"), saved.to_string()).unwrap();
        assert_eq!((get("p1"), get("p2")), (saved, Value::Null));
        std::fs::remove_dir_all(root).unwrap();
    }
}
