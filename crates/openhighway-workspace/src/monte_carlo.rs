//! Monte Carlo analyses of a project, kept in `monte_carlo.json` of its run directory.

use openhighway_core::{CoreError, MonteCarloRecord, Result};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::locks::lock_history;
use crate::{atomic, work_dir};

/// Each can have a thousand trials.
const MAX_RUNS: usize = 20;

fn runs_path(workspace_root: &Path, project_id: &str) -> PathBuf {
    let dir = workspace_root.join(work_dir(project_id));
    dir.join("monte_carlo.json")
}

/// Monte Carlo analyses of a project as they were last saved, the latest one last. Empty if there
/// are none yet.
pub fn load_monte_carlo(workspace_root: &Path, project_id: &str) -> Result<Vec<MonteCarloRecord>> {
    let path = runs_path(workspace_root, project_id);
    match std::fs::read(&path) {
        Ok(json) => serde_json::from_slice(&json).map_err(|e| {
            CoreError::Runtime(format!(
                "Monte Carlo history '{}' is damaged: {e}",
                path.display()
            ))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

/// Adds an analysis to the history of its project, or replaces what was saved of it before.
pub fn save_monte_carlo(workspace_root: &Path, record: &MonteCarloRecord) -> Result<()> {
    // Reading and writing back has to happen in one piece.
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _others = lock_history(workspace_root, &record.project_id);

    let path = runs_path(workspace_root, &record.project_id);
    let mut runs = match load_monte_carlo(workspace_root, &record.project_id) {
        Ok(runs) => runs,
        // Start over, but leave the damaged file for inspection.
        Err(CoreError::Runtime(_)) => {
            atomic::set_aside(&path)?;
            vec![]
        }
        Err(e) => return Err(e),
    };
    match runs.iter_mut().find(|run| run.mc_id == record.mc_id) {
        Some(saved) => *saved = record.clone(),
        None => runs.push(record.clone()),
    }
    runs.sort_by_key(|run| run.started_at);
    runs.drain(..runs.len().saturating_sub(MAX_RUNS));
    Ok(atomic::save(&path, &serde_json::to_vec(&runs)?)?)
}
