//! Endpoints for creating projects, stored logs, testbenches, netlists and layout databases.
//! Contract: `docs/V033_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{CreateProjectRequest, ExtractOdbDefRequest, InspectTestbenchesRequest};
use openhighway_reports::netlist_summary;
use openhighway_workspace::load_run_log;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared, with_projects};
use crate::{AppState, core_error_response, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/project/create", post(create_project))
        .route("/api/runs/{project_id}/{run_id}/logs", get(get_run_logs))
        .route("/api/sim/inspect", post(inspect_testbenches))
        .route("/api/project/{project_id}/netlist", get(get_netlist))
        .route("/api/viz/extract-odb", post(extract_odb))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

async fn create_project(State(state): Shared, Json(req): Json<CreateProjectRequest>) -> Response {
    if let Err(e) = state.runs.backend(&req.backend_id) {
        return core_error_response(e);
    }
    with_projects(state, move |p| openhighway_rtl::create_project(p, &req)).await
}

/// Empty for runs without a stored log. Run ids are unique, so the project is not needed.
async fn get_run_logs(
    State(state): Shared,
    Path((_project_id, run_id)): Path<(String, String)>,
) -> Response {
    with_projects(state, move |p| load_run_log(&p.workspace_root(), &run_id)).await
}

async fn inspect_testbenches(
    State(state): Shared,
    Json(req): Json<InspectTestbenchesRequest>,
) -> Response {
    with_projects(state, move |p| {
        openhighway_rtl::inspect_testbenches(&p.workspace()?, &req)
    })
    .await
}

/// Empty as long as nothing has been synthesized.
async fn get_netlist(State(state): Shared, Path(project_id): Path<String>) -> Response {
    with_projects(state, move |p| {
        netlist_summary(&p.workspace_root(), &project_id)
    })
    .await
}

/// Answers when OpenROAD has written the layout, or at once if there is a current one.
async fn extract_odb(State(state): Shared, Json(req): Json<ExtractOdbDefRequest>) -> Response {
    json_response(state.runs.extract_odb_def(req).await)
}
