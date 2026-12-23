//! Commands for waveforms, RTL simulation, parameter sweeps and diagnostics: the counterparts of
//! the server's HTTP endpoints. Contract: `docs/V03_CONTRACT.md`.

use openhighway_core::{
    AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse, RtlSimRequest, RtlSimResult,
    SweepRecord, SweepRequest, WaveformArtifact, WaveformInfo, WaveformQueryRequest,
    WaveformQueryResponse,
};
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
pub fn analyze_diagnostics(req: AnalyzeDiagnosticsRequest) -> AnalyzeDiagnosticsResponse {
    openhighway_diagnostics::analyze(&req)
}
