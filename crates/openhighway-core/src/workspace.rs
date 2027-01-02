//! v0.2 shared contracts for `.ohw` project files (Save / Save As), workspace file management,
//! persistent run history, Environment Doctor, starter templates, and intermediate checkpoints.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{DesignDomain, ProjectManifest, RunRecord};

pub const OHW_FORMAT_VERSION: u32 = 1;
pub const OHW_EXTENSION: &str = "ohw";

/// On-disk JSON envelope for `.ohw` project files (Vivado `.xpr` / KiCad `.kicad_pro` equivalent).
/// Plain UTF-8 JSON for clean Git diffs while enabling OS double-click file association on `.ohw`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFileEnvelope {
    pub format_version: u32,
    pub project: ProjectManifest,
}

impl ProjectFileEnvelope {
    pub fn new(project: ProjectManifest) -> Self {
        Self {
            format_version: OHW_FORMAT_VERSION,
            project,
        }
    }

    /// Parses either a versioned `.ohw` envelope or a legacy bare `ProjectManifest` `.json`.
    pub fn parse_json(text: &str) -> crate::Result<Self> {
        if let Ok(env) = serde_json::from_str::<ProjectFileEnvelope>(text) {
            return Ok(env);
        }
        let manifest: ProjectManifest = serde_json::from_str(text)?;
        Ok(Self::new(manifest))
    }
}

/// Returned when opening an existing `.ohw` / `.json` project or creating one from a template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenedProject {
    /// Workspace-relative (or absolute in desktop mode) path of the bound `.ohw` file.
    pub path: String,
    pub project: ProjectManifest,
    /// Restored persistent run history from `.openhighway-work/<project_id>/runs.json`.
    pub runs: Vec<RunRecord>,
    /// Lowercase hex SHA-256 of the `.ohw` file bytes on disk when opened/created (for `#66` optimistic concurrency).
    #[serde(default)]
    pub file_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveProjectResponse {
    pub path: String,
    pub updated_at: DateTime<Utc>,
    /// Lowercase hex SHA-256 of the `.ohw` file bytes written to disk (so consecutive saves never self-conflict).
    #[serde(default)]
    pub file_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentProjectEntry {
    pub path: String,
    pub name: String,
    pub backend_id: String,
    pub pdk: String,
    pub opened_at: DateTime<Utc>,
}

/// Entry in the workspace file explorer tree (jailed inside workspace root).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    pub path: String,
    pub content: String,
    pub size_bytes: u64,
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteFileResponse {
    pub path: String,
    pub size_bytes: u64,
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorStatus {
    Ok,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub label: String,
    pub status: DoctorStatus,
    pub detail: String,
    pub hint: Option<String>,
    pub command_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub target_kind: String,
    pub checks: Vec<DoctorCheck>,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTemplateInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub domain: DesignDomain,
    pub backend_id: String,
    pub pdk: String,
    pub default_filename: String,
}

/// Intermediate stage checkpoint artifacts discovered in `.openhighway-work/<project_id>/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageCheckpoint {
    pub node_id: String,
    pub label: String,
    pub def_path: Option<String>,
    pub odb_path: Option<String>,
    pub gds_path: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExecutionTargetConfig;
    use std::collections::BTreeMap;

    fn sample_manifest() -> ProjectManifest {
        ProjectManifest {
            id: "demo".into(),
            name: "Demo Chip".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130hd".into(),
            backend_id: "orfs".into(),
            top_module: "counter".into(),
            source_files: vec!["rtl/counter.v".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config: BTreeMap::new(),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn parses_both_ohw_envelope_and_legacy_json() {
        let manifest = sample_manifest();
        let legacy_json = serde_json::to_string(&manifest).unwrap();
        let parsed_legacy = ProjectFileEnvelope::parse_json(&legacy_json).unwrap();
        assert_eq!(parsed_legacy.format_version, OHW_FORMAT_VERSION);
        assert_eq!(parsed_legacy.project.id, "demo");

        let ohw_json = serde_json::to_string_pretty(&ProjectFileEnvelope::new(manifest)).unwrap();
        let parsed_ohw = ProjectFileEnvelope::parse_json(&ohw_json).unwrap();
        assert_eq!(parsed_ohw.format_version, OHW_FORMAT_VERSION);
        assert_eq!(parsed_ohw.project.top_module, "counter");
    }
}
