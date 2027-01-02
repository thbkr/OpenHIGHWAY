//! Finds the waveform files of a project.

use openhighway_core::{Result, WaveformArtifact, WaveformFormat};
use openhighway_workspace::{
    OUTPUTS_DIR, ProjectDirs, Workspace, load_runs, portable_path, project_slug, work_dir,
};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::document::format_of;
use crate::{csv, spice};

const SKIPPED_DIRS: [&str; 6] = [
    ".git",
    ".openhighway-work",
    ".venv",
    "node_modules",
    "target",
    // Those of the project are searched on their own.
    OUTPUTS_DIR,
];
/// Limits the time for workspaces that are something else, such as a home directory.
const MAX_ENTRIES: usize = 200_000;
/// Files listed at most, the latest ones.
const MAX_RESULTS: usize = 1000;
/// Enough to tell waveforms from other files with the same extension.
const SNIFFED_BYTES: u64 = 8 * 1024;

/// Waveform files of a project, latest first: those in its run directory, among the results that are
/// kept, and in the directory of its project file, unless other projects use the same one. Those of
/// Monte Carlo trials go last, because there can be thousands. Paths are relative to the workspace.
pub fn discover_waveforms(
    workspace_root: &Path,
    project_id: &str,
) -> Result<Vec<WaveformArtifact>> {
    let work = PathBuf::from(work_dir(project_id));
    // Fails if there is no workspace.
    let workspace = Workspace::open(workspace_root)?;
    let dirs = ProjectDirs::find(&workspace, project_id, &[])?;
    let runs = load_runs(workspace_root, project_id).unwrap_or_default();
    let outputs = runs.into_iter().map(|run| run.run_id);
    let outputs = outputs.chain([project_slug(project_id)]);
    let outputs = outputs.map(|name| Path::new(OUTPUTS_DIR).join(name));
    // Nobody knows whose waveforms are in a directory that several projects use.
    let own = dirs.is_exclusive().then(|| PathBuf::from(dirs.dir()));
    let mut found = Vec::new();
    let mut pending: VecDeque<PathBuf> = [work.clone()].into_iter().chain(outputs).collect();
    pending.extend(own);
    let mut visited = 0;
    while let Some(dir) = pending.pop_front() {
        // Directories may vanish or be unreadable.
        let Ok(entries) = std::fs::read_dir(workspace_root.join(&dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_ENTRIES {
                pending.clear();
                break;
            }
            let path = dir.join(entry.file_name());
            // Links are not followed: they may form cycles, or lead to a whole PDK.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let name = entry.file_name();
                let is_skipped = SKIPPED_DIRS.iter().any(|d| name == *d);
                if !is_skipped && !dirs.is_foreign(&portable_path(&path)) {
                    pending.push_back(path);
                }
            } else if kind.is_file()
                && let Some(format) = format_of(&path)
                && let Ok(metadata) = entry.metadata()
                && is_waveform(&entry.path(), format)
            {
                found.push(WaveformArtifact {
                    label: portable_path(path.strip_prefix(&work).unwrap_or(&path)),
                    path: portable_path(&path),
                    format,
                    size_bytes: metadata.len(),
                    modified_at: metadata.modified().ok().map(Into::into),
                });
            }
        }
    }
    let is_trial = |w: &WaveformArtifact| w.label.starts_with("mc_");
    found.sort_by(|a, b| {
        let latest_first = (b.modified_at, &a.path).cmp(&(a.modified_at, &b.path));
        is_trial(a).cmp(&is_trial(b)).then(latest_first)
    });
    found.truncate(MAX_RESULTS);
    Ok(found)
}

/// Photos are called `.raw` as well, and most CSV files are something else.
fn is_waveform(path: &Path, format: WaveformFormat) -> bool {
    let mut start = Vec::new();
    let read = File::open(path).and_then(|f| f.take(SNIFFED_BYTES).read_to_end(&mut start));
    if read.is_err() || start.is_empty() {
        return false;
    }
    match format {
        WaveformFormat::Vcd | WaveformFormat::Fst => true,
        WaveformFormat::SpiceRaw => spice::is_raw(&start),
        WaveformFormat::Csv => csv::is_waveform(&String::from_utf8_lossy(&start)),
    }
}
