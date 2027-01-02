//! OpenHIGHWAY Axum HTTP/WebSocket + Binary Layout Frame Server.
//!
//! Enables dual-mode deployment:
//! - Local browser development for GPT's React UI against live Rust backends
//! - Headless remote Linux server hosting when desktop Tauri mode is not used

use axum::{
    Json, Router,
    extract::{
        Path, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderName, HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::Bytes;
use clap::Parser;
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{
    CoreError, FlowResumeOptions, HardwareProfile, ProjectManifest, ViewportRequest,
};
use openhighway_executor::{EventStream, ExecutableBackend, RunManager, default_workspace_root};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_renderer::{RenderBackend, RenderedFrame, select_render_backend};
use openhighway_viz_core::LayoutStore;
use openhighway_waveform::WaveformStore;
use openhighway_workspace::{ProjectScope, ProjectStore};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

mod analysis;
mod rtl;
mod v033;
mod v034;
mod v040;
mod v050;
mod v051;
mod v060;
mod v070;
mod v080;
mod v090;
mod v092;
mod v110;
mod v120;
mod workspace;

struct AppState {
    hardware: HardwareProfile,
    renderer: Box<dyn RenderBackend>,
    layouts: Arc<LayoutStore>,
    waveforms: WaveformStore,
    runs: RunManager,
    projects: ProjectStore,
}

impl AppState {
    fn new(
        hardware: HardwareProfile,
        workspace: PathBuf,
        backends: impl IntoIterator<Item = Arc<dyn ExecutableBackend>>,
    ) -> Self {
        let recent = workspace.join(".openhighway-work/recent.json");
        Self {
            renderer: select_render_backend(&hardware),
            hardware,
            layouts: Arc::new(LayoutStore::new(workspace.clone())),
            waveforms: WaveformStore::new(workspace.clone()),
            projects: ProjectStore::new(workspace.clone(), ProjectScope::Workspace, recent),
            runs: RunManager::new(workspace, backends),
        }
    }
}

/// Serves the OpenHIGHWAY API to browsers on this computer, at http://127.0.0.1:7420
#[derive(Parser)]
#[command(name = "openhighway-server", version, after_help = ENVIRONMENT)]
struct Cli {}

const ENVIRONMENT: &str = "\
Environment variables:
  OPENHIGHWAY_WORKSPACE  Folder with the projects [default: the current directory]
  RUST_LOG               What to log, for instance info [default: error]";

const PORT: u16 = 7420;

/// Another program may be using the port, which people have to know to do something about it.
async fn listen(addr: SocketAddr) -> Result<TcpListener, String> {
    TcpListener::bind(addr).await.map_err(|e| match e.kind() {
        ErrorKind::AddrInUse => format!(
            "port {} is already in use. If OpenHIGHWAY is running already, http://{addr}/api/health answers with 'ok', and there is no need for a second server. Otherwise, stop the program that uses the port and try again",
            addr.port()
        ),
        _ => format!("cannot listen on {addr}: {e}"),
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    Cli::parse();
    tracing_subscriber::fmt::init();

    // First, so that a second server leaves alone what the first one works with.
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    let listener = match listen(addr).await {
        Ok(listener) => listener,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::FAILURE;
        }
    };
    let hardware = probe_hardware(DevicePreference::Auto);
    let workspace = default_workspace_root().expect("current directory is accessible");
    tracing::info!("workspace: {}", workspace.display());
    let state = Arc::new(AppState::new(hardware, workspace, flow_backends()));
    state.runs.watch_workspace();

    let app = router(Arc::clone(&state));
    tracing::info!("OpenHIGHWAY server listening on http://{}", addr);
    // Not before, because another server may still be using the port.
    tokio::spawn(remove_orphaned_containers());
    tokio::select! {
        result = axum::serve(listener, app).into_future() => result.unwrap(),
        _ = shutdown_signal() => {
            // EDA tools run in process groups and containers of their own, so they would
            // outlive the server if they were not stopped explicitly.
            tracing::info!("shutting down, stopping active runs");
            state.runs.shutdown().await;
        }
    }
    ExitCode::SUCCESS
}

/// Stops what a server or application that was killed has left running.
async fn remove_orphaned_containers() {
    match openhighway_executor::remove_orphaned_containers().await {
        Ok(0) => {}
        Ok(count) => tracing::info!("containers of crashed applications removed: {count}"),
        // Docker is optional.
        Err(e) => tracing::debug!("no search for containers of earlier applications: {e}"),
    }
}

async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = interrupt => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    interrupt.await;
}

fn router(state: Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _| is_local_origin(origin)))
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers(Any);

    Router::new()
        .route("/api/health", get(health))
        .route("/api/hw", get(get_hw))
        .route("/api/backends", get(list_backends))
        .route("/api/schema/{backend_id}", get(get_schema))
        .route("/api/config/preview", post(preview_config))
        .route("/api/flow/plan", post(plan_flow))
        .route("/api/flow/run", post(run_flow))
        .route("/api/flow/cancel", post(cancel_run))
        .route("/api/events", get(events))
        .route("/api/viz/document", get(describe_document))
        .route("/api/viz/frame", post(render_frame))
        .merge(workspace::routes())
        .merge(analysis::routes())
        .merge(rtl::routes())
        .merge(v033::routes())
        .merge(v034::routes())
        .merge(v040::routes())
        .merge(v050::routes())
        .merge(v051::routes())
        .merge(v090::routes())
        .merge(v092::routes())
        .merge(v060::routes())
        .merge(v070::routes())
        .merge(v080::routes())
        .merge(v110::routes())
        .merge(v120::routes())
        .layer(middleware::map_response(rejections_as_json))
        .layer(cors)
        .layer(middleware::from_fn(reject_foreign_origins))
        .with_state(state)
}

/// Whether a browser page with this origin is served from this machine (or is the Tauri shell).
fn is_local_origin(origin: &HeaderValue) -> bool {
    let Some(uri) = origin.to_str().ok().and_then(|o| o.parse::<Uri>().ok()) else {
        return false;
    };
    matches!(
        uri.host(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "tauri.localhost")
    )
}

/// This API starts processes, so a random website open in the user's browser must not reach it.
/// CORS alone does not cover WebSockets or DNS rebinding; browsers send `Origin` in both cases.
async fn reject_foreign_origins(request: Request, next: Next) -> Response {
    match request.headers().get(header::ORIGIN) {
        Some(origin) if !is_local_origin(origin) => {
            error_response(StatusCode::FORBIDDEN, "origin not allowed")
        }
        _ => next.run(request).await,
    }
}

/// Requests that do not fit a route, for example because a field of the body is missing, are answered by axum
/// itself, with plain text. Clients get the same JSON as for all other errors.
async fn rejections_as_json(response: Response) -> Response {
    /// A rejection is a sentence.
    const MAX_BYTES: usize = 64 * 1024;
    let content_type = response.headers().get(header::CONTENT_TYPE);
    let is_text = content_type.is_some_and(|t| t.as_bytes().starts_with(b"text/plain"));
    if !response.status().is_client_error() || !is_text {
        return response;
    }
    let (parts, body) = response.into_parts();
    let text = axum::body::to_bytes(body, MAX_BYTES).await;
    let text = text.unwrap_or_default();
    let mut explained = error_response(parts.status, String::from_utf8_lossy(&text));
    // Such as `Allow`. The type and the length are those of the new body.
    for (name, value) in &parts.headers {
        if ![header::CONTENT_TYPE, header::CONTENT_LENGTH].contains(name) {
            explained.headers_mut().insert(name, value.clone());
        }
    }
    explained
}

fn error_response(status: StatusCode, message: impl std::fmt::Display) -> Response {
    let body = serde_json::json!({ "error": message.to_string() });
    (status, Json(body)).into_response()
}

fn core_error_response(error: CoreError) -> Response {
    let status = match &error {
        CoreError::NotFound(_) => StatusCode::NOT_FOUND,
        CoreError::Conflict(_) => StatusCode::CONFLICT,
        // Also what a symlink leading out of the workspace results in.
        CoreError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            StatusCode::FORBIDDEN
        }
        CoreError::Runtime(_) | CoreError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    error_response(status, error)
}

/// Same fields as `AppCommand::RunFlow`.
#[derive(Deserialize)]
struct RunFlowRequest {
    project: ProjectManifest,
    #[serde(default)]
    target_node_id: Option<String>,
    #[serde(flatten)]
    resume: FlowResumeOptions,
}

/// Same fields as `AppCommand::CancelRun`.
#[derive(Deserialize)]
struct CancelRunRequest {
    run_id: String,
}

/// Starts a run and returns its id at once. Progress is reported on `/api/events`.
async fn run_flow(State(state): State<Arc<AppState>>, Json(req): Json<RunFlowRequest>) -> Response {
    let started = state
        .runs
        .resume_run(req.project, req.target_node_id, req.resume);
    match started {
        Ok(run_id) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "run_id": run_id })),
        )
            .into_response(),
        Err(e) => core_error_response(e),
    }
}

/// Requests cancellation. `run_finished` on `/api/events` tells when everything has stopped. A run that has just
/// ended by itself is no error: there is nothing left to cancel then.
async fn cancel_run(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CancelRunRequest>,
) -> Response {
    let cancelled = state.runs.cancel_run(&req.run_id);
    let status = match cancelled {
        true => StatusCode::ACCEPTED,
        false => StatusCode::OK,
    };
    let answer = serde_json::json!({ "run_id": req.run_id, "cancelled": cancelled });
    (status, Json(answer)).into_response()
}

/// WebSocket sending one JSON `AppEvent` per text message.
async fn events(State(state): State<Arc<AppState>>, upgrade: WebSocketUpgrade) -> Response {
    // Subscribed before the handshake completes: a client that connects first and then starts a
    // run cannot miss its first events.
    let stream = state.runs.subscribe();
    upgrade.on_upgrade(move |socket| forward_events(socket, stream))
}

async fn forward_events(mut socket: WebSocket, mut stream: EventStream) {
    loop {
        tokio::select! {
            event = stream.next() => {
                let Some(event) = event else { break };
                let json = match serde_json::to_string(&event) {
                    Ok(json) => json,
                    Err(e) => {
                        tracing::error!("cannot serialize event: {e}");
                        continue;
                    }
                };
                if socket.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
            // Nothing is expected from the client, but reading notices when it disconnects.
            message = socket.recv() => {
                if !matches!(message, Some(Ok(_))) {
                    break;
                }
            }
        }
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn get_hw(State(state): State<Arc<AppState>>) -> Json<HardwareProfile> {
    Json(state.hardware.clone())
}

fn flow_backends() -> [Arc<dyn ExecutableBackend>; 3] {
    [
        Arc::new(OrfsBackend::new()),
        Arc::new(LibreLaneBackend::new()),
        Arc::new(SpiceBackend::new()),
    ]
}

async fn list_backends(State(state): State<Arc<AppState>>) -> Response {
    let infos: Vec<_> = state.runs.backends().map(|b| b.info()).collect();
    Json(infos).into_response()
}

fn json_response(result: Result<impl Serialize, CoreError>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(e) => core_error_response(e),
    }
}

async fn get_schema(
    State(state): State<Arc<AppState>>,
    Path(backend_id): Path<String>,
) -> Response {
    json_response(state.runs.backend(&backend_id).map(|b| b.config_schema()))
}

async fn preview_config(
    State(state): State<Arc<AppState>>,
    Json(project): Json<ProjectManifest>,
) -> Response {
    let backend = state.runs.backend(&project.backend_id);
    json_response(backend.and_then(|b| b.generate_config(&project)))
}

async fn plan_flow(
    State(state): State<Arc<AppState>>,
    Json(project): Json<ProjectManifest>,
) -> Response {
    json_response(state.runs.plan_flow(project).await)
}

/// Binary RGBA8 layout frame endpoint — zero JSON polygon overhead.
async fn render_frame(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ViewportRequest>,
) -> Response {
    let rendered = blocking(move || {
        let document = state.layouts.open(&req.document_id)?;
        state.renderer.render(&document.extract_scene(&req)?)
    });
    match rendered.await {
        Ok(mut frame) => {
            let rgba = std::mem::take(&mut frame.rgba);
            frame_response(&frame, "application/octet-stream", rgba)
        }
        Err(e) => core_error_response(e),
    }
}

/// An answer with a picture of any format, and headers that tell its size and how it was made.
fn frame_response(frame: &RenderedFrame, content_type: &'static str, body: Vec<u8>) -> Response {
    let number = |n: usize| HeaderValue::from(n as u64);
    let headers = [
        (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
        (
            HeaderName::from_static("x-frame-width"),
            number(frame.width_px as usize),
        ),
        (
            HeaderName::from_static("x-frame-height"),
            number(frame.height_px as usize),
        ),
        (
            HeaderName::from_static("x-render-backend"),
            HeaderValue::from_static(frame.backend_name),
        ),
        (
            HeaderName::from_static("x-rendered-primitives"),
            number(frame.rendered_primitives),
        ),
    ];
    (StatusCode::OK, headers, Bytes::from(body)).into_response()
}

#[derive(Deserialize)]
struct DocumentQuery {
    id: String,
}

/// Bounds and layers of a layout, for the initial view and the layer list.
async fn describe_document(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DocumentQuery>,
) -> Response {
    json_response(blocking(move || Ok(state.layouts.open(&query.id)?.info())).await)
}

/// Loading and rendering layouts takes long enough to hold up other requests.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CoreError> + Send + 'static,
) -> Result<T, CoreError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
}

#[cfg(test)]
mod tests;
