//! Endpoints for stopping simulations, edges of waveforms, lint and LVS.
//! Contracts: `docs/V034_CONTRACT.md`, and `docs/V035_CONTRACT.md` for stopping LVS.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    response::Response,
    routing::post,
};
use openhighway_core::{RtlLintRequest, RunLvsRequest, WaveformEdgeRequest};
use std::sync::Arc;

use crate::analysis::with_waveforms;
use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/sim/cancel/{project_id}", post(cancel_rtl_sim))
        .route("/api/waves/edge", post(find_waveform_edge))
        .route("/api/rtl/lint", post(lint_rtl_project))
        .route("/api/signoff/lvs", post(run_post_lvs))
        .route(
            "/api/signoff/lvs/cancel/{project_id}",
            post(cancel_post_lvs),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// Answers when the simulation has stopped, or at once if there is none.
async fn cancel_rtl_sim(State(state): Shared, Path(project_id): Path<String>) -> Response {
    json_response(Ok(state.runs.cancel_rtl_sim(&project_id).await))
}

async fn find_waveform_edge(
    State(state): Shared,
    Json(req): Json<WaveformEdgeRequest>,
) -> Response {
    with_waveforms(state, move |w| w.find_edge(&req)).await
}

/// Answers when the linter has ended. It is stopped if the client disconnects.
async fn lint_rtl_project(State(state): Shared, Json(req): Json<RtlLintRequest>) -> Response {
    json_response(state.runs.lint_rtl(req).await)
}

/// Answers when the comparison has ended. It is stopped if the client disconnects.
async fn run_post_lvs(State(state): Shared, Json(req): Json<RunLvsRequest>) -> Response {
    json_response(state.runs.run_lvs(req).await)
}

/// Answers when the comparison has stopped, or at once if there is none.
async fn cancel_post_lvs(State(state): Shared, Path(project_id): Path<String>) -> Response {
    json_response(Ok(state.runs.cancel_lvs(&project_id).await))
}
