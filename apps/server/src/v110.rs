//! Endpoints for layouts in three dimensions. Contract: `docs/V110_CONTRACT.md`.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, State},
    response::Response,
    routing::{get, post},
};
use openhighway_core::{CoreError, Pick3dRequest, ViaPillarRequest, Viewport3dRequest};
use openhighway_renderer::{RenderedFrame, encode_png, render_layout_3d};
use openhighway_reports::pick_layout_3d;
use std::sync::Arc;

use crate::workspace::{MAX_BODY_BYTES, Shared};
use crate::{
    AppState, DocumentQuery, blocking, core_error_response, frame_response, json_response,
};

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/viz/stack", get(describe_stack))
        .route("/api/viz/render3d", post(render_frame_3d))
        .route("/api/viz/render3d/png", post(render_png_3d))
        .route("/api/viz/pick3d", post(pick_3d))
        .route("/api/viz/via-pillars", post(analyze_via_pillars))
        // A request may bring a heatmap.
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

/// The layers of a layout with their heights, from the bottom to the top.
async fn describe_stack(State(state): Shared, Query(query): Query<DocumentQuery>) -> Response {
    json_response(blocking(move || Ok(state.layouts.open(&query.id)?.stack_info())).await)
}

fn draw(state: &AppState, req: &Viewport3dRequest) -> Result<RenderedFrame, CoreError> {
    let document = state.layouts.open(&req.document_id)?;
    render_layout_3d(state.renderer.as_ref(), &document, req)
}

/// The pixels of a view as RGBA8.
async fn render_frame_3d(State(state): Shared, Json(req): Json<Viewport3dRequest>) -> Response {
    match blocking(move || draw(&state, &req)).await {
        Ok(mut frame) => {
            let rgba = std::mem::take(&mut frame.rgba);
            frame_response(&frame, "application/octet-stream", rgba)
        }
        Err(e) => core_error_response(e),
    }
}

/// The same view as a picture to save, always in full detail.
async fn render_png_3d(State(state): Shared, Json(mut req): Json<Viewport3dRequest>) -> Response {
    req.interactive = false;
    let rendered = blocking(move || {
        let frame = draw(&state, &req)?;
        let picture = encode_png(&frame)?;
        Ok((frame, picture))
    });
    match rendered.await {
        Ok((frame, picture)) => frame_response(&frame, "image/png", picture),
        Err(e) => core_error_response(e),
    }
}

async fn pick_3d(State(state): Shared, Json(req): Json<Pick3dRequest>) -> Response {
    let work = move || {
        let root = state.projects.workspace_root();
        pick_layout_3d(&root, &state.layouts, &req)
    };
    json_response(blocking(work).await)
}

async fn analyze_via_pillars(State(state): Shared, Json(req): Json<ViaPillarRequest>) -> Response {
    let work = move || {
        let document = state.layouts.open(&req.document_id)?;
        document.analyze_via_pillars(&req)
    };
    json_response(blocking(work).await)
}
