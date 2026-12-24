//! Commands for stopping simulations, edges of waveforms, lint and LVS: the counterparts of the
//! server's HTTP endpoints. Contract: `docs/V034_CONTRACT.md`.

use openhighway_core::{
    CancelSimResponse, LvsResult, RtlLintRequest, RtlLintResponse, RunLvsRequest,
    WaveformEdgeRequest, WaveformEdgeResponse,
};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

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
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        let cancelled = ok("cancel_rtl_sim", json!({ "projectId": "p1" }));
        assert_eq!(cancelled, json!({ "cancelled": false }));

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
        std::fs::remove_dir_all(root).unwrap();
    }
}
