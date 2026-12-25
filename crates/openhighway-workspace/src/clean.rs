//! Deletes what runs have left behind.

use cap_std::fs::Dir;
use openhighway_core::{CleanWorkResponse, CoreError, Result};
use std::io;
use std::path::Path;

use crate::files::{Workspace, failed};
use crate::paths::work_dir;

/// The run history, the sweeps, the Monte Carlo analyses, the regressions and the runs of the
/// auto-tuner, including damaged versions that were set aside.
const HISTORY_FILES: [&str; 10] = [
    "runs.json",
    "runs.damaged.json",
    "sweeps.json",
    "sweeps.damaged.json",
    "monte_carlo.json",
    "monte_carlo.damaged.json",
    "regressions.json",
    "regressions.damaged.json",
    "autotune.json",
    "autotune.damaged.json",
];

/// Generated files that projects list among their sources.
const SOURCE_DIRS: [&str; 1] = ["padring"];

/// Size of everything at a path, without following links.
fn size(dir: &Dir, path: &Path) -> io::Result<u64> {
    let metadata = dir.symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let mut total = 0;
    for entry in dir.read_dir(path)? {
        total += size(dir, &path.join(entry?.file_name()))?;
    }
    Ok(total)
}

/// Deletes the run directory of a project, by default except for its history and its generated sources.
/// There must be no
/// active run, which `RunManager::clean_project` of the executor makes sure of.
pub fn clean_work_dir(
    root: &Path,
    project_id: &str,
    keep_history: bool,
) -> Result<CleanWorkResponse> {
    let workspace = Workspace::open(root)?;
    let path = work_dir(project_id);
    let mut response = CleanWorkResponse {
        cleaned: true,
        removed_bytes: 0,
    };
    let listing = match workspace.dir.read_dir(&path).map_err(failed(&path)) {
        Ok(listing) => listing,
        // Nothing has run yet.
        Err(CoreError::NotFound(_)) => return Ok(response),
        Err(e) => return Err(e),
    };
    let mut problem = None;
    for entry in listing {
        let name = entry.map_err(failed(&path))?.file_name();
        let mut kept = HISTORY_FILES.iter().chain(&SOURCE_DIRS);
        if keep_history && kept.any(|file| name == *file) {
            continue;
        }
        let entry = Path::new(&path).join(name);
        let bytes = size(&workspace.dir, &entry).unwrap_or(0);
        // Containers may have left files that cannot be deleted. Get rid of the others anyway.
        match workspace.delete(&entry.to_string_lossy(), true) {
            Ok(()) => response.removed_bytes += bytes,
            Err(e) => problem = Some(e),
        }
    }
    if let Some(problem) = problem {
        return Err(problem);
    }
    if !keep_history {
        workspace.delete(&path, false)?;
    }
    Ok(response)
}
