//! Endpoints for analog layouts: verification, extraction of parasitics, and hard macros for digital
//! flows. Contract: `docs/V051_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    response::Response,
    routing::post,
};
use openhighway_core::{AnalogPexRequest, AnalogVerifyRequest, PackageAnalogMacroRequest};
use serde::Deserialize;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/analog/verify", post(verify))
        .route("/api/analog/verify/cancel", post(cancel_verify))
        .route("/api/analog/pex", post(extract_pex))
        .route("/api/analog/pex/cancel", post(cancel_pex))
        .route("/api/analog/package-macro", post(package_macro))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[derive(Deserialize)]
struct CancelRequest {
    project_id: String,
}

/// Answers when the verification has ended. It is stopped if the client disconnects, like the others.
async fn verify(State(state): Shared, Json(req): Json<AnalogVerifyRequest>) -> Response {
    json_response(state.runs.run_analog_verify(req).await)
}

/// Answers when the verification has stopped, or at once if there is none.
async fn cancel_verify(State(state): Shared, Json(req): Json<CancelRequest>) -> Response {
    json_response(Ok(state.runs.cancel_analog_verify(&req.project_id).await))
}

async fn extract_pex(State(state): Shared, Json(req): Json<AnalogPexRequest>) -> Response {
    json_response(state.runs.extract_analog_pex(req).await)
}

/// Answers when the extraction has stopped, or at once if there is none.
async fn cancel_pex(State(state): Shared, Json(req): Json<CancelRequest>) -> Response {
    json_response(Ok(state.runs.cancel_analog_pex(&req.project_id).await))
}

async fn package_macro(
    State(state): Shared,
    Json(req): Json<PackageAnalogMacroRequest>,
) -> Response {
    json_response(state.runs.package_analog_macro(req).await)
}
