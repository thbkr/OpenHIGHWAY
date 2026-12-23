use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{ConfigSchema, DesignDomain, FlowGraph, ProjectManifest, Result, RunMetrics};

/// Generated backend files (e.g., `config.mk` + `constraint.sdc` for ORFS, `config.json` for LibreLane)
/// so the GUI can preview and write clean, Git-friendly configs without locking users into a black box.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedConfigBundle {
    /// Relative path -> file text content.
    pub files: BTreeMap<String, String>,
}

/// Metadata describing an available EDA backend adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendInfo {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub supported_domains: Vec<DesignDomain>,
    pub supported_pdks: Vec<String>,
}

/// Invariant backend adapter contract.
/// Implement this trait to plug in ORFS, LibreLane, ngspice, Verilator, or custom flows
/// without changing the core orchestrator or GUI.
#[async_trait]
pub trait FlowBackend: Send + Sync {
    fn info(&self) -> BackendInfo;

    /// Returns the declarative form schema for this backend.
    fn config_schema(&self) -> ConfigSchema;

    /// Validates project configuration and generates clean native config files.
    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle>;

    /// Builds the executable DAG for this project.
    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph>;

    /// Parses backend-specific reports/logs into unified `RunMetrics`.
    fn parse_metrics(&self, raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics>;
}
