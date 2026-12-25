//! Keeps the latest result of each check of an analog layout, so that a report can tell what was
//! checked, and whether that still holds.

use chrono::{DateTime, Utc};
use openhighway_core::{AnalogDrcResult, AnalogPexResult, LvsResult, Result};
use openhighway_workspace::work_dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

use super::Layout;

const FILE: &str = "analog_signoff.json";

/// The layout that a result is about, and when it was checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LayoutCheck {
    /// Relative to the workspace.
    pub(crate) layout_path: String,
    pub(crate) cell_name: String,
    pub(crate) pdk: String,
    /// All that the layout consists of.
    files: Vec<String>,
    /// Of these files, before the check began.
    sha256: Option<String>,
    pub(crate) started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Saved<T> {
    pub(crate) result: T,
    pub(crate) about: LayoutCheck,
}

/// Each is None if it was never done.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AnalogSignoff {
    pub(crate) drc: Option<Saved<AnalogDrcResult>>,
    pub(crate) lvs: Option<Saved<LvsResult>>,
    pub(crate) pex: Option<Saved<AnalogPexResult>>,
}

impl LayoutCheck {
    /// Reads the layout, so it blocks.
    pub(super) fn of(layout: &Layout, pdk: &str) -> Self {
        Self {
            layout_path: layout.path.clone(),
            cell_name: layout.cell.clone(),
            pdk: pdk.trim().into(),
            files: layout.files.clone(),
            sha256: digest(&layout.workspace_root, &layout.files),
            started_at: Utc::now(),
        }
    }

    #[cfg(test)]
    pub(crate) fn of_files(workspace_root: &Path, path: &str, cell: &str, pdk: &str) -> Self {
        let files = vec![path.to_string()];
        Self {
            layout_path: path.into(),
            cell_name: cell.into(),
            pdk: pdk.into(),
            sha256: digest(workspace_root, &files),
            files,
            started_at: Utc::now(),
        }
    }

    /// Whether the layout is still the same.
    pub(crate) fn is_current(&self, workspace_root: &Path) -> bool {
        self.sha256.is_some() && self.sha256 == digest(workspace_root, &self.files)
    }

    /// Whether two results are about the same circuit.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (&self.layout_path, &self.cell_name, &self.sha256)
            == (&other.layout_path, &other.cell_name, &other.sha256)
    }
}

/// None if a file cannot be read.
fn digest(workspace_root: &Path, files: &[String]) -> Option<String> {
    let mut hash = Sha256::new();
    for file in files {
        let mut content = std::fs::File::open(workspace_root.join(file)).ok()?;
        let size = content.metadata().ok()?.len();
        hash.update(format!("{file}\0{size}\0"));
        std::io::copy(&mut content, &mut hash).ok()?;
    }
    Some(format!("{:x}", hash.finalize()))
}

/// Results of the checks of an analog layout. Those of another version count as none.
pub(crate) fn analog_signoff(workspace_root: &Path, project_id: &str) -> AnalogSignoff {
    let path = workspace_root.join(work_dir(project_id)).join(FILE);
    let text = std::fs::read(path).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

/// Replaces some of the results. Only one job of a project may do that at a time.
pub(super) fn update(
    workspace_root: &Path,
    project_id: &str,
    change: impl FnOnce(&mut AnalogSignoff),
) -> Result<()> {
    let mut signoff = analog_signoff(workspace_root, project_id);
    change(&mut signoff);
    let dir = workspace_root.join(work_dir(project_id));
    std::fs::create_dir_all(&dir)?;
    Ok(std::fs::write(
        dir.join(FILE),
        serde_json::to_vec_pretty(&signoff)?,
    )?)
}
