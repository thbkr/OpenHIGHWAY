//! Tauri v2 desktop shell bridging OpenHIGHWAY Rust crates to the React/TS UI.
//!
//! Notice how thin this file stays: all business logic lives in `crates/*`, and large
//! layout frames cross IPC as raw binary RGBA buffers (`tauri::ipc::Response`) — never JSON.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{
    BackendInfo, ConfigSchema, FlowBackend, FlowGraph, GeneratedConfigBundle, HardwareProfile,
    ProjectManifest, ViewportRequest,
};
use openhighway_executor::{default_workspace_root, RunManager};
use openhighway_hw_probe::{probe_hardware, DevicePreference};
use openhighway_renderer::{select_render_backend, RenderBackend};
use openhighway_viz_core::{LayoutInfo, LayoutStore};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{async_runtime::JoinHandle, Emitter, Manager, RunEvent, State, WebviewWindow};

/// Tauri event carrying every `AppEvent`, the counterpart of the server's `/api/events`.
const APP_EVENT: &str = "app-event";

struct DesktopState {
    hardware: HardwareProfile,
    backends: HashMap<String, Arc<dyn FlowBackend>>,
    renderer: Box<dyn RenderBackend>,
    layouts: LayoutStore,
    runs: RunManager,
    event_forwarder: Mutex<Option<JoinHandle<()>>>,
}

#[tauri::command]
fn probe_hw(state: State<'_, DesktopState>) -> HardwareProfile {
    state.hardware.clone()
}

#[tauri::command]
fn list_backends(state: State<'_, DesktopState>) -> Vec<BackendInfo> {
    let mut infos: Vec<_> = state.backends.values().map(|b| b.info()).collect();
    infos.sort_by(|a, b| a.id.cmp(&b.id));
    infos
}

#[tauri::command]
fn get_config_schema(
    state: State<'_, DesktopState>,
    backend_id: String,
) -> Result<ConfigSchema, String> {
    state
        .backends
        .get(&backend_id)
        .map(|b| b.config_schema())
        .ok_or_else(|| format!("unknown backend '{}'", backend_id))
}

#[tauri::command]
fn preview_generated_config(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
) -> Result<GeneratedConfigBundle, String> {
    let backend = state
        .backends
        .get(&project.backend_id)
        .ok_or_else(|| format!("unknown backend '{}'", project.backend_id))?;
    backend.generate_config(&project).map_err(|e| e.to_string())
}

#[tauri::command]
fn plan_flow(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
) -> Result<FlowGraph, String> {
    let backend = state
        .backends
        .get(&project.backend_id)
        .ok_or_else(|| format!("unknown backend '{}'", project.backend_id))?;
    backend.build_flow_graph(&project).map_err(|e| e.to_string())
}

/// Starts a run and returns its id at once. Progress is reported through `app-event`.
// Async, because starting a run needs the Tokio runtime that async commands are executed on.
#[tauri::command]
async fn run_flow(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
    target_node_id: Option<String>,
) -> Result<String, String> {
    state
        .runs
        .start_run(project, target_node_id)
        .map_err(|e| e.to_string())
}

/// Requests cancellation. A `run_finished` event tells when everything has stopped.
#[tauri::command]
fn cancel_run(state: State<'_, DesktopState>, run_id: String) -> Result<(), String> {
    state.runs.cancel_run(&run_id).map_err(|e| e.to_string())
}

/// Starts sending `app-event`s to the calling window, beginning with the runs in progress.
///
/// The UI calls this once its listener is registered, so nothing is emitted before anyone can
/// hear it. Calling it again, e.g. after a page reload, replaces the previous subscription.
#[tauri::command]
fn subscribe_events(state: State<'_, DesktopState>, window: WebviewWindow) {
    let mut events = state.runs.subscribe();
    let forwarder = tauri::async_runtime::spawn(async move {
        while let Some(event) = events.next().await {
            if window.emit_to(window.label(), APP_EVENT, &event).is_err() {
                break;
            }
        }
    });
    let mut current = state
        .event_forwarder
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(previous) = current.replace(forwarder) {
        previous.abort();
    }
}

/// Bounds and layers of a layout, for the initial view and the layer list.
#[tauri::command(async)]
fn describe_layout(
    state: State<'_, DesktopState>,
    document_id: String,
) -> Result<LayoutInfo, String> {
    let document = state.layouts.open(&document_id).map_err(|e| e.to_string())?;
    Ok(document.info())
}

/// Binary RGBA8 layout frame command — zero JSON polygon overhead.
// `async` runs it on a worker thread: loading a large layout must not freeze the window.
#[tauri::command(async)]
fn render_layout_frame(
    state: State<'_, DesktopState>,
    req: ViewportRequest,
) -> Result<tauri::ipc::Response, String> {
    let frame = state
        .layouts
        .open(&req.document_id)
        .and_then(|document| state.renderer.render(&document.extract_scene(&req)?))
        .map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(frame.rgba))
}

fn main() {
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

    let workspace = default_workspace_root().expect("current directory is accessible");
    let state = DesktopState {
        hardware,
        backends,
        renderer,
        layouts: LayoutStore::new(workspace.clone()),
        runs: RunManager::new(workspace, [Arc::new(OrfsBackend::new()) as _]),
        event_forwarder: Mutex::new(None),
    };

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            probe_hw,
            list_backends,
            get_config_schema,
            preview_generated_config,
            plan_flow,
            run_flow,
            cancel_run,
            subscribe_events,
            describe_layout,
            render_layout_frame,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenHIGHWAY desktop")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // EDA tools run in process groups and containers of their own and would
                // otherwise outlive the application.
                tauri::async_runtime::block_on(app.state::<DesktopState>().runs.shutdown());
            }
        });
}
