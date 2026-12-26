//! Commands for projects, workspace files, templates, checkpoints and the Environment Doctor:
//! the counterparts of the server's HTTP endpoints. Contract: `docs/V02_CONTRACT.md`.
//!
//! They are `async`, so that slow disks and tools do not freeze the window.

use openhighway_core::{
    DoctorReport, ExecutionTargetConfig, ExternalViewerKind, OpenedProject, ProjectManifest,
    ProjectTemplateInfo, RecentProjectEntry, Result as CoreResult, RunRecord, SaveProjectResponse,
    StageCheckpoint, WorkspaceEntry, WorkspaceFileContent, WriteFileResponse,
};
use openhighway_workspace::{Workspace, load_runs, open_viewer, stage_checkpoints, templates};
use serde_json::{Value, json};
use tauri::ipc::{InvokeBody, Request};
use tauri::{Runtime, State, WebviewWindow};

use crate::DesktopState;
use crate::launch::LaunchProject;
use crate::windows::MAIN_WINDOW;

pub(crate) type Desktop<'a> = State<'a, DesktopState>;
pub(crate) type Answer<T> = Result<T, String>;

pub(crate) fn answer<T>(result: CoreResult<T>) -> Answer<T> {
    result.map_err(|e| e.to_string())
}

/// Newer commands take `project_id`, and older ones `projectId`. This is for those that accept both.
/// `name` is in snake case.
pub(crate) fn argument<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    let InvokeBody::Json(arguments) = request.body() else {
        return None;
    };
    let mut words = name.split('_');
    let mut camel_case = words.next().unwrap_or_default().to_string();
    for word in words {
        camel_case += &word[..1].to_ascii_uppercase();
        camel_case += &word[1..];
    }
    let argument = arguments.get(name).or_else(|| arguments.get(camel_case));
    argument?.as_str()
}

pub(crate) fn project_id<'a>(request: &'a Request) -> Answer<&'a str> {
    argument(request, "project_id").ok_or_else(|| "the argument project_id is missing".into())
}

impl DesktopState {
    pub(crate) fn workspace(&self) -> CoreResult<Workspace> {
        self.projects.workspace()
    }

    /// Opening a project may change the workspace, which everything else has to follow.
    pub(crate) fn entered(&self, opened: CoreResult<OpenedProject>) -> Answer<OpenedProject> {
        if opened.is_ok() {
            let root = self.projects.workspace_root();
            self.runs.set_workspace_root(root.clone());
            self.layouts.set_workspace_root(root.clone());
            self.waveforms.set_workspace_root(root);
        }
        answer(opened)
    }
}

#[tauri::command(async)]
pub fn open_project(state: Desktop, path: String) -> Answer<OpenedProject> {
    state.entered(state.projects.open(&path))
}

#[tauri::command(async)]
pub fn save_project(
    state: Desktop,
    path: String,
    project: ProjectManifest,
) -> Answer<SaveProjectResponse> {
    answer(state.projects.save(&path, project))
}

#[tauri::command(async)]
pub fn save_project_as(
    state: Desktop,
    path: String,
    project: ProjectManifest,
) -> Answer<SaveProjectResponse> {
    answer(state.projects.save_as(&path, project))
}

#[tauri::command(async)]
pub fn list_recent_projects(state: Desktop) -> Vec<RecentProjectEntry> {
    state.projects.recent()
}

/// The project file that the application was started with, or that the system asked it to open
/// since. The UI passes it to `open_project`. Every file is returned only once, and only to the
/// main window, so that a detached panel does not take it away.
#[tauri::command]
pub fn take_launch_project<R: Runtime>(
    window: WebviewWindow<R>,
    launch: State<LaunchProject>,
) -> Option<String> {
    (window.label() == MAIN_WINDOW)
        .then(|| launch.take())
        .flatten()
}

#[tauri::command(async)]
pub fn list_runs(state: Desktop, project_id: String) -> Answer<Vec<RunRecord>> {
    answer(load_runs(&state.projects.workspace_root(), &project_id))
}

#[tauri::command(async)]
pub fn list_checkpoints(state: Desktop, project_id: String) -> Answer<Vec<StageCheckpoint>> {
    let root = state.projects.workspace_root();
    answer(stage_checkpoints(&root, &project_id))
}

#[tauri::command(async)]
pub fn list_workspace_tree(state: Desktop, dir: Option<String>) -> Answer<Vec<WorkspaceEntry>> {
    let dir = dir.unwrap_or_default();
    answer(state.workspace().and_then(|w| w.tree(&dir)))
}

#[tauri::command(async)]
pub fn read_workspace_file(state: Desktop, path: String) -> Answer<WorkspaceFileContent> {
    answer(state.workspace().and_then(|w| w.read(&path)))
}

#[tauri::command(async)]
pub fn write_workspace_file(
    state: Desktop,
    path: String,
    content: String,
    create_dirs: Option<bool>,
) -> Answer<WriteFileResponse> {
    let create_dirs = create_dirs.unwrap_or(false);
    answer(
        state
            .workspace()
            .and_then(|w| w.write(&path, &content, create_dirs)),
    )
}

#[tauri::command(async)]
pub fn create_workspace_dir(state: Desktop, path: String) -> Answer<WorkspaceEntry> {
    answer(state.workspace().and_then(|w| w.create_dir(&path)))
}

#[tauri::command(async)]
pub fn rename_workspace_entry(state: Desktop, from: String, to: String) -> Answer<WorkspaceEntry> {
    answer(state.workspace().and_then(|w| w.rename(&from, &to)))
}

#[tauri::command(async)]
pub fn delete_workspace_entry(
    state: Desktop,
    path: String,
    recursive: Option<bool>,
) -> Answer<Value> {
    let recursive = recursive.unwrap_or(false);
    answer(state.workspace().and_then(|w| w.delete(&path, recursive)))?;
    Ok(json!({ "deleted": true }))
}

#[tauri::command]
pub async fn run_doctor(
    state: Desktop<'_>,
    target: ExecutionTargetConfig,
    backend_id: Option<String>,
) -> Answer<DoctorReport> {
    answer(state.runs.run_doctor(&target, backend_id.as_deref()).await)
}

#[tauri::command]
pub fn list_templates() -> Vec<ProjectTemplateInfo> {
    templates()
}

#[tauri::command(async)]
pub fn create_from_template(
    state: Desktop,
    template_id: String,
    destination_dir: String,
    project_name: String,
) -> Answer<OpenedProject> {
    let created =
        state
            .projects
            .create_from_template(&template_id, &destination_dir, &project_name);
    state.entered(created)
}

#[tauri::command(async)]
pub fn open_external_viewer(
    state: Desktop,
    viewer: ExternalViewerKind,
    artifact_path: String,
) -> Answer<Value> {
    let command = answer(
        state
            .workspace()
            .and_then(|w| open_viewer(&w, viewer, &artifact_path)),
    )?;
    Ok(json!({ "launched": true, "command": command }))
}
