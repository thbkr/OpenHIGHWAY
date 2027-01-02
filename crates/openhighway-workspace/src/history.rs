//! Finished runs of a project, kept in `runs.json` of its run directory.

use openhighway_core::{CoreError, Result, RunRecord};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::locks::lock_history;
use crate::snapshots::delete_snapshot;
use crate::{atomic, work_dir};

/// Records include the markers of violations, so the file would grow without a limit.
const MAX_RUNS: usize = 200;

fn runs_path(workspace_root: &Path, project_id: &str) -> PathBuf {
    workspace_root.join(work_dir(project_id)).join("runs.json")
}

/// Finished runs of a project, the latest one last. Empty if there are none yet.
pub fn load_runs(workspace_root: &Path, project_id: &str) -> Result<Vec<RunRecord>> {
    let path = runs_path(workspace_root, project_id);
    match std::fs::read(&path) {
        Ok(json) => serde_json::from_slice(&json).map_err(|e| {
            CoreError::Runtime(format!("run history '{}' is damaged: {e}", path.display()))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Reading and writing back has to happen in one piece.
static LOCK: Mutex<()> = Mutex::new(());

/// Adds the result of a layout versus schematic comparison to a finished run.
pub fn set_lvs_errors(
    workspace_root: &Path,
    project_id: &str,
    run_id: &str,
    lvs_errors: u64,
) -> Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, project_id);
    let mut runs = load_runs(workspace_root, project_id)?;
    let run = runs.iter_mut().find(|run| run.run_id == run_id);
    let run = run.ok_or_else(|| CoreError::NotFound(format!("run '{run_id}'")))?;
    let digital = run.metrics.digital.get_or_insert_default();
    digital.lvs_errors = Some(lvs_errors);
    let path = runs_path(workspace_root, project_id);
    Ok(atomic::save(&path, &serde_json::to_vec(&runs)?)?)
}

/// Adds a finished run to the history of its project.
pub fn append_run(workspace_root: &Path, record: &RunRecord) -> Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, &record.project_id);

    let path = runs_path(workspace_root, &record.project_id);
    let mut runs = match load_runs(workspace_root, &record.project_id) {
        Ok(runs) => runs,
        // Start over, but leave the damaged file for inspection.
        Err(CoreError::Runtime(_)) => {
            atomic::set_aside(&path)?;
            vec![]
        }
        Err(e) => return Err(e),
    };
    runs.retain(|run| run.run_id != record.run_id);
    runs.push(record.clone());
    let kept = runs.split_off(runs.len().saturating_sub(MAX_RUNS));
    atomic::save(&path, &serde_json::to_vec(&kept)?)?;
    for run in runs {
        // Nobody can open it any more. If it cannot be deleted, it only takes up space.
        if run.layout_snapshot_path.is_some() || run.report_snapshot_path.is_some() {
            let _ = delete_snapshot(workspace_root, &record.project_id, &run.run_id);
        }
    }
    Ok(())
}
