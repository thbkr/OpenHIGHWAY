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
use openhighway_hw_probe::{probe_hardware, DevicePreference};
use openhighway_renderer::{select_render_backend, RenderBackend};
use openhighway_viz_core::LayoutDocument;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::State;

struct DesktopState {
    hardware: HardwareProfile,
    backends: HashMap<String, Arc<dyn FlowBackend>>,
    renderer: Box<dyn RenderBackend>,
    demo_layout: LayoutDocument,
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

/// Binary RGBA8 layout frame command — zero JSON polygon overhead.
#[tauri::command]
fn render_layout_frame(
    state: State<'_, DesktopState>,
    req: ViewportRequest,
) -> Result<tauri::ipc::Response, String> {
    let scene = state.demo_layout.extract_scene(&req);
    let frame = state
        .renderer
        .render(&scene)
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

    let state = DesktopState {
        hardware,
        backends,
        renderer,
        demo_layout: LayoutDocument::synthetic_demo(),
    };

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            probe_hw,
            list_backends,
            get_config_schema,
            preview_generated_config,
            plan_flow,
            render_layout_frame,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenHIGHWAY desktop");
}
