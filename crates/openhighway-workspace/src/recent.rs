//! Recently opened projects.

use openhighway_core::{RecentProjectEntry, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::atomic;

const MAX_ENTRIES: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEntry {
    #[serde(flatten)]
    entry: RecentProjectEntry,
    /// Directory that the source paths of the project referred to.
    workspace_root: PathBuf,
}

#[derive(Debug)]
pub(crate) struct RecentProjects {
    file: PathBuf,
    lock: Mutex<()>,
}

impl RecentProjects {
    pub(crate) fn new(file: PathBuf) -> Self {
        Self {
            file,
            lock: Mutex::default(),
        }
    }

    /// Losing this list is only an inconvenience, so a missing or damaged one counts as empty.
    fn load(&self) -> Vec<StoredEntry> {
        let json = std::fs::read(&self.file).unwrap_or_default();
        serde_json::from_slice(&json).unwrap_or_default()
    }

    /// Projects that still exist, the latest one first.
    pub(crate) fn list(&self) -> Vec<RecentProjectEntry> {
        let entries = self.load().into_iter();
        entries
            .filter(|e| e.workspace_root.join(&e.entry.path).is_file())
            .map(|e| e.entry)
            .collect()
    }

    /// Workspace that a project was last used in.
    pub(crate) fn workspace_of(&self, path: &str) -> Option<PathBuf> {
        let mut entries = self.load().into_iter();
        entries
            .find(|e| e.entry.path == path)
            .map(|e| e.workspace_root)
    }

    pub(crate) fn add(&self, entry: RecentProjectEntry, workspace_root: &Path) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries = self.load();
        entries.retain(|e| e.entry.path != entry.path);
        entries.insert(
            0,
            StoredEntry {
                entry,
                workspace_root: workspace_root.into(),
            },
        );
        entries.truncate(MAX_ENTRIES);
        let json = serde_json::to_vec_pretty(&entries)?;
        Ok(atomic::write_path(&self.file, &json)?)
    }
}
