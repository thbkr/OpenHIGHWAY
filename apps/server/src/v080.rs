//! Endpoints for mixed-signal co-simulation, the I/O padring of a chip, the queue of a Slurm cluster,
//! and the auto-tuner. Contract: `docs/V080_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{
    AutoTuneRequest, MixedSignalCosimRequest, PadringGenerateRequest, SlurmCancelRequest,
    SlurmStatusRequest,
};
use openhighway_viz_core::generate_padring;
use openhighway_workspace::load_cosim_result;
use serde::Deserialize;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared, with_projects};
use crate::{AppState, json_response};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/ams/cosim", post(run_cosim))
        .route("/api/ams/cosim/{project_id}", get(get_cosim))
        .route("/api/ams/cosim/cancel", post(cancel_cosim))
        .route("/api/floorplan/generate-padring", post(plan_padring))
        .route("/api/hpc/slurm/status", post(slurm_status))
        .route("/api/hpc/slurm/cancel", post(cancel_slurm_job))
        .route("/api/autotune", get(list_auto_tunes))
        .route("/api/autotune/start", post(start_auto_tune))
        .route("/api/autotune/{tune_id}/cancel", post(cancel_auto_tune))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[derive(Deserialize)]
struct ProjectId {
    project_id: String,
}

/// Answers when the simulation has ended. It is stopped if the client disconnects.
async fn run_cosim(State(state): Shared, Json(req): Json<MixedSignalCosimRequest>) -> Response {
    json_response(state.runs.run_mixed_signal_cosim(req).await)
}

/// The latest co-simulation, or `null`. Contract: `docs/V085_HARDENING_CONTRACT.md`.
async fn get_cosim(State(state): Shared, Path(project_id): Path<String>) -> Response {
    with_projects(state, move |p| {
        load_cosim_result(&p.workspace_root(), &project_id)
    })
    .await
}

/// Answers when the simulation has stopped, or at once if there is none.
async fn cancel_cosim(State(state): Shared, Json(req): Json<ProjectId>) -> Response {
    let project_id = &req.project_id;
    json_response(Ok(state.runs.cancel_mixed_signal_cosim(project_id).await))
}

/// What is wrong with a padring is the result.
async fn plan_padring(State(state): Shared, Json(req): Json<PadringGenerateRequest>) -> Response {
    with_projects(state, move |p| generate_padring(&p.workspace()?, &req)).await
}

/// Not having a cluster is an answer, too.
async fn slurm_status(State(state): Shared, Json(req): Json<SlurmStatusRequest>) -> Response {
    json_response(Ok(state.runs.slurm_status(req).await))
}

async fn cancel_slurm_job(State(state): Shared, Json(req): Json<SlurmCancelRequest>) -> Response {
    json_response(state.runs.cancel_slurm_job(req).await)
}

/// Answers at once. The auto-tuner goes on in the background, and events tell how it proceeds.
async fn start_auto_tune(State(state): Shared, Json(req): Json<AutoTuneRequest>) -> Response {
    json_response(state.runs.start_auto_tune(req).await)
}

/// Answers when the trial has stopped.
async fn cancel_auto_tune(State(state): Shared, Path(tune_id): Path<String>) -> Response {
    json_response(state.runs.cancel_auto_tune(&tune_id).await)
}

async fn list_auto_tunes(State(state): Shared, Query(query): Query<ProjectId>) -> Response {
    json_response(state.runs.list_auto_tunes(query.project_id).await)
}
