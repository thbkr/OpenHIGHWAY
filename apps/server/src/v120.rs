//! Endpoints for schematics of critical paths and modules, and for the comparison of two runs. Contract:
//! `docs/V120_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{Path, State},
    response::Response,
    routing::post,
};
use openhighway_core::{ModuleSchematicRequest, PathSchematicsRequest, RunDiffRequest};
use std::sync::Arc;

use crate::workspace::{Shared, list_runs};
use crate::{AppState, blocking, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    // The history of a project has an address of the same form, and a project may be called `diff`.
    let history = |state: Shared| list_runs(state, Path("diff".into()));
    Router::new()
        .route("/api/reports/path-schematics", post(path_schematics))
        .route("/api/reports/module-schematic", post(module_schematic))
        .route("/api/runs/diff", post(diff_runs).get(history))
}

async fn path_schematics(State(state): Shared, Json(req): Json<PathSchematicsRequest>) -> Response {
    let work = move || {
        let root = state.projects.workspace_root();
        openhighway_reports::path_schematics(&root, &state.layouts, &req)
    };
    json_response(blocking(work).await)
}

async fn module_schematic(
    State(state): Shared,
    Json(req): Json<ModuleSchematicRequest>,
) -> Response {
    let work = move || {
        let root = state.projects.workspace_root();
        openhighway_reports::module_schematic(&root, &state.layouts, &req)
    };
    json_response(blocking(work).await)
}

async fn diff_runs(State(state): Shared, Json(req): Json<RunDiffRequest>) -> Response {
    let work = move || openhighway_reports::diff_runs(&state.projects.workspace_root(), &req);
    json_response(blocking(work).await)
}
