//! OpenHIGHWAY Axum HTTP/WebSocket + Binary Layout Frame Server.
//!
//! Enables dual-mode deployment:
//! - Local browser development for GPT's React UI against live Rust backends
//! - Headless remote Linux server hosting when desktop Tauri mode is not used

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use bytes::Bytes;
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{FlowBackend, HardwareProfile, ProjectManifest, ViewportRequest};
use openhighway_hw_probe::{probe_hardware, DevicePreference};
use openhighway_renderer::{select_render_backend, RenderBackend};
use openhighway_viz_core::LayoutDocument;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

struct AppState {
    hardware: HardwareProfile,
    backends: HashMap<String, Arc<dyn FlowBackend>>,
    renderer: Box<dyn RenderBackend>,
    demo_layout: LayoutDocument,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();

    let hardware = probe_hardware(DevicePreference::Auto);
    let renderer = select_render_backend(&hardware);

    let mut backends: HashMap<String, Arc<dyn FlowBackend>> = HashMap::new();
    let registered: Vec<Arc<dyn FlowBackend>> = vec![
        Arc::new(OrfsBackend::new()),
        Arc::new(LibreLaneBackend::new()),
        Arc::new(SpiceBackend::new()),
    ];
    for b in registered {
        backends.insert(b.info().id, b);
    }

    let state = Arc::new(AppState {
        hardware,
        backends,
        renderer,
        demo_layout: LayoutDocument::synthetic_demo(),
    });

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/hw", get(get_hw))
        .route("/api/backends", get(list_backends))
        .route("/api/schema/{backend_id}", get(get_schema))
        .route("/api/config/preview", post(preview_config))
        .route("/api/flow/plan", post(plan_flow))
        .route("/api/viz/frame", post(render_frame))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], 7420));
    tracing::info!("OpenHIGHWAY server listening on http://{}", addr);
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

async fn health() -> &'static str {
    "ok"
}

async fn get_hw(State(state): State<Arc<AppState>>) -> Json<HardwareProfile> {
    Json(state.hardware.clone())
}

async fn list_backends(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut infos: Vec<_> = state.backends.values().map(|b| b.info()).collect();
    infos.sort_by(|a, b| a.id.cmp(&b.id));
    Json(infos)
}

async fn get_schema(
    State(state): State<Arc<AppState>>,
    Path(backend_id): Path<String>,
) -> impl IntoResponse {
    match state.backends.get(&backend_id) {
        Some(b) => (StatusCode::OK, Json(serde_json::to_value(b.config_schema()).unwrap())),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("unknown backend '{}'", backend_id) })),
        ),
    }
}

async fn preview_config(
    State(state): State<Arc<AppState>>,
    Json(project): Json<ProjectManifest>,
) -> impl IntoResponse {
    match state.backends.get(&project.backend_id) {
        Some(b) => match b.generate_config(&project) {
            Ok(bundle) => (StatusCode::OK, Json(serde_json::to_value(bundle).unwrap())),
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            ),
        },
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("unknown backend '{}'", project.backend_id) })),
        ),
    }
}

async fn plan_flow(
    State(state): State<Arc<AppState>>,
    Json(project): Json<ProjectManifest>,
) -> impl IntoResponse {
    match state.backends.get(&project.backend_id) {
        Some(b) => match b.build_flow_graph(&project) {
            Ok(graph) => (StatusCode::OK, Json(serde_json::to_value(graph).unwrap())),
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            ),
        },
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("unknown backend '{}'", project.backend_id) })),
        ),
    }
}

/// Binary RGBA8 layout frame endpoint — zero JSON polygon overhead.
async fn render_frame(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ViewportRequest>,
) -> impl IntoResponse {
    let scene = state.demo_layout.extract_scene(&req);
    match state.renderer.render(&scene) {
        Ok(frame) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            headers.insert(
                "x-frame-width",
                HeaderValue::from_str(&frame.width_px.to_string()).unwrap(),
            );
            headers.insert(
                "x-frame-height",
                HeaderValue::from_str(&frame.height_px.to_string()).unwrap(),
            );
            headers.insert(
                "x-render-backend",
                HeaderValue::from_static(frame.backend_name),
            );
            headers.insert(
                "x-rendered-primitives",
                HeaderValue::from_str(&frame.rendered_primitives.to_string()).unwrap(),
            );
            (StatusCode::OK, headers, Bytes::from(frame.rgba)).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
