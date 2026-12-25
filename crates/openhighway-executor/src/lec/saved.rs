//! Keeps the latest result of each stage, so that a tapeout package can tell whether it still holds.

use openhighway_core::{LecResult, LecTargetStage, Result};
use openhighway_workspace::work_dir;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A result, and what it is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SavedLec {
    pub(crate) result: LecResult,
    /// None if the target has no tool for that.
    pub(crate) netlist_sha256: Option<String>,
    pub(crate) rtl_sha256: Option<String>,
}

/// Path of a file about a stage, relative to the workspace.
pub(super) fn file(project_id: &str, stage: LecTargetStage, extension: &str) -> String {
    let stage = super::stage_name(stage);
    format!("{}/lec/lec_{stage}.{extension}", work_dir(project_id))
}

pub(super) fn save(workspace_root: &Path, project_id: &str, saved: &SavedLec) -> Result<()> {
    let path = workspace_root.join(file(project_id, saved.result.target_stage, "json"));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::write(path, serde_json::to_vec_pretty(saved)?)?)
}

/// None if there is no result, or it is from another version.
pub(crate) fn saved_lec(
    workspace_root: &Path,
    project_id: &str,
    stage: LecTargetStage,
) -> Option<SavedLec> {
    let text = std::fs::read(workspace_root.join(file(project_id, stage, "json"))).ok()?;
    serde_json::from_slice(&text).ok()
}
