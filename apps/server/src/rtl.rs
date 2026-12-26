//! Endpoints for design reports, RTL files, checks before a run, and cleaning up.
//! Contract: `docs/V032_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{
    ImportFilelistRequest, ImportFilesRequest, PreflightRequest, RtlScanRequest,
};
use openhighway_reports::run_report;
use openhighway_rtl::{import_filelist, scan};
use openhighway_workspace::{FingerprintRequest, fingerprint_now, reveal};
use serde::Deserialize;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, PathArgument, Shared, with_projects};
use crate::{AppState, blocking, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/project/{project_id}/report", get(get_design_report))
        .route("/api/project/{project_id}/clean", post(clean_project))
        .route("/api/project/preflight", post(preflight_project))
        .route("/api/project/fingerprint", post(fingerprint_project))
        .route("/api/rtl/scan", post(scan_rtl))
        .route("/api/rtl/import-filelist", post(read_filelist))
        .route("/api/files/import", post(import_files))
        .route("/api/files/reveal", post(reveal_path))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[derive(Deserialize)]
struct ReportQuery {
    #[serde(default, alias = "runId")]
    run_id: Option<String>,
}

/// The report that was kept of a run, or the latest one. Empty as long as there are no results.
async fn get_design_report(
    State(state): Shared,
    Path(project_id): Path<String>,
    Query(query): Query<ReportQuery>,
) -> Response {
    with_projects(state, move |p| {
        run_report(&p.workspace_root(), &project_id, query.run_id.as_deref())
    })
    .await
}

async fn scan_rtl(State(state): Shared, Json(req): Json<RtlScanRequest>) -> Response {
    with_projects(state, move |p| scan(&p.workspace()?, &req)).await
}

async fn read_filelist(State(state): Shared, Json(req): Json<ImportFilelistRequest>) -> Response {
    with_projects(state, move |p| import_filelist(&p.workspace()?, &req)).await
}

/// Copies inside the workspace only. The files of the client's computer are not here.
async fn import_files(State(state): Shared, Json(req): Json<ImportFilesRequest>) -> Response {
    with_projects(state, move |p| p.import_files(&req)).await
}

async fn preflight_project(State(state): Shared, Json(req): Json<PreflightRequest>) -> Response {
    let shared = state.clone();
    let checked = match blocking(move || shared.projects.workspace()).await {
        Ok(workspace) => state.runs.preflight(workspace, req).await,
        Err(e) => Err(e),
    };
    json_response(checked)
}

/// Tells whether the results of a run are outdated. Contract: `docs/V084_UX_HARDENING_CONTRACT.md`.
async fn fingerprint_project(
    State(state): Shared,
    Json(req): Json<FingerprintRequest>,
) -> Response {
    with_projects(state, move |p| fingerprint_now(&p.workspace_root(), &req)).await
}

#[derive(Deserialize)]
struct CleanQuery {
    #[serde(default)]
    keep_history: Option<bool>,
}

async fn clean_project(
    State(state): Shared,
    Path(project_id): Path<String>,
    Query(query): Query<CleanQuery>,
) -> Response {
    let keep_history = query.keep_history.unwrap_or(true);
    json_response(state.runs.clean_project(project_id, keep_history).await)
}

/// Opens the file manager on the computer that this server runs on.
async fn reveal_path(State(state): Shared, Json(req): Json<PathArgument>) -> Response {
    with_projects(state, move |p| reveal(&p.workspace()?, &req.path)).await
}
