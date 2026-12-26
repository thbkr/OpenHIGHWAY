//! The layouts and design reports of earlier runs, in `runs/<run id>/` of the run directory. The next run
//! replaces the results of a project, but these stay as long as its history.

use openhighway_core::{CoreError, DesignReport, Result};
use std::io::BufReader;
use std::path::Path;

use crate::files::{Workspace, failed};
use crate::logs::check_run_id;
use crate::outputs::OUTPUTS_DIR;
use crate::paths::work_dir;

/// LibreLane has its own results in there, too.
pub(crate) const SNAPSHOTS_DIR: &str = "runs";

/// What the viewer looks for next to a layout: the sizes of the cells in a DEF, and violations.
const COMPANIONS: [&str; 2] = [".cells", ".markers.json"];

const REPORT: &str = "report.json";

fn snapshot_dir(project_id: &str, run_id: &str) -> String {
    format!("{}/{SNAPSHOTS_DIR}/{run_id}", work_dir(project_id))
}

/// Keeps a layout of a run, given by its path in the workspace. Returns the path of the snapshot.
pub fn save_layout_snapshot(
    workspace_root: &Path,
    project_id: &str,
    run_id: &str,
    layout: &str,
) -> Result<String> {
    check_run_id(run_id)?;
    let workspace = Workspace::open(workspace_root)?;
    let dir = snapshot_dir(project_id, run_id);
    let name = layout.rsplit('/').next().unwrap_or(layout);
    let snapshot = format!("{dir}/{name}");
    let outputs = format!("{OUTPUTS_DIR}/{run_id}/{name}");
    workspace.dir.create_dir_all(&dir).map_err(failed(&dir))?;

    let kept = keep(&workspace, layout, &outputs, &snapshot);
    if let Err(e) = kept.map_err(failed(&snapshot)) {
        // An incomplete layout is worse than none.
        let _ = workspace.delete(&dir, true);
        return Err(e);
    }
    for suffix in COMPANIONS {
        let with = |path: &str| format!("{path}{suffix}");
        let copy = with(&snapshot);
        // The layout can be opened without them.
        if keep(&workspace, &with(layout), &with(&outputs), &copy).is_err() {
            let _ = workspace.delete(&copy, false);
        }
    }
    Ok(snapshot)
}

/// Links the snapshot to the copy that `save_outputs` has made, which takes no space. It is not linked to
/// the result itself: some tools write into the existing file, which would replace the snapshot as well.
fn keep(workspace: &Workspace, file: &str, copy: &str, snapshot: &str) -> std::io::Result<()> {
    let dir = &workspace.dir;
    let size = dir.metadata(file)?.len();
    let is_copied = dir
        .symlink_metadata(copy)
        .is_ok_and(|m| m.is_file() && m.len() == size);
    // Not every file system has links.
    if is_copied && dir.hard_link(copy, dir, snapshot).is_ok() {
        return Ok(());
    }
    dir.copy(file, dir, snapshot).map(|_| ())
}

/// Keeps the design report of a run. Returns the path of the snapshot in the workspace.
pub fn save_report_snapshot(
    workspace_root: &Path,
    project_id: &str,
    run_id: &str,
    report: &DesignReport,
) -> Result<String> {
    check_run_id(run_id)?;
    let path = format!("{}/{REPORT}", snapshot_dir(project_id, run_id));
    let text = serde_json::to_string(report)?;
    Workspace::open(workspace_root)?.write(&path, &text, true)?;
    Ok(path)
}

/// The design report that was kept of a run. None if there is none, such as for runs of earlier versions.
pub fn load_report_snapshot(
    workspace_root: &Path,
    project_id: &str,
    run_id: &str,
) -> Result<Option<DesignReport>> {
    check_run_id(run_id)?;
    let workspace = Workspace::open(workspace_root)?;
    let path = format!("{}/{REPORT}", snapshot_dir(project_id, run_id));
    let file = match workspace.open_file(&path) {
        Ok(file) => file,
        Err(CoreError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let report = serde_json::from_reader(BufReader::new(file));
    // Another report in its place would be taken for that of the run.
    report
        .map(Some)
        .map_err(|e| CoreError::Runtime(format!("the design report '{path}' is damaged: {e}")))
}

/// Deletes the snapshot of a run that is no longer in the history.
pub(crate) fn delete_snapshot(workspace_root: &Path, project_id: &str, run_id: &str) -> Result<()> {
    check_run_id(run_id)?;
    Workspace::open(workspace_root)?.delete(&snapshot_dir(project_id, run_id), true)
}
