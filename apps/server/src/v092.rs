//! Endpoints for the power of a digital design while it does what a simulation did. Contract:
//! `docs/V092_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::DynamicPowerRequest;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/digital/dynamic-power", post(run_dynamic_power))
        .route(
            "/api/digital/dynamic-power/cancel",
            post(cancel_dynamic_power),
        )
        .route(
            "/api/digital/dynamic-power/{project_id}",
            get(get_dynamic_power),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// Answers when the analysis has ended. It is stopped if the client disconnects.
async fn run_dynamic_power(State(state): Shared, Json(req): Json<DynamicPowerRequest>) -> Response {
    json_response(state.runs.run_dynamic_power(req).await)
}

/// The last result, or `null` if there is none.
async fn get_dynamic_power(State(state): Shared, Path(project_id): Path<String>) -> Response {
    json_response(state.runs.dynamic_power(project_id).await)
}

/// Answers when the analysis has stopped, or at once if there is none. The request has no body.
async fn cancel_dynamic_power(State(state): Shared) -> Response {
    json_response(Ok(state.runs.cancel_dynamic_power().await))
}
