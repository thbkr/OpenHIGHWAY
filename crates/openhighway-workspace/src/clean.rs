//! Deletes what runs have left behind.

use cap_std::fs::Dir;
use openhighway_core::{CleanWorkResponse, CoreError, Result};
use std::io;
use std::path::Path;

use crate::files::{Workspace, failed};
use crate::latest::{ANALOG_VERIFY, COSIM};
use crate::macro_views::unused_views;
use crate::paths::{WORK_ROOT, project_slug, work_dir};
use crate::snapshots::SNAPSHOTS_DIR;

/// The run history, the sweeps, the Monte Carlo analyses, the regressions and the runs of the
/// auto-tuner, including damaged versions that were set aside, and the latest results of other checks.
const HISTORY_FILES: [&str; 12] = [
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
    ANALOG_VERIFY,
    COSIM,
];

/// Generated files that projects list among their sources.
const SOURCE_DIRS: [&str; 1] = ["padring"];

/// The results of LibreLane, which are in the same directory as the layouts of earlier runs.
const LIBRELANE_RUN: &str = "openhighway";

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

/// Whether the auto-tuner made a directory for a trial of a project. A trial is a project of its own with
/// the id `<project>-tune-<date>T<time>-<number>-<trial>`.
fn is_trial(name: &str, project_id: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // The project may be called like that, too, and there may be a hash at the end.
    name.match_indices("-tune-").any(|(at, prefix)| {
        let mut parts = name[at + prefix.len()..].split('-');
        let (time, number, trial) = (parts.next(), parts.next(), parts.next());
        let (Some(time), Some(number), Some(trial)) = (time, number, trial) else {
            return false;
        };
        let is_time = time
            .split_once('T')
            .is_some_and(|(d, t)| digits(d) && digits(t));
        let id = format!("{project_id}{prefix}{time}-{number}-{trial}");
        is_time && digits(number) && digits(trial) && name == project_slug(&id)
    })
}

/// Deletes the run directory of a project, by default except for its history with the layouts and
/// reports of earlier runs, and its generated sources.
/// Without the history, nothing refers to the trials of the auto-tuner, so they are deleted as well.
///
/// In both cases, this also deletes replaced views of hard macros, `macros/<name>/views-<UUID>`, that no project of the
/// workspace refers to any more.
/// There must be no active run, which `RunManager::clean_project` of the executor makes sure of.
pub fn clean_work_dir(
    root: &Path,
    project_id: &str,
    keep_history: bool,
) -> Result<CleanWorkResponse> {
    let workspace = Workspace::open(root)?;
    let mut cleaning = Cleaning {
        workspace: &workspace,
        removed_bytes: 0,
        problem: None,
    };
    let path = work_dir(project_id);
    let kept = HISTORY_FILES.iter().chain(&SOURCE_DIRS);
    let kept = kept.chain(&[SNAPSHOTS_DIR]);
    let kept: Vec<&str> = kept.filter(|_| keep_history).copied().collect();
    let exists = cleaning.delete(&path, |name| !kept.contains(&name))?;
    if keep_history {
        let snapshots = format!("{path}/{SNAPSHOTS_DIR}");
        cleaning.delete(&snapshots, |name| name == LIBRELANE_RUN)?;
        // Only succeeds if there are none.
        let _ = workspace.delete(&snapshots, false);
    } else {
        cleaning.delete(WORK_ROOT, |name| is_trial(name, project_id))?;
    }
    for views in unused_views(&workspace, project_id) {
        cleaning.delete_all(&views);
    }
    if let Some(problem) = cleaning.problem {
        return Err(problem);
    }
    if exists && !keep_history {
        workspace.delete(&path, false)?;
    }
    Ok(CleanWorkResponse {
        cleaned: true,
        removed_bytes: cleaning.removed_bytes,
    })
}

struct Cleaning<'a> {
    workspace: &'a Workspace,
    removed_bytes: u64,
    /// The last one. Containers may have left files that cannot be deleted. The others go anyway.
    problem: Option<CoreError>,
}

impl Cleaning<'_> {
    /// Deletes some of the entries of a directory. Returns whether there is such a directory.
    fn delete(&mut self, path: &str, is_unwanted: impl Fn(&str) -> bool) -> Result<bool> {
        let listing = match self.workspace.dir.read_dir(path).map_err(failed(path)) {
            Ok(listing) => listing,
            // Nothing has run yet.
            Err(CoreError::NotFound(_)) => return Ok(false),
            Err(e) => return Err(e),
        };
        for entry in listing {
            let name = entry.map_err(failed(path))?.file_name();
            if !is_unwanted(&name.to_string_lossy()) {
                continue;
            }
            self.delete_all(&Path::new(path).join(name));
        }
        Ok(true)
    }

    fn delete_all(&mut self, entry: &Path) {
        let bytes = size(&self.workspace.dir, entry).unwrap_or(0);
        match self.workspace.delete(&entry.to_string_lossy(), true) {
            Ok(()) => self.removed_bytes += bytes,
            Err(e) => self.problem = Some(e),
        }
    }
}
