use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{ConfigValues, DesignDomain};

/// Execution target where EDA engines run while the GUI renders locally.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionTargetConfig {
    Local {
        /// Optional path to ORFS / LibreLane / tool installation root.
        tool_root: Option<String>,
    },
    Docker {
        image: String,
        /// Optional extra volume mounts (`host:container`).
        mounts: Vec<String>,
    },
    SshRemote {
        host: String,
        port: u16,
        user: String,
        /// Remote working directory on the lab Linux server.
        remote_workdir: String,
        /// Optional container runtime on lab servers (e.g., Apptainer/Singularity image path).
        apptainer_image: Option<String>,
        /// Optional Slurm partition if submitting jobs via `srun`/`sbatch`.
        slurm_partition: Option<String>,
    },
}

/// Top-level OpenHIGHWAY project manifest (`openhighway.toml` / `.json`).
/// Kept clean and Git-friendly so engineers can version-control GUI configurations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectManifest {
    pub id: String,
    pub name: String,
    pub domain: DesignDomain,
    pub pdk: String,
    pub backend_id: String,
    pub top_module: String,
    pub source_files: Vec<String>,
    /// Simulation-only files (testbenches, assertions, scoreboards) kept separate from synthesis sources.
    #[serde(default)]
    pub sim_files: Vec<String>,
    /// Saved per-testbench simulation profiles persisted in `.ohw` for 1-click Re-run.
    #[serde(default)]
    pub sim_profiles: Vec<crate::SimProfile>,
    pub target: ExecutionTargetConfig,
    /// Backend-specific typed configuration values (transformed into config.mk / config.json / spice deck).
    pub config: ConfigValues,
    /// Per-backend saved configuration values persisted in `.ohw` so switching backends (e.g. ORFS ↔ SPICE in mixed-signal projects) never loses settings (`#127`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub backend_configs: BTreeMap<String, ConfigValues>,
    /// Optional external analog/hard macros integrated into a mixed-signal top-level design.
    pub macros: Vec<MacroReference>,
    /// Optional interactive macro & IO pin floorplan configuration persisted in `.ohw`.
    #[serde(default)]
    pub floorplan: Option<crate::FloorplanPlan>,
    /// Optional ADE-style multi-analysis, measurement, and Monte Carlo setup persisted in `.ohw`.
    #[serde(default)]
    pub analog_setup: Option<crate::AnalogSetupConfig>,
    /// Optional Mixed-Signal Co-Simulation bridge and transient setup persisted in `.ohw`.
    #[serde(default)]
    pub cosim_setup: Option<crate::MixedSignalCosimSetup>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroReference {
    pub name: String,
    pub lef_path: String,
    pub gds_path: String,
    pub lib_path: Option<String>,
    pub origin_um: Option<(f64, f64)>,
    pub orientation: Option<String>,
    /// Optional power/ground pin mapping for automatic PDN generation (`PDN_TCL` / `PDN_MACRO_CONNECTIONS`).
    #[serde(default)]
    pub power: Option<crate::MacroPowerConfig>,
    /// Optional macro classification (`digital`, `analog`, or `memory`) used by Mixed-Signal Tapeout (`#129`) and Hierarchical LEC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<crate::MacroKind>,
}

/// Declarative PDK descriptor loaded from `schemas/pdk/*.yaml` so contributors can add PDKs without Rust.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdkDescriptor {
    pub id: String,
    pub display_name: String,
    pub foundry: String,
    pub node_nm: u32,
    pub manufacturable: bool,
    pub license: String,
    pub supported_backends: Vec<String>,
    pub layers: Vec<LayerDescriptor>,
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerDescriptor {
    pub gds_layer: u16,
    pub gds_datatype: u16,
    pub name: String,
    pub color_hex: String,
    pub opacity: f32,
    pub visible_by_default: bool,
}
