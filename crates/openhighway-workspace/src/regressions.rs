//! Regressions of a project, kept in `regressions.json` of its run directory. The files of each one
//! are in `regressions/<id>/`.

use openhighway_core::{CoreError, RegressionRecord, Result};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::locks::lock_history;
use crate::{atomic, work_dir};

/// Waveforms take space.
const MAX_REGRESSIONS: usize = 20;

/// Waveforms and coverage of a regression, relative to the workspace root.
pub fn regression_dir(project_id: &str, reg_id: &str) -> String {
    format!("{}/regressions/{reg_id}", work_dir(project_id))
}

fn regressions_path(workspace_root: &Path, project_id: &str) -> PathBuf {
    let dir = workspace_root.join(work_dir(project_id));
    dir.join("regressions.json")
}

/// Regressions of a project as they were last saved, the latest one last. Empty if there are none
/// yet.
pub fn load_regressions(workspace_root: &Path, project_id: &str) -> Result<Vec<RegressionRecord>> {
    let path = regressions_path(workspace_root, project_id);
    match std::fs::read(&path) {
        Ok(json) => serde_json::from_slice(&json).map_err(|e| {
            CoreError::Runtime(format!(
                "regression history '{}' is damaged: {e}",
                path.display()
            ))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Adds a regression to the history of its project, or replaces what was saved of it before. The
/// files of those that are too old to be kept are deleted.
pub fn save_regression(workspace_root: &Path, record: &RegressionRecord) -> Result<()> {
    // Reading and writing back has to happen in one piece.
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, &record.project_id);

    let path = regressions_path(workspace_root, &record.project_id);
    let mut regressions = match load_regressions(workspace_root, &record.project_id) {
        Ok(regressions) => regressions,
        // Start over, but leave the damaged file for inspection.
        Err(CoreError::Runtime(_)) => {
            atomic::set_aside(&path)?;
            vec![]
        }
        Err(e) => return Err(e),
    };
    match regressions.iter_mut().find(|r| r.reg_id == record.reg_id) {
        Some(saved) => *saved = record.clone(),
        None => regressions.push(record.clone()),
    }
    regressions.sort_by_key(|r| r.started_at);
    let too_many = regressions.len().saturating_sub(MAX_REGRESSIONS);
    let old: Vec<RegressionRecord> = regressions.drain(..too_many).collect();
    atomic::save(&path, &serde_json::to_vec(&regressions)?)?;
    for old in &old {
        // The id was read from a file that anybody can change.
        if old.reg_id.is_empty() || old.reg_id.contains(|c: char| "/\\.".contains(c)) {
            continue;
        }
        let dir = regression_dir(&record.project_id, &old.reg_id);
        // Containers may have left files that cannot be deleted.
        let _ = std::fs::remove_dir_all(workspace_root.join(dir));
    }
    Ok(())
}
