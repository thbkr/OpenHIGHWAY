//! Tauri v2 desktop shell bridging OpenHIGHWAY Rust crates to the React/TS UI.
//!
//! Notice how thin this file stays: all business logic lives in `crates/*`, and large
//! layout frames cross IPC as raw binary RGBA buffers (`tauri::ipc::Response`) — never JSON.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_backend_spice::SpiceBackend;
use openhighway_core::{
    BackendInfo, ConfigSchema, FlowGraph, FlowResumeOptions, GeneratedConfigBundle,
    HardwareProfile, ProjectManifest, ViewportRequest,
};
use openhighway_executor::{EventStream, RunManager};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_renderer::{RenderBackend, select_render_backend};
use openhighway_viz_core::{LayoutInfo, LayoutStore};
use openhighway_waveform::WaveformStore;
use openhighway_workspace::{ProjectScope, ProjectStore};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, Runtime, State};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

mod analysis;
mod launch;
mod native;
mod quit;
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
mod v100;
mod v110;
mod v120;
mod window_state;
mod windows;
mod workspace;

use launch::LaunchProject;
use quit::QuitGate;
use window_state::{MainWindow, WindowState};
use windows::Opening;

/// Tauri events carrying every `AppEvent`, the counterpart of the server's `/api/events`. Both are
/// the same: the first one is what the UI has always used, the second one is the name in
/// `docs/V035_CONTRACT.md`. A window only gets those that it listens to.
const APP_EVENTS: [&str; 2] = ["app-event", "openhighway://event"];
/// Tells the UI that there is a new project file to fetch with `take_launch_project`.
#[cfg(target_os = "macos")]
const LAUNCH_PROJECT_EVENT: &str = "launch-project";

struct DesktopState {
    hardware: HardwareProfile,
    renderer: Box<dyn RenderBackend>,
    layouts: Arc<LayoutStore>,
    waveforms: WaveformStore,
    runs: RunManager,
    projects: ProjectStore,
    /// Asks the task that sends events to the windows to describe the current state again. None
    /// until the first window subscribes.
    event_replay: Mutex<Option<UnboundedSender<()>>>,
    quit: QuitGate,
    /// Why the workspace is not where the user expects it. None if it is.
    startup_warning: Option<String>,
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
            layouts: Arc::new(LayoutStore::new(workspace.clone())),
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
            event_replay: Mutex::new(None),
            quit: QuitGate::default(),
            startup_warning: None,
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
async fn plan_flow(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
) -> Result<FlowGraph, String> {
    let plan = state.runs.plan_flow(project).await;
    plan.map_err(|e| e.to_string())
}

/// Starts a run and returns its id at once. Progress is reported through [`APP_EVENTS`]. With `from_node_id`,
/// it starts there, with the results of an earlier run.
// Async, because starting a run needs the Tokio runtime that async commands are executed on.
#[tauri::command]
async fn run_flow(
    state: State<'_, DesktopState>,
    project: ProjectManifest,
    target_node_id: Option<String>,
    from_node_id: Option<String>,
    eco_tcl: Option<String>,
    eco_sdc_path: Option<String>,
) -> Result<String, String> {
    let resume = FlowResumeOptions {
        from_node_id,
        eco_tcl,
        eco_sdc_path,
    };
    state
        .runs
        .resume_run(project, target_node_id, resume)
        .map_err(|e| e.to_string())
}

/// Requests cancellation. A `run_finished` event tells when everything has stopped. A run that has just ended by
/// itself is no error: there is nothing left to cancel then.
#[tauri::command]
fn cancel_run(state: State<'_, DesktopState>, run_id: String) -> serde_json::Value {
    let cancelled = state.runs.cancel_run(&run_id);
    serde_json::json!({ "run_id": run_id, "cancelled": cancelled })
}

/// Starts sending events to all windows, beginning with the runs in progress.
///
/// The UI calls this once its listener is registered, so nothing is emitted before anyone can
/// hear it. Every other window does the same, and so does a page that is loaded again. The runs in
/// progress are then sent once more. All windows get them, because Tauri has no events for a single
/// one: the `listen` of its JavaScript API also hears what is meant for others. For the same reason,
/// one task sends the events for all of them. With one per window, each would get everything twice.
// Async, because it needs the Tokio runtime.
#[tauri::command]
async fn subscribe_events<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, DesktopState>,
) -> Result<(), String> {
    let mut replay = state.event_replay.lock().unwrap_or_else(|e| e.into_inner());
    if !replay.as_ref().is_some_and(|tx| tx.send(()).is_ok()) {
        let (tx, rx) = unbounded_channel();
        *replay = Some(tx);
        tauri::async_runtime::spawn(forward_events(app, state.runs.subscribe(), rx));
    }
    Ok(())
}

async fn forward_events<R: Runtime>(
    app: AppHandle<R>,
    mut events: EventStream,
    mut replay: UnboundedReceiver<()>,
) {
    loop {
        let event = tokio::select! {
            Some(()) = replay.recv() => {
                events.replay();
                continue;
            }
            event = events.next() => event,
        };
        let Some(event) = event else { break };
        let Ok(payload) = serde_json::to_string(&event) else {
            continue;
        };
        for name in APP_EVENTS {
            // Fails for a window that is being closed, which is no reason to stop.
            let _ = app.emit_str(name, payload.clone());
        }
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
/// or a directory of its own among the user's documents, or wherever else it may write, with a warning then. Opening
/// a project may change it.
fn initial_workspace(app: &App) -> (PathBuf, Option<String>) {
    if let Some(dir) = std::env::var_os("OPENHIGHWAY_WORKSPACE") {
        return (dir.into(), None);
    }
    let home = app.path().home_dir().ok();
    let executable = std::env::current_exe().ok();
    let installed_in = executable.as_deref().and_then(|e| e.parent());
    let chosen = launch::start_dir()
        .filter(|dir| launch::is_chosen_workspace(dir, home.as_deref(), installed_in));
    if let Some(dir) = chosen {
        return (dir, None);
    }
    launch::default_workspace(
        // Without a desktop environment there may be no directory for documents.
        app.path().document_dir().ok().or(home),
        app.path().app_data_dir().ok(),
        std::env::temp_dir(),
    )
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    prepare_main_window(app);
    let hardware = probe_hardware(DevicePreference::Auto);
    let renderer = select_render_backend(&hardware);
    let (workspace, startup_warning) = initial_workspace(app);
    if let Some(warning) = &startup_warning {
        eprintln!("warning: {warning}");
    }
    // Unknown without a home directory.
    let config = app.path().app_config_dir();
    let recent_projects = config
        .unwrap_or_else(|_| workspace.clone())
        .join("recent.json");

    let start_dir = launch::start_dir();
    if let Some(file) = launch::project_argument(std::env::args_os().skip(1), start_dir.as_deref())
    {
        app.state::<LaunchProject>().set(file);
    }

    let mut state = DesktopState::new(hardware, renderer, workspace, recent_projects);
    state.startup_warning = startup_warning;
    app.manage(state);
    app.state::<DesktopState>().runs.watch_workspace();
    tauri::async_runtime::spawn(remove_orphaned_containers());
    #[cfg(target_os = "macos")]
    quit::terminate::guard(app.handle());
    Ok(())
}

/// `tauri.conf.json` has created it already. It gets the size that it had when the application was last used.
fn prepare_main_window(app: &App) {
    let Some(window) = app.get_webview_window(windows::MAIN_WINDOW) else {
        return;
    };
    native::disable_browser_menu(&window);
    let configured = app.config().app.windows.iter();
    let mut configured = configured.filter(|config| config.label == windows::MAIN_WINDOW);
    let Some(config) = configured.next() else {
        return;
    };
    // Unknown without a home directory.
    let config_dir = app.path().app_config_dir().ok();
    let restored = config_dir.and_then(|dir| {
        let main = app.state::<MainWindow>();
        main.restore(&dir, (config.width, config.height))
    });
    let min_size = (config.min_width, config.min_height);
    let min_size = (min_size.0.unwrap_or(0.0), min_size.1.unwrap_or(0.0));
    native::fit_on_screen(&window, min_size, restored.as_ref().map(WindowState::size));
    if restored.is_some_and(|state| state.maximized) {
        // It is still usable if that fails.
        let _ = window.maximize();
    }
}

/// Stops what an application that was killed has left running.
async fn remove_orphaned_containers() {
    // Fails without Docker, which is optional.
    if let Ok(count @ 1..) = openhighway_executor::remove_orphaned_containers().await {
        eprintln!("containers of crashed applications removed: {count}");
    }
}

fn main() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(quit::menu).on_menu_event(quit::on_menu_event);
    builder
        .plugin(tauri_plugin_dialog::init())
        // Not part of the other state: macOS may name a file before `setup` is called.
        .manage(LaunchProject::default())
        .manage(Opening::default())
        .manage(MainWindow::default())
        .setup(setup)
        .on_window_event(windows::close_panels_with_main_window)
        .on_window_event(window_state::follow_main_window)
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
            workspace::get_startup_warning,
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
            rtl::fingerprint_project,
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
            v034::get_post_lvs,
            v034::cancel_post_lvs,
            v040::inspect_macro_lef,
            v040::validate_floorplan,
            v040::generate_starter_sdc,
            v040::deep_scan_rtl,
            v040::check_external_viewers,
            v050::get_analog_op_report,
            v050::query_waveform_overlay,
            v050::start_monte_carlo,
            v050::cancel_monte_carlo,
            v050::list_monte_carlo_runs,
            v050::render_schematic_preview,
            v051::run_analog_verify,
            v051::get_analog_verify,
            v051::cancel_analog_verify,
            v051::extract_analog_pex,
            v051::get_analog_pex,
            v051::cancel_analog_pex,
            v051::package_analog_macro,
            v090::package_digital_macro,
            v092::run_dynamic_power,
            v092::get_dynamic_power,
            v092::cancel_dynamic_power,
            v060::run_formal_lec,
            v060::cancel_formal_lec,
            v060::start_rtl_regression,
            v060::cancel_rtl_regression,
            v060::list_rtl_regressions,
            v060::export_tapeout_package,
            v070::get_layout_overlays,
            v070::inspect_layout_point,
            v070::run_cdc_audit,
            v070::run_sdc_audit,
            v070::get_cdc_audit,
            v070::get_sdc_audit,
            v070::generate_trr_report,
            v080::run_mixed_signal_cosim,
            v080::get_mixed_signal_cosim,
            v080::cancel_mixed_signal_cosim,
            v080::generate_padring,
            v080::get_slurm_status,
            v080::cancel_slurm_job,
            v080::start_auto_tune,
            v080::cancel_auto_tune,
            v080::list_auto_tunes,
            v100::save_exported_text,
            v110::get_layout_stack,
            v110::render_layout_3d_frame,
            v110::pick_layout_3d,
            v110::analyze_via_pillars,
            v110::save_layout_3d_png,
            v120::get_path_schematics,
            v120::get_module_schematic,
            v120::diff_runs,
            quit::confirm_app_quit,
            windows::open_detached_window,
            windows::list_detached_windows,
            windows::close_detached_window,
            windows::set_window_title,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OpenHIGHWAY desktop")
        .run(|app, event| match event {
            RunEvent::ExitRequested { api, .. } => quit::on_exit_requested(app, &api),
            RunEvent::Exit => {
                window_state::save(app);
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
