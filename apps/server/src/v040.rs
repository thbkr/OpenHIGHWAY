//! Endpoints for floorplans, starter constraints, the exact RTL scan and external viewers.
//! Contract: `docs/V040_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{
    DeepScanRequest, FloorplanValidationRequest, GenerateSdcRequest, InspectMacroLefRequest,
};
use openhighway_workspace::external_viewers;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared, with_projects};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/floorplan/inspect-lef", post(inspect_lef))
        .route("/api/floorplan/validate", post(validate_floorplan))
        .route("/api/rtl/generate-sdc", post(generate_sdc))
        .route("/api/rtl/deep-scan", post(deep_scan))
        .route("/api/viewers/status", get(viewers_status))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

async fn inspect_lef(State(state): Shared, Json(req): Json<InspectMacroLefRequest>) -> Response {
    with_projects(state, move |p| {
        openhighway_viz_core::inspect_macro_lef(&p.workspace()?, &req.lef_path)
    })
    .await
}

/// What is wrong with a floorplan is the result.
async fn validate_floorplan(
    State(state): Shared,
    Json(req): Json<FloorplanValidationRequest>,
) -> Response {
    with_projects(state, move |p| {
        Ok(openhighway_viz_core::validate_floorplan(
            &p.workspace()?,
            &req.project,
        ))
    })
    .await
}

async fn generate_sdc(State(state): Shared, Json(req): Json<GenerateSdcRequest>) -> Response {
    with_projects(state, move |p| {
        openhighway_rtl::generate_starter_sdc(&p.workspace()?, &req)
    })
    .await
}

/// Answers when the compiler has ended, or at once if the design has not changed.
async fn deep_scan(State(state): Shared, Json(req): Json<DeepScanRequest>) -> Response {
    json_response(state.runs.deep_scan_rtl(req).await)
}

/// Those on the computer of the server. None of them is started.
async fn viewers_status(State(state): Shared) -> Response {
    with_projects(state, |_| Ok(external_viewers())).await
}
