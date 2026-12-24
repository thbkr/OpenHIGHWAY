//! Tauri v2 desktop shell bridging OpenHIGHWAY Rust crates to the React/TS UI.
//!
//! Notice how thin this file stays: all business logic lives in `crates/*`, and large
//! layout frames cross IPC as raw binary RGBA buffers (`tauri::ipc::Response`) — never JSON.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{
    BackendInfo, ConfigSchema, FlowGraph, GeneratedConfigBundle, HardwareProfile, ProjectManifest,
    ViewportRequest,
};
use openhighway_executor::RunManager;
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_renderer::{RenderBackend, select_render_backend};
use openhighway_viz_core::{LayoutInfo, LayoutStore};
use openhighway_waveform::WaveformStore;
use openhighway_workspace::{ProjectScope, ProjectStore};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{App, Emitter, Manager, RunEvent, State, WebviewWindow, async_runtime::JoinHandle};

mod analysis;
mod launch;
mod rtl;
mod v033;
mod v034;
mod workspace;

use launch::LaunchProject;

/// Tauri event carrying every `AppEvent`, the counterpart of the server's `/api/events`.
const APP_EVENT: &str = "app-event";
/// Tells the UI that there is a new project file to fetch with `take_launch_project`.
#[cfg(target_os = "macos")]
const LAUNCH_PROJECT_EVENT: &str = "launch-project";

struct DesktopState {
    hardware: HardwareProfile,
    renderer: Box<dyn RenderBackend>,
    layouts: LayoutStore,
    waveforms: WaveformStore,
    runs: RunManager,
    projects: ProjectStore,
    event_forwarder: Mutex<Option<JoinHandle<()>>>,
}

impl DesktopState {
    fn new(
        hardware: HardwareProfile,
        renderer: Box<dyn RenderBackend>,
        workspace: PathBuf,
        recent_projects: PathBuf,
    ) -> Self {
        Self {
            hardware,
            renderer,
            layouts: LayoutStore::new(workspace.clone()),
            waveforms: WaveformStore::new(workspace.clone()),
            runs: RunManager::new(
                workspace.clone(),
                [
                    Arc::new(OrfsBackend::new()) as _,
                    Arc::new(LibreLaneBackend::new()) as _,
                    Arc::new(SpiceBackend::new()) as _,
                ],
            ),
            projects: ProjectStore::new(workspace, ProjectScope::AnyLocation, recent_projects),
            event_forwarder: Mutex::new(None),
        }
    }
}

#[tauri::command]
fn probe_hw(state: State<'_, DesktopState>) -> HardwareProfile {
    state.hardware.clone()
}

#[tauri::command]
fn list_backends(state: State<'_, DesktopState>) -> Vec<BackendInfo> {
    state.runs.backends().map(|b| b.info()).collect()
}

#[tauri::command]
fn get_config_schema(
    state: State<'_, DesktopState>,
    backend_id: String,
) -> Result<ConfigSchema, String> {
    state
        .runs
        .backend(&backend_id)
        .map(|b| b.config_schema())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn preview_generated_config(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
) -> Result<GeneratedConfigBundle, String> {
    state
        .runs
        .backend(&project.backend_id)
        .and_then(|b| b.generate_config(&project))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn plan_flow(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
) -> Result<FlowGraph, String> {
    state
        .runs
        .backend(&project.backend_id)
        .and_then(|b| b.build_flow_graph(&project))
        .map_err(|e| e.to_string())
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
    let document = state
        .layouts
        .open(&document_id)
        .map_err(|e| e.to_string())?;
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

/// `OPENHIGHWAY_WORKSPACE`, or the directory the application was started in if somebody chose it,
/// or a directory of its own among the user's documents. Opening a project may change it.
fn initial_workspace(app: &App) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(dir) = std::env::var_os("OPENHIGHWAY_WORKSPACE") {
        return Ok(dir.into());
    }
    let home = app.path().home_dir().ok();
    let executable = std::env::current_exe().ok();
    let installed_in = executable.as_deref().and_then(|e| e.parent());
    let chosen = launch::start_dir()
        .filter(|dir| launch::is_chosen_workspace(dir, home.as_deref(), installed_in));
    if let Some(dir) = chosen {
        return Ok(dir);
    }
    // Without a desktop environment there may be no directory for documents.
    let documents = app.path().document_dir().ok().or(home);
    let dir = documents
        .ok_or("the home directory is unknown; set OPENHIGHWAY_WORKSPACE")?
        .join("OpenHIGHWAY");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let hardware = probe_hardware(DevicePreference::Auto);
    let renderer = select_render_backend(&hardware);
    let workspace = initial_workspace(app)?;
    let recent_projects = app.path().app_config_dir()?.join("recent.json");

    let start_dir = launch::start_dir();
    if let Some(file) = launch::project_argument(std::env::args_os().skip(1), start_dir.as_deref())
    {
        app.state::<LaunchProject>().set(file);
    }

    app.manage(DesktopState::new(
        hardware,
        renderer,
        workspace,
        recent_projects,
    ));
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // Not part of the other state: macOS may name a file before `setup` is called.
        .manage(LaunchProject::default())
        .setup(setup)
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
            workspace::open_project,
            workspace::save_project,
            workspace::save_project_as,
            workspace::list_recent_projects,
            workspace::take_launch_project,
            workspace::list_runs,
            workspace::list_checkpoints,
            workspace::list_workspace_tree,
            workspace::read_workspace_file,
            workspace::write_workspace_file,
            workspace::create_workspace_dir,
            workspace::rename_workspace_entry,
            workspace::delete_workspace_entry,
            workspace::run_doctor,
            workspace::list_templates,
            workspace::create_from_template,
            workspace::open_external_viewer,
            analysis::list_waveforms,
            analysis::describe_waveform,
            analysis::query_waveform,
            analysis::run_rtl_sim,
            analysis::run_sweep,
            analysis::cancel_sweep,
            analysis::list_sweeps,
            analysis::analyze_diagnostics,
            rtl::get_design_report,
            rtl::scan_rtl_project,
            rtl::import_filelist,
            rtl::import_files_to_workspace,
            rtl::preflight_project,
            rtl::clean_project_work,
            rtl::reveal_in_file_manager,
            v033::create_project,
            v033::get_run_logs,
            v033::inspect_testbenches,
            v033::get_netlist_summary,
            v033::extract_odb_def,
            v034::cancel_rtl_sim,
            v034::find_waveform_edge,
            v034::lint_rtl_project,
            v034::run_post_lvs,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenHIGHWAY desktop")
        .run(|app, event| match event {
            RunEvent::Exit => {
                // EDA tools run in process groups and containers of their own and would
                // otherwise outlive the application.
                tauri::async_runtime::block_on(app.state::<DesktopState>().runs.shutdown());
            }
            // Double-clicked files arrive this way, also while the application is running.
            #[cfg(target_os = "macos")]
            RunEvent::Opened { urls } => {
                if let Some(file) = urls.iter().find_map(launch::project_of_url) {
                    app.state::<LaunchProject>().set(file);
                    let _ = app.emit(LAUNCH_PROJECT_EVENT, ());
                }
            }
            _ => {}
        });
}
