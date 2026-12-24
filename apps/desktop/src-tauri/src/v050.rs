//! Commands for the operating points of devices, waveforms of several corners, Monte Carlo analyses
//! and schematics: the counterparts of the server's HTTP endpoints. Contract:
//! `docs/V050_CONTRACT.md`.

use openhighway_core::{
    AnalogOpReport, AnalogOpReportRequest, MonteCarloRecord, MonteCarloRequest,
    SchematicPreviewRequest, SchematicPreviewResponse, WaveformOverlayRequest,
    WaveformOverlayResponse,
};

use crate::workspace::{Answer, Desktop, answer};

#[tauri::command(async)]
pub fn get_analog_op_report(state: Desktop, req: AnalogOpReportRequest) -> Answer<AnalogOpReport> {
    let root = state.projects.workspace_root();
    answer(openhighway_reports::analog_op_report(&root, &req))
}

#[tauri::command(async)]
pub fn query_waveform_overlay(
    state: Desktop,
    req: WaveformOverlayRequest,
) -> Answer<WaveformOverlayResponse> {
    answer(state.waveforms.overlay(&req))
}

/// Starts an analysis and returns its record at once. Progress is reported through `app-event`.
// Async, because starting it needs the Tokio runtime that async commands are executed on.
#[tauri::command]
pub async fn start_monte_carlo(
    state: Desktop<'_>,
    req: MonteCarloRequest,
) -> Answer<MonteCarloRecord> {
    answer(state.runs.start_monte_carlo(req))
}

/// Answers with the final record when all simulations have stopped.
// The UI passes `mc_id`, unlike the arguments of older commands.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_monte_carlo(state: Desktop<'_>, mc_id: String) -> Answer<MonteCarloRecord> {
    answer(state.runs.cancel_monte_carlo(&mc_id).await)
}

// The same for `project_id`.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_monte_carlo_runs(
    state: Desktop<'_>,
    project_id: String,
) -> Answer<Vec<MonteCarloRecord>> {
    answer(state.runs.list_monte_carlo_runs(project_id).await)
}

/// Answers when Xschem has ended, or at once if nothing has changed.
#[tauri::command]
pub async fn render_schematic_preview(
    state: Desktop<'_>,
    req: SchematicPreviewRequest,
) -> Answer<SchematicPreviewResponse> {
    answer(state.runs.render_schematic_preview(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, window};
    use serde_json::{Value, json};

    /// Names and arguments as the UI (`transport/client.ts`) passes them.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-v050-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let corner = root.join(".openhighway-work/p1/sim_tt_25c");
        std::fs::create_dir_all(&corner).unwrap();
        let table = "supply_v = 1.8\ntemperature_c = 25\nm.xm1.mn:\n    model = nfet\n    \
                     type = 1\n    vds = 0.5\n    vdsat = 0.1\n    id = 1e-05\n";
        std::fs::write(corner.join("devices_op.txt"), table).unwrap();
        let wave = "time,v(out)\n0,0\n1e-9,1\n2e-9,0.5\n";
        std::fs::write(corner.join("tran.csv"), wave).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                get_analog_op_report,
                query_waveform_overlay,
                start_monte_carlo,
                cancel_monte_carlo,
                list_monte_carlo_runs,
                render_schematic_preview,
                crate::analysis::describe_waveform,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        let report = ok(
            "get_analog_op_report",
            json!({ "req": { "project_id": "p1" } }),
        );
        assert_eq!(report["corner"], "tt_25c");
        assert_eq!(report["devices"][0]["instance"], "m.xm1.mn");

        let path = ".openhighway-work/p1/sim_tt_25c/tran.csv";
        let info = ok("describe_waveform", json!({ "documentId": path }));
        let source = json!({ "path": path, "label": "tt", "signal_id": info["signals"][0]["id"] });
        let overlay = ok(
            "query_waveform_overlay",
            json!({ "req": { "project_id": "p1", "sources": [source], "max_buckets": 100 } }),
        );
        assert_eq!(overlay["traces"][0]["label"], "tt", "{overlay}");

        let project = json!({
            "id": "p1", "name": "Demo", "domain": "analog", "pdk": "sky130A",
            "backend_id": "spice", "top_module": "amp", "source_files": ["amp.spice"],
            "target": { "kind": "local" }, "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let start = json!({ "req": {
            "project": project, "trials": 1, "seed": 42, "corner": "tt_25c", "mode": "mismatch",
        } });
        assert!(failed("start_monte_carlo", start).contains("at least 2 trials"));
        let cancelled = failed("cancel_monte_carlo", json!({ "mc_id": "mc-none" }));
        assert!(cancelled.contains("mc-none"), "{cancelled}");
        assert_eq!(
            ok("list_monte_carlo_runs", json!({ "project_id": "p1" })),
            json!([])
        );
        let preview = json!({ "req": { "project": project, "schematic_path": "../amp.sch" } });
        assert!(failed("render_schematic_preview", preview).contains("inside the workspace"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
