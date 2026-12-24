//! Endpoints for the operating points of devices, waveforms of several corners, Monte Carlo analyses
//! and schematics. Contract: `docs/V050_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{
    AnalogOpReportRequest, MonteCarloRequest, SchematicPreviewRequest, WaveformOverlayRequest,
};
use openhighway_reports::analog_op_report;
use serde::Deserialize;
use std::sync::Arc;

use crate::analysis::with_waveforms;
use crate::workspace::{MAX_BODY_BYTES, Shared, with_projects};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/analog/op-report", post(op_report))
        .route("/api/waveforms/overlay", post(waveform_overlay))
        .route("/api/analog/monte-carlo", get(list_monte_carlo))
        .route("/api/analog/monte-carlo/start", post(start_monte_carlo))
        .route(
            "/api/analog/monte-carlo/{mc_id}/cancel",
            post(cancel_monte_carlo),
        )
        .route("/api/analog/schematic-preview", post(schematic_preview))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

async fn op_report(State(state): Shared, Json(req): Json<AnalogOpReportRequest>) -> Response {
    with_projects(state, move |p| analog_op_report(&p.workspace_root(), &req)).await
}

async fn waveform_overlay(
    State(state): Shared,
    Json(req): Json<WaveformOverlayRequest>,
) -> Response {
    with_waveforms(state, move |w| w.overlay(&req)).await
}

/// Starts an analysis and returns its record at once. Progress is reported on `/api/events`.
async fn start_monte_carlo(State(state): Shared, Json(req): Json<MonteCarloRequest>) -> Response {
    json_response(state.runs.start_monte_carlo(req))
}

/// Answers with the final record when all simulations have stopped.
async fn cancel_monte_carlo(State(state): Shared, Path(mc_id): Path<String>) -> Response {
    json_response(state.runs.cancel_monte_carlo(&mc_id).await)
}

#[derive(Deserialize)]
struct ProjectQuery {
    project_id: String,
}

async fn list_monte_carlo(State(state): Shared, Query(query): Query<ProjectQuery>) -> Response {
    json_response(state.runs.list_monte_carlo_runs(query.project_id).await)
}

/// Answers when Xschem has ended, or at once if nothing has changed.
async fn schematic_preview(
    State(state): Shared,
    Json(req): Json<SchematicPreviewRequest>,
) -> Response {
    json_response(state.runs.render_schematic_preview(req).await)
}
