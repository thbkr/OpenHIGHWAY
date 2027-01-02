//! Endpoints for the signoff of digital designs: formal equivalence, regressions with coverage, and
//! tapeout packages. Contract: `docs/V060_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{LecRequest, RegressionRequest, TapeoutExportRequest};
use serde::Deserialize;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/digital/lec", post(run_lec))
        .route("/api/digital/lec/cancel", post(cancel_lec))
        .route("/api/digital/tapeout-export", post(export_tapeout))
        .route("/api/rtl/regression", get(list_regressions))
        .route("/api/rtl/regression/start", post(start_regression))
        .route(
            "/api/rtl/regression/{reg_id}/cancel",
            post(cancel_regression),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[derive(Deserialize)]
struct ProjectId {
    project_id: String,
}

/// Answers when the comparison has ended. It is stopped if the client disconnects.
async fn run_lec(State(state): Shared, Json(req): Json<LecRequest>) -> Response {
    json_response(state.runs.run_formal_lec(req).await)
}

/// Answers when the comparison has stopped, or at once if there is none.
async fn cancel_lec(State(state): Shared, Json(req): Json<ProjectId>) -> Response {
    json_response(Ok(state.runs.cancel_formal_lec(&req.project_id).await))
}

/// Answers when the package is written. That is stopped if the client disconnects.
async fn export_tapeout(State(state): Shared, Json(req): Json<TapeoutExportRequest>) -> Response {
    json_response(state.runs.export_tapeout_package(req).await)
}

/// Answers at once. The regression goes on in the background, and events tell how it proceeds.
async fn start_regression(State(state): Shared, Json(req): Json<RegressionRequest>) -> Response {
    json_response(state.runs.start_rtl_regression(req).await)
}

/// Answers when all simulations have stopped.
async fn cancel_regression(State(state): Shared, Path(reg_id): Path<String>) -> Response {
    json_response(state.runs.cancel_rtl_regression(&reg_id).await)
}

async fn list_regressions(State(state): Shared, Query(query): Query<ProjectId>) -> Response {
    json_response(state.runs.list_rtl_regressions(query.project_id).await)
}
