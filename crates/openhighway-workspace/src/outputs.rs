//! Copies of the results that people look for, in `outputs/<run id>/` of the workspace. They stay
//! when the next run replaces the results of a project, and when those are deleted.

use openhighway_core::{CoreError, Result};
use std::path::{Path, PathBuf};

use crate::files::{Workspace, failed};
use crate::logs::check_run_id;
use crate::paths::portable;

pub const OUTPUTS_DIR: &str = "outputs";

/// Copies results of a run, given by their path in the workspace and their new name. Returns the
/// directory with the copies, or None if none of the files exists.
pub fn save_outputs(
    workspace_root: &Path,
    run_id: &str,
    files: &[(PathBuf, String)],
) -> Result<Option<String>> {
    check_run_id(run_id)?;
    let workspace = Workspace::open(workspace_root)?;
    let dir = Path::new(OUTPUTS_DIR).join(run_id);
    let shown = portable(&dir);
    let mut problem = None;
    let mut is_saved = false;
    for (file, name) in files {
        let metadata = workspace.dir.metadata(file);
        if !metadata.is_ok_and(|m| m.is_file() && m.len() > 0) {
            continue;
        }
        workspace.dir.create_dir_all(&dir).map_err(failed(&shown))?;
        let copied = workspace.dir.copy(file, &workspace.dir, dir.join(name));
        match copied {
            Ok(_) => is_saved = true,
            // The others may be small enough for a disk that is almost full.
            Err(e) => {
                let _ = workspace.dir.remove_file(dir.join(name));
                problem = Some(failed(&format!("{shown}/{name}"))(e));
            }
        }
    }
    match problem {
        Some(problem) => Err(CoreError::Runtime(problem.to_string())),
        None => Ok(is_saved.then_some(shown)),
    }
}
