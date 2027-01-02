//! Commands for projects, workspace files, templates, checkpoints and the Environment Doctor:
//! the counterparts of the server's HTTP endpoints. Contract: `docs/V02_CONTRACT.md`.
//!
//! They are `async`, so that slow disks and tools do not freeze the window.

use openhighway_core::{
    DoctorReport, ExecutionTargetConfig, ExternalViewerKind, ExternalViewerLaunchOptions,
    OpenedProject, ProjectManifest, ProjectTemplateInfo, RecentProjectEntry, Result as CoreResult,
    RunRecord, SaveProjectResponse, StageCheckpoint, WorkspaceEntry, WorkspaceFileContent,
    WriteFileResponse,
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
    value(request, name)?.as_str()
}

/// Like [`argument`], of any type but `null`.
fn value<'a>(request: &'a Request, name: &str) -> Option<&'a Value> {
    let InvokeBody::Json(arguments) = request.body() else {
        return None;
    };
    let mut words = name.split('_');
    let mut camel_case = words.next().unwrap_or_default().to_string();
    for word in words {
        camel_case += &word[..1].to_ascii_uppercase();
        camel_case += &word[1..];
    }
    let mut given = [name, &camel_case]
        .into_iter()
        .filter_map(|name| arguments.get(name));
    given.find(|value| !value.is_null())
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

/// With `expectedFileHash`, the file is only replaced if it is still the version with this `file_hash`.
#[tauri::command(async)]
pub fn save_project(
    state: Desktop,
    request: Request,
    path: String,
    project: ProjectManifest,
) -> Answer<SaveProjectResponse> {
    let expected = match value(&request, "expected_file_hash") {
        None => None,
        Some(Value::String(hash)) => Some(hash.as_str()),
        // Without it, the file would be replaced in any case.
        Some(_) => return Err("the argument expected_file_hash is not a string".into()),
    };
    answer(state.projects.save(&path, project, expected))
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

/// Tells why the application uses another workspace than usual, if it could not write to that one when it started.
/// Contract: `docs/V0911_ALLCLEAR_CONTRACT.md`, section 1.1.
#[tauri::command]
pub fn get_startup_warning(state: Desktop) -> Option<String> {
    state.startup_warning.clone()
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
    let is_project_open = state.projects.has_project();
    let backend_id = backend_id.as_deref();
    let report = state.runs.run_doctor(&target, backend_id, is_project_open);
    answer(report.await)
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

/// With the PDK of the project, the viewer gets its settings. The cell and the line are what to show at
/// first, for viewers that can do so.
#[tauri::command(async)]
pub fn open_external_viewer(
    state: Desktop,
    viewer: ExternalViewerKind,
    artifact_path: String,
    pdk: Option<String>,
    cell_name: Option<String>,
    line: Option<u32>,
) -> Answer<Value> {
    let options = ExternalViewerLaunchOptions {
        pdk,
        cell_name,
        line,
    };
    let command = answer(
        state
            .workspace()
            .and_then(|w| open_viewer(&w, viewer, &artifact_path, &options)),
    )?;
    Ok(json!({ "launched": true, "command": command }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::{invoke, state, window, window_of};
    use std::time::{Duration, Instant};
    use tauri::{Listener, Manager};

    /// Name and answers as agreed with the UI.
    #[test]
    fn the_ui_can_ask_why_the_workspace_is_another_one() {
        let name = format!("openhighway-desktop-warning-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        for warning in [None, Some("The workspace is '/b' instead.".to_string())] {
            let mut state = state(&root);
            state.startup_warning = warning.clone();
            let window = window_of(state, tauri::generate_handler![get_startup_warning]);
            // A page that is loaded again gets the same answer.
            for _ in 0..2 {
                let answer = invoke(&window, "get_startup_warning", json!({}));
                assert_eq!(answer.unwrap(), json!(warning));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The UI passes `{ viewer, artifactPath, pdk, cellName, line }`.
    #[test]
    fn viewers_accept_what_they_should_show() {
        let name = format!("openhighway-desktop-viewers-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("top.v"), "").unwrap();
        let window = window(&root, tauri::generate_handler![open_external_viewer]);
        let open = |viewer: &str, path: &str, more: Value| {
            let mut args = json!({ "viewer": viewer, "artifactPath": path });
            let more = more.as_object().unwrap().clone();
            args.as_object_mut().unwrap().extend(more);
            let error = invoke(&window, "open_external_viewer", args).unwrap_err();
            error.as_str().unwrap().to_string()
        };
        for options in [
            json!({}),
            json!({ "pdk": "sky130A", "cellName": "ota", "line": 7 }),
            json!({ "pdk": null, "cellName": null, "line": null }),
        ] {
            let error = open("magic", "top.v", options.clone());
            assert!(error.contains("Magic cannot open 'top.v'"), "{error}");
            for viewer in ["open_road_gui", "k_layout", "surfer", "xschem", "vs_code"] {
                let error = open(viewer, "../top.v", options.clone());
                assert!(error.contains("../top.v"), "{error}");
            }
        }
        // Values of the wrong type are only noticed under the names that the command knows.
        for (name, value) in [
            ("pdk", json!(1)),
            ("cellName", json!(1)),
            ("line", json!("7")),
        ] {
            let error = open("magic", "top.v", json!({ name: value }));
            assert!(error.contains(&format!("`{name}`")), "{error}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn changes_of_files_are_events_of_the_windows() {
        let name = format!("openhighway-desktop-watch-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        for directory in [".git", "rtl", ".openhighway-work/p1/logs"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        let window = window(&root, tauri::generate_handler![crate::subscribe_events]);
        let (tx, events) = std::sync::mpsc::channel();
        window.listen_any("app-event", move |event| {
            let _ = tx.send(event.payload().to_string());
        });
        invoke(&window, "subscribe_events", json!({})).unwrap();
        window.state::<DesktopState>().runs.watch_workspace();
        let next = |wait| {
            let payload = events.recv_timeout(Duration::from_millis(wait)).ok()?;
            Some(serde_json::from_str::<Value>(&payload).unwrap())
        };
        let save = |path: &str| std::fs::write(root.join(path), "x").unwrap();
        // It takes a moment until everything is watched.
        for _ in 0..50 {
            save("begin.v");
            if next(400).is_some() {
                break;
            }
        }
        let mut fastest = Duration::MAX;
        for _ in 0..5 {
            save(".git/index");
            save(".openhighway-work/p1/logs/1_synth.log");
            assert_eq!(next(400), None);
            let start = Instant::now();
            save("rtl/top.sv");
            let event = next(20_000).unwrap();
            fastest = fastest.min(start.elapsed());
            assert_eq!(event["event"], "workspace_files_changed");
            assert_eq!(event["paths"], json!(["rtl/top.sv"]));
        }
        // The computer may be busy, but not every time.
        assert!(fastest < Duration::from_millis(200), "{fastest:?}");

        // Opening a project of another directory changes the workspace.
        let other = root.with_extension("other");
        std::fs::create_dir_all(&other).unwrap();
        let state = window.state::<DesktopState>();
        state.runs.set_workspace_root(other.clone());
        for _ in 0..50 {
            std::fs::write(other.join("begin.v"), "").unwrap();
            if next(400).is_some() {
                break;
            }
        }
        save("rtl/top.sv");
        assert_eq!(next(600), None);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(other).unwrap();
    }

    /// The project is outside of the workspace, where the UI cannot read it by itself.
    #[test]
    fn changes_of_a_project_file_by_others_are_a_conflict() {
        let name = format!("openhighway-desktop-conflicts-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let root = base.join("workspace");
        std::fs::create_dir_all(&root).unwrap();
        let window = window(
            &root,
            tauri::generate_handler![
                open_project,
                save_project,
                save_project_as,
                create_from_template,
            ],
        );
        let ok = |cmd: &str, args: Value| invoke(&window, cmd, args).unwrap();
        let created = ok(
            "create_from_template",
            json!({ "templateId": "counter_sky130_orfs", "destinationDir": "", "projectName": "Chip" }),
        );
        assert_eq!(created["file_hash"].as_str().unwrap().len(), 64);
        let project = &created["project"];
        let file = base.join("chip.ohw");
        let copied = ok(
            "save_project_as",
            json!({ "path": file, "project": project }),
        );
        let save = |name: &str, more: Value| {
            let mut args = json!({ "path": file, "project": project });
            args["project"]["name"] = json!(name);
            let more = more.as_object().unwrap().clone();
            args.as_object_mut().unwrap().extend(more);
            invoke(&window, "save_project", args)
        };
        let read = || std::fs::read_to_string(&file).unwrap();

        let first = save("First", json!({ "expectedFileHash": copied["file_hash"] })).unwrap();
        let second = save(
            "Second",
            json!({ "expected_file_hash": first["file_hash"] }),
        )
        .unwrap();
        let hash = &second["file_hash"];
        let theirs = read().replace("Second", "Theirs");
        std::fs::write(&file, &theirs).unwrap();
        for more in [
            json!({ "expectedFileHash": hash }),
            json!({ "expected_file_hash": hash }),
            json!({ "expectedFileHash": hash, "expected_file_hash": null }),
        ] {
            let error =
                "conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded";
            assert_eq!(save("Mine", more).unwrap_err(), error);
            assert_eq!(read(), theirs);
        }
        // Not a hash at all, which must not count as none.
        assert!(save("Mine", json!({ "expectedFileHash": 1 })).is_err());
        assert_eq!(read(), theirs);

        for more in [json!({}), json!({ "expectedFileHash": null })] {
            let forced = save("Mine", more).unwrap();
            assert!(read().contains("\"Mine\""));
            let opened = ok("open_project", json!({ "path": file }));
            assert_eq!(opened["file_hash"], forced["file_hash"]);
            std::fs::write(&file, &theirs).unwrap();
        }

        std::fs::remove_file(&file).unwrap();
        assert!(save("Mine", json!({ "expectedFileHash": hash })).is_err());
        assert!(!file.exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
