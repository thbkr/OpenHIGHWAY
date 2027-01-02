//! Endpoints for projects, workspace files, templates, checkpoints and the Environment Doctor.
//! Contract: `docs/V02_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{delete, get, post, put},
};
use openhighway_core::{
    ExecutionTargetConfig, ExternalViewerKind, ExternalViewerLaunchOptions, ProjectManifest, Result,
};
use openhighway_workspace::{ProjectStore, load_runs, open_viewer, stage_checkpoints, templates};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

use crate::{AppState, blocking, json_response};

/// The text files that can be read have to fit when they are written back, escaped as JSON.
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/project/open", post(open_project))
        .route("/api/project/save", post(save_project))
        .route("/api/project/save-as", post(save_project_as))
        .route("/api/project/recent", get(recent_projects))
        .route("/api/project/{project_id}/checkpoints", get(checkpoints))
        .route("/api/runs/{project_id}", get(list_runs))
        .route("/api/files/tree", get(file_tree))
        .route("/api/files/read", get(read_file))
        .route("/api/files/write", put(write_file))
        .route("/api/files/mkdir", post(create_dir))
        .route("/api/files/rename", post(rename_entry))
        .route("/api/files", delete(delete_entry))
        .route("/api/doctor", post(run_doctor))
        .route("/api/templates", get(list_templates))
        .route("/api/templates/create", post(create_from_template))
        .route("/api/viewer/open", post(open_external_viewer))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

pub(crate) type Shared = State<Arc<AppState>>;

/// Runs file operations on a thread that may block.
pub(crate) async fn with_projects<T: Serialize + Send + 'static>(
    state: Arc<AppState>,
    work: impl FnOnce(&ProjectStore) -> Result<T> + Send + 'static,
) -> Response {
    json_response(blocking(move || work(&state.projects)).await)
}

#[derive(Deserialize)]
pub(crate) struct PathArgument {
    pub(crate) path: String,
}

#[derive(Deserialize)]
struct SaveRequest {
    path: String,
    project: ProjectManifest,
    /// The `file_hash` of the version that the client has, to not replace a newer one.
    #[serde(default, alias = "expectedFileHash")]
    expected_file_hash: Option<String>,
}

#[derive(Deserialize)]
struct SaveAsRequest {
    path: String,
    project: ProjectManifest,
}

async fn open_project(State(state): Shared, Json(req): Json<PathArgument>) -> Response {
    with_projects(state, move |p| p.open(&req.path)).await
}

async fn save_project(State(state): Shared, Json(req): Json<SaveRequest>) -> Response {
    with_projects(state, move |p| {
        p.save(&req.path, req.project, req.expected_file_hash.as_deref())
    })
    .await
}

async fn save_project_as(State(state): Shared, Json(req): Json<SaveAsRequest>) -> Response {
    with_projects(state, move |p| p.save_as(&req.path, req.project)).await
}

async fn recent_projects(State(state): Shared) -> Response {
    with_projects(state, |p| Ok(p.recent())).await
}

pub(crate) async fn list_runs(State(state): Shared, Path(project_id): Path<String>) -> Response {
    with_projects(state, move |p| load_runs(&p.workspace_root(), &project_id)).await
}

async fn checkpoints(State(state): Shared, Path(project_id): Path<String>) -> Response {
    with_projects(state, move |p| {
        stage_checkpoints(&p.workspace_root(), &project_id)
    })
    .await
}

#[derive(Deserialize)]
struct TreeQuery {
    #[serde(default)]
    dir: String,
}

async fn file_tree(State(state): Shared, Query(query): Query<TreeQuery>) -> Response {
    with_projects(state, move |p| p.workspace()?.tree(&query.dir)).await
}

async fn read_file(State(state): Shared, Query(query): Query<PathArgument>) -> Response {
    with_projects(state, move |p| p.workspace()?.read(&query.path)).await
}

#[derive(Deserialize)]
struct WriteRequest {
    path: String,
    content: String,
    #[serde(default)]
    create_dirs: Option<bool>,
}

async fn write_file(State(state): Shared, Json(req): Json<WriteRequest>) -> Response {
    with_projects(state, move |p| {
        let create_dirs = req.create_dirs.unwrap_or(false);
        p.workspace()?.write(&req.path, &req.content, create_dirs)
    })
    .await
}

async fn create_dir(State(state): Shared, Json(req): Json<PathArgument>) -> Response {
    with_projects(state, move |p| p.workspace()?.create_dir(&req.path)).await
}

#[derive(Deserialize)]
struct RenameRequest {
    from: String,
    to: String,
}

async fn rename_entry(State(state): Shared, Json(req): Json<RenameRequest>) -> Response {
    with_projects(state, move |p| p.workspace()?.rename(&req.from, &req.to)).await
}

#[derive(Deserialize)]
struct DeleteQuery {
    path: String,
    #[serde(default)]
    recursive: bool,
}

async fn delete_entry(State(state): Shared, Query(query): Query<DeleteQuery>) -> Response {
    with_projects(state, move |p| {
        p.workspace()?.delete(&query.path, query.recursive)?;
        Ok(json!({ "deleted": true }))
    })
    .await
}

#[derive(Deserialize)]
struct DoctorRequest {
    target: ExecutionTargetConfig,
    #[serde(default)]
    backend_id: Option<String>,
}

async fn run_doctor(State(state): Shared, Json(req): Json<DoctorRequest>) -> Response {
    let is_project_open = state.projects.has_project();
    let backend_id = req.backend_id.as_deref();
    let report = state
        .runs
        .run_doctor(&req.target, backend_id, is_project_open);
    json_response(report.await)
}

async fn list_templates() -> Response {
    json_response(Ok(templates()))
}

#[derive(Deserialize)]
struct CreateRequest {
    template_id: String,
    destination_dir: String,
    project_name: String,
}

async fn create_from_template(State(state): Shared, Json(req): Json<CreateRequest>) -> Response {
    with_projects(state, move |p| {
        p.create_from_template(&req.template_id, &req.destination_dir, &req.project_name)
    })
    .await
}

/// Same fields as `AppCommand::OpenExternalViewer`, and what the viewer should know about the project.
#[derive(Deserialize)]
struct ViewerRequest {
    viewer: ExternalViewerKind,
    artifact_path: String,
    #[serde(flatten)]
    options: ExternalViewerLaunchOptions,
}

/// Starts the viewer on the computer that this server runs on.
async fn open_external_viewer(State(state): Shared, Json(req): Json<ViewerRequest>) -> Response {
    with_projects(state, move |p| {
        let files = p.workspace()?;
        let command = open_viewer(&files, req.viewer, &req.artifact_path, &req.options)?;
        Ok(json!({ "launched": true, "command": command }))
    })
    .await
}
