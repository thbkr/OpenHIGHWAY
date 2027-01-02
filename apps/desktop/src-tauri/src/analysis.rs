//! Commands for waveforms, RTL simulation, parameter sweeps and diagnostics: the counterparts of
//! the server's HTTP endpoints. Contract: `docs/V03_CONTRACT.md`.

use openhighway_core::{
    AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse, RtlSimRequest, RtlSimResult,
    SweepRecord, SweepRequest, WaveformArtifact, WaveformInfo, WaveformQueryRequest,
    WaveformQueryResponse,
};
use openhighway_diagnostics::analyze_in;
use serde_json::{Value, json};

use crate::workspace::{Answer, Desktop, answer};

#[tauri::command(async)]
pub fn list_waveforms(state: Desktop, project_id: String) -> Answer<Vec<WaveformArtifact>> {
    answer(state.waveforms.list(&project_id))
}

#[tauri::command(async)]
pub fn describe_waveform(state: Desktop, document_id: String) -> Answer<WaveformInfo> {
    answer(state.waveforms.describe(&document_id))
}

#[tauri::command(async)]
pub fn query_waveform(state: Desktop, req: WaveformQueryRequest) -> Answer<WaveformQueryResponse> {
    answer(state.waveforms.query(&req))
}

/// Answers when the simulation has ended.
#[tauri::command]
pub async fn run_rtl_sim(state: Desktop<'_>, req: RtlSimRequest) -> Answer<RtlSimResult> {
    answer(state.runs.run_rtl_sim(req).await)
}

/// Starts a sweep and returns its id at once. Progress is reported through `app-event`.
// Async, because starting it needs the Tokio runtime that async commands are executed on.
#[tauri::command]
pub async fn run_sweep(state: Desktop<'_>, req: SweepRequest) -> Answer<Value> {
    let sweep_id = answer(state.runs.run_sweep(req))?;
    Ok(json!({ "sweep_id": sweep_id }))
}

/// Requests cancellation. A completed `sweep_updated` tells when everything has stopped.
#[tauri::command]
pub fn cancel_sweep(state: Desktop, sweep_id: String) -> Answer<Value> {
    answer(state.runs.cancel_sweep(&sweep_id))?;
    Ok(json!({ "cancelled": true }))
}

#[tauri::command]
pub async fn list_sweeps(state: Desktop<'_>, project_id: String) -> Answer<Vec<SweepRecord>> {
    answer(state.runs.list_sweeps(project_id).await)
}

#[tauri::command(async)]
pub fn analyze_diagnostics(
    state: Desktop,
    req: AnalyzeDiagnosticsRequest,
) -> AnalyzeDiagnosticsResponse {
    analyze_in(state.workspace().ok().as_ref(), &req)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::DesktopState;
    use openhighway_hw_probe::{DevicePreference, probe_hardware};
    use openhighway_renderer::select_render_backend;
    use std::path::Path;
    use tauri::ipc::{CallbackFn, Invoke, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};

    /// Calls a command like `invoke` in the UI does.
    pub(crate) fn invoke(
        window: &WebviewWindow<MockRuntime>,
        cmd: &str,
        args: Value,
    ) -> Result<Value, Value> {
        let url = if cfg!(any(windows, target_os = "android")) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        };
        let request = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        get_ipc_response(window, request).map(|body| body.deserialize().unwrap())
    }

    /// The state of an application that has just started in a workspace.
    pub(crate) fn state(root: &Path) -> DesktopState {
        let hardware = probe_hardware(DevicePreference::ForceCpu);
        let renderer = select_render_backend(&hardware);
        DesktopState::new(hardware, renderer, root.into(), root.join("recent.json"))
    }

    /// A window of an application with these commands.
    pub(crate) fn window(
        root: &Path,
        commands: impl Fn(Invoke<MockRuntime>) -> bool + Send + Sync + 'static,
    ) -> WebviewWindow<MockRuntime> {
        window_of(state(root), commands)
    }

    pub(crate) fn window_of(
        state: DesktopState,
        commands: impl Fn(Invoke<MockRuntime>) -> bool + Send + Sync + 'static,
    ) -> WebviewWindow<MockRuntime> {
        let app = mock_builder()
            .manage(state)
            .manage(crate::windows::Opening::default())
            .invoke_handler(commands)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap()
    }

    /// Names and arguments as agreed with the UI.
    #[test]
    fn commands_accept_the_agreed_arguments() {
        let name = format!("openhighway-desktop-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                list_waveforms,
                describe_waveform,
                query_waveform,
                run_rtl_sim,
                run_sweep,
                cancel_sweep,
                list_sweeps,
                analyze_diagnostics,
            ],
        );
        let project = json!({
            "id": "p1", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
            "backend_id": "orfs", "top_module": "counter", "source_files": ["counter.v"],
            "target": { "kind": "local" }, "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let failed = |cmd: &str, args: Value| {
            let error = invoke(&window, cmd, args).unwrap_err();
            error.as_str().unwrap().to_string()
        };

        assert_eq!(
            ok("list_waveforms", json!({ "projectId": "p1" })),
            json!([])
        );
        let info = ok(
            "describe_waveform",
            json!({ "documentId": "demo_waveform" }),
        );
        let signal = &info["signals"][0]["id"];
        let query = json!({ "req": {
            "document_id": "demo_waveform", "signal_ids": [signal],
            "x_range": info["x_bounds"], "max_buckets": 100,
        } });
        assert_eq!(
            &ok("query_waveform", query)["series"][0]["signal_id"],
            signal
        );

        let sim = json!({ "req": {
            "project": project, "testbench_file": "tb.v", "top_module": null,
            "simulator": "auto", "extra_sources": [],
        } });
        assert!(failed("run_rtl_sim", sim).contains("tb.v"));
        let sweep = json!({ "req": {
            "project": project, "name": "", "axes": [],
            "max_parallel": null, "target_node_id": null,
        } });
        assert!(failed("run_sweep", sweep).contains("at least one axis"));
        assert!(failed("cancel_sweep", json!({ "sweepId": "none" })).contains("none"));
        assert_eq!(ok("list_sweeps", json!({ "projectId": "p1" })), json!([]));
        let analyze = json!({ "req": {
            "project": project, "logs": [], "metrics": null, "failed_node_id": null,
        } });
        assert_eq!(
            ok("analyze_diagnostics", analyze),
            json!({ "diagnostics": [] })
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
