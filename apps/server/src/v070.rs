//! Endpoints for looking at problems in a layout, for audits of clock domains and constraints, and
//! for the report before a tapeout. Contract: `docs/V070_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{CdcAuditRequest, LayoutInspectRequest, SdcAuditRequest, TrrReportRequest};
use openhighway_reports::{inspect_layout_point, layout_overlays, sdc_audit};
use openhighway_rtl::cdc_audit;
use openhighway_workspace::{load_cdc_audit, load_sdc_audit};
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared, with_projects};
use crate::{AppState, blocking, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/viz/overlays/{project_id}", get(get_overlays))
        .route("/api/viz/inspect-point", post(inspect_point))
        .route("/api/rtl/cdc-audit", post(run_cdc_audit))
        .route("/api/rtl/cdc-audit/latest", post(latest_cdc_audit))
        .route("/api/digital/sdc-audit", post(run_sdc_audit))
        .route("/api/digital/sdc-audit/latest", post(latest_sdc_audit))
        .route("/api/digital/trr-report", post(generate_trr_report))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// Empty as long as there are no results.
async fn get_overlays(State(state): Shared, Path(project_id): Path<String>) -> Response {
    let work = move || {
        let root = state.projects.workspace_root();
        layout_overlays(&root, &project_id, &state.layouts)
    };
    json_response(blocking(work).await)
}

async fn inspect_point(State(state): Shared, Json(req): Json<LayoutInspectRequest>) -> Response {
    let work = move || {
        let root = state.projects.workspace_root();
        inspect_layout_point(&root, &state.layouts, &req)
    };
    json_response(blocking(work).await)
}

async fn run_cdc_audit(State(state): Shared, Json(req): Json<CdcAuditRequest>) -> Response {
    with_projects(state, move |p| cdc_audit(&p.workspace()?, &req)).await
}

async fn run_sdc_audit(State(state): Shared, Json(req): Json<SdcAuditRequest>) -> Response {
    with_projects(state, move |p| sdc_audit(&p.workspace()?, &req)).await
}

/// The last result, or `null` if there is none. It is outdated if its fingerprint is not that of the project.
async fn latest_cdc_audit(State(state): Shared, Json(req): Json<CdcAuditRequest>) -> Response {
    let work = move || load_cdc_audit(&state.projects.workspace_root(), &req.project);
    json_response(blocking(work).await)
}

/// Like [`latest_cdc_audit`], for the constraints.
async fn latest_sdc_audit(State(state): Shared, Json(req): Json<SdcAuditRequest>) -> Response {
    let work = move || load_sdc_audit(&state.projects.workspace_root(), &req.project);
    json_response(blocking(work).await)
}

/// Answers when the report is written.
async fn generate_trr_report(State(state): Shared, Json(req): Json<TrrReportRequest>) -> Response {
    let layouts = Arc::clone(&state.layouts);
    json_response(state.runs.generate_trr_report(req, layouts).await)
}
