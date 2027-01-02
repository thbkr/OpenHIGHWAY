//! Runs of the auto-tuner of a project, kept in `autotune.json` of its run directory.

use openhighway_core::{AutoTuneRecord, CoreError, Result};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::locks::lock_history;
use crate::{atomic, work_dir};

const MAX_AUTO_TUNES: usize = 20;

fn auto_tunes_path(workspace_root: &Path, project_id: &str) -> PathBuf {
    let dir = workspace_root.join(work_dir(project_id));
    dir.join("autotune.json")
}

/// Runs of the auto-tuner of a project as they were last saved, the latest one last. Empty if there are
/// none yet.
pub fn load_auto_tunes(workspace_root: &Path, project_id: &str) -> Result<Vec<AutoTuneRecord>> {
    let path = auto_tunes_path(workspace_root, project_id);
    match std::fs::read(&path) {
        Ok(json) => serde_json::from_slice(&json).map_err(|e| {
            CoreError::Runtime(format!(
                "auto-tuner history '{}' is damaged: {e}",
                path.display()
            ))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Adds a run of the auto-tuner to the history of its project, or replaces what was saved of it before.
pub fn save_auto_tune(workspace_root: &Path, record: &AutoTuneRecord) -> Result<()> {
    // Reading and writing back has to happen in one piece.
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, &record.project_id);

    let path = auto_tunes_path(workspace_root, &record.project_id);
    let mut tunes = match load_auto_tunes(workspace_root, &record.project_id) {
        Ok(tunes) => tunes,
        // Start over, but leave the damaged file for inspection.
        Err(CoreError::Runtime(_)) => {
            atomic::set_aside(&path)?;
            vec![]
        }
        Err(e) => return Err(e),
    };
    match tunes.iter_mut().find(|tune| tune.tune_id == record.tune_id) {
        Some(saved) => *saved = record.clone(),
        None => tunes.push(record.clone()),
    }
    tunes.sort_by_key(|tune| tune.started_at);
    let too_many = tunes.len().saturating_sub(MAX_AUTO_TUNES);
    tunes.drain(..too_many);
    atomic::save(&path, &serde_json::to_vec(&tunes)?)?;
    Ok(())
}
