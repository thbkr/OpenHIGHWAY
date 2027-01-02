//! Parameter sweeps of a project, kept in `sweeps.json` of its run directory.

use openhighway_core::{CoreError, Result, SweepRecord};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::locks::lock_history;
use crate::{atomic, work_dir};

const MAX_SWEEPS: usize = 50;

fn sweeps_path(workspace_root: &Path, project_id: &str) -> PathBuf {
    let dir = workspace_root.join(work_dir(project_id));
    dir.join("sweeps.json")
}

/// Sweeps of a project as they were last saved, the latest one last. Empty if there are none yet.
pub fn load_sweeps(workspace_root: &Path, project_id: &str) -> Result<Vec<SweepRecord>> {
    let path = sweeps_path(workspace_root, project_id);
    match std::fs::read(&path) {
        Ok(json) => serde_json::from_slice(&json).map_err(|e| {
            CoreError::Runtime(format!(
                "sweep history '{}' is damaged: {e}",
                path.display()
            ))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Adds a sweep to the history of its project, or replaces what was saved of it before.
pub fn save_sweep(workspace_root: &Path, record: &SweepRecord) -> Result<()> {
    // Reading and writing back has to happen in one piece.
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, &record.project_id);

    let path = sweeps_path(workspace_root, &record.project_id);
    let mut sweeps = match load_sweeps(workspace_root, &record.project_id) {
        Ok(sweeps) => sweeps,
        // Start over, but leave the damaged file for inspection.
        Err(CoreError::Runtime(_)) => {
            atomic::set_aside(&path)?;
            vec![]
        }
        Err(e) => return Err(e),
    };
    match sweeps.iter_mut().find(|s| s.sweep_id == record.sweep_id) {
        Some(saved) => *saved = record.clone(),
        None => sweeps.push(record.clone()),
    }
    sweeps.sort_by_key(|s| s.started_at);
    sweeps.drain(..sweeps.len().saturating_sub(MAX_SWEEPS));
    Ok(atomic::save(&path, &serde_json::to_vec(&sweeps)?)?)
}
