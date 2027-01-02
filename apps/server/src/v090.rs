//! Endpoint for hard macros of finished digital blocks. Contract: `docs/V090_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    response::Response,
    routing::post,
};
use openhighway_core::PackageDigitalMacroRequest;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/digital/package-macro", post(package_macro))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// Answers when all files of the macro are written. It is stopped if the client disconnects, like the
/// analog jobs.
async fn package_macro(
    State(state): Shared,
    Json(req): Json<PackageDigitalMacroRequest>,
) -> Response {
    json_response(state.runs.package_digital_macro(req).await)
}
