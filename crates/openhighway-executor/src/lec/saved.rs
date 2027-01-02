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

/// Path of a file about the netlist that the flow has made in a stage, or about one that someone chose if
/// there is no stage. Relative to the workspace.
pub(super) fn file(project_id: &str, stage: Option<LecTargetStage>, extension: &str) -> String {
    let subject = stage.map_or("custom", super::stage_name);
    format!("{}/lec/lec_{subject}.{extension}", work_dir(project_id))
}

pub(super) fn save(path: &Path, saved: &SavedLec) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(std::fs::write(path, serde_json::to_vec_pretty(saved)?)?)
}

/// The latest result about the netlist that the flow has made. None if there is none, or it is from another version.
pub(crate) fn saved_lec(
    workspace_root: &Path,
    project_id: &str,
    stage: LecTargetStage,
) -> Option<SavedLec> {
    let text = std::fs::read(workspace_root.join(file(project_id, Some(stage), "json"))).ok()?;
    serde_json::from_slice(&text).ok()
}
