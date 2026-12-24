//! Finds the waveform files of a project.

use openhighway_core::{Result, WaveformArtifact, WaveformFormat};
use openhighway_workspace::{portable_path, work_dir};
use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::document::format_of;
use crate::{csv, spice};

const SKIPPED_DIRS: [&str; 5] = [
    ".git",
    ".openhighway-work",
    ".venv",
    "node_modules",
    "target",
];
/// Limits the time for workspaces that are something else, such as a home directory.
const MAX_ENTRIES: usize = 200_000;
/// Files listed at most, the latest ones.
const MAX_RESULTS: usize = 1000;
/// Enough to tell waveforms from other files with the same extension.
const SNIFFED_BYTES: u64 = 8 * 1024;

/// Waveform files in the run directory of a project and in the workspace, latest first. Those of
/// Monte Carlo trials go last, because there can be thousands. Paths are relative to the workspace.
pub fn discover_waveforms(
    workspace_root: &Path,
    project_id: &str,
) -> Result<Vec<WaveformArtifact>> {
    let work = PathBuf::from(work_dir(project_id));
    // Fails if there is no workspace.
    std::fs::read_dir(workspace_root)?;
    let mut found = Vec::new();
    let mut pending = VecDeque::from([work.clone(), PathBuf::new()]);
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
                if !SKIPPED_DIRS.iter().any(|d| name == *d) {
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
