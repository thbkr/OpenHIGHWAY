//! Endpoints for waveforms, RTL simulation, parameter sweeps and diagnostics.
//! Contract: `docs/V03_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use openhighway_core::{
    AnalyzeDiagnosticsRequest, Result, RtlSimRequest, SweepRequest, WaveformQueryRequest,
};
use openhighway_diagnostics::analyze_in;
use openhighway_waveform::WaveformStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::workspace::with_projects;
use crate::{AppState, blocking, core_error_response, json_response};

/// Logs of a whole run have to fit.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/waveforms/{project_id}", get(list_waveforms))
        .route("/api/waveform/info", get(describe_waveform))
        .route("/api/waveform/query", post(query_waveform))
        .route("/api/sim/rtl", post(run_rtl_sim))
        .route("/api/sweep/run", post(run_sweep))
        .route("/api/sweep/cancel", post(cancel_sweep))
        .route("/api/sweeps/{project_id}", get(list_sweeps))
        .route("/api/diagnostics/analyze", post(analyze_diagnostics))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

type Shared = State<Arc<AppState>>;

/// Loading a waveform takes long enough to hold up other requests.
pub(crate) async fn with_waveforms<T: Serialize + Send + 'static>(
    state: Arc<AppState>,
    work: impl FnOnce(&WaveformStore) -> Result<T> + Send + 'static,
) -> Response {
    json_response(blocking(move || work(&state.waveforms)).await)
}

async fn list_waveforms(State(state): Shared, Path(project_id): Path<String>) -> Response {
    with_waveforms(state, move |w| w.list(&project_id)).await
}

#[derive(Deserialize)]
struct DocumentQuery {
    id: String,
}

async fn describe_waveform(State(state): Shared, Query(query): Query<DocumentQuery>) -> Response {
    with_waveforms(state, move |w| w.describe(&query.id)).await
}

async fn query_waveform(State(state): Shared, Json(req): Json<WaveformQueryRequest>) -> Response {
    with_waveforms(state, move |w| w.query(&req)).await
}

/// Answers when the simulation has ended. It is stopped if the client disconnects.
async fn run_rtl_sim(State(state): Shared, Json(req): Json<RtlSimRequest>) -> Response {
    json_response(state.runs.run_rtl_sim(req).await)
}

fn accepted(result: Result<Value>) -> Response {
    match result {
        Ok(body) => (StatusCode::ACCEPTED, Json(body)).into_response(),
        Err(e) => core_error_response(e),
    }
}

/// Starts a sweep and returns its id at once. Progress is reported on `/api/events`.
async fn run_sweep(State(state): Shared, Json(req): Json<SweepRequest>) -> Response {
    let started = state.runs.run_sweep(req);
    accepted(started.map(|sweep_id| json!({ "sweep_id": sweep_id })))
}

#[derive(Deserialize)]
struct CancelSweepRequest {
    sweep_id: String,
}

/// Requests cancellation. A completed `sweep_updated` tells when everything has stopped.
async fn cancel_sweep(State(state): Shared, Json(req): Json<CancelSweepRequest>) -> Response {
    let cancelled = state.runs.cancel_sweep(&req.sweep_id);
    accepted(cancelled.map(|()| json!({ "cancelled": true })))
}

async fn list_sweeps(State(state): Shared, Path(project_id): Path<String>) -> Response {
    json_response(state.runs.list_sweeps(project_id).await)
}

async fn analyze_diagnostics(
    State(state): Shared,
    Json(req): Json<AnalyzeDiagnosticsRequest>,
) -> Response {
    with_projects(state, move |p| {
        Ok(analyze_in(p.workspace().ok().as_ref(), &req))
    })
    .await
}
