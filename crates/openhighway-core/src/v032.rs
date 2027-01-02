//! v0.3.2 shared contracts for:
//! 1. Deep PPA Design Reports (Critical Paths Top-N, Hierarchy Area Breakdown, 3-Way Power)
//! 2. Real-World RTL Ergonomics (Auto-Scan, `.f` Filelist Import, Batch File Import, Preflight)
//! 3. Workspace Maintenance Utilities (Clean Work Directory, Reveal in OS File Manager)

use serde::{Deserialize, Serialize};

use crate::{DiagnosticSeverity, ProjectManifest, QuickFix};

// --- 1. Deep PPA Design Reports (OpenSTA + Yosys stat) ---

/// Three-component power breakdown parsed from OpenSTA `report_power` (mW).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PowerBreakdown {
    pub internal_mw: Option<f64>,
    pub switching_mw: Option<f64>,
    pub leakage_mw: Option<f64>,
    pub total_mw: Option<f64>,
}

/// Single timing path entry parsed from OpenSTA setup/hold timing reports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingPath {
    pub rank: u32,
    /// `"setup"` or `"hold"`.
    pub path_type: String,
    pub startpoint: String,
    pub endpoint: String,
    pub clock_group: Option<String>,
    /// Multi-corner STA corner label that produced this path (e.g. `"max_ss_100C_1v60"`).
    #[serde(default)]
    pub corner: Option<String>,
    /// Slack in nanoseconds (negative indicates violation).
    pub slack_ns: f64,
    pub arrival_ns: Option<f64>,
    pub required_ns: Option<f64>,
    pub logic_levels: Option<u32>,
}

/// Submodule area and cell-count breakdown parsed from Yosys `stat` / OpenROAD reports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleAreaEntry {
    pub module_name: String,
    pub instance_count: u64,
    pub sequential_count: Option<u64>,
    pub area_um2: Option<f64>,
    pub area_pct: Option<f64>,
}

/// Detailed PPA report for a project's latest (or selected) run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesignReport {
    pub project_id: String,
    pub backend_id: String,
    /// Flow stage that produced this report (e.g. "finish", "signoff", "synth").
    pub stage: Option<String>,
    pub power: Option<PowerBreakdown>,
    /// Top critical setup/hold paths ordered worst slack first.
    pub critical_paths: Vec<TimingPath>,
    /// Submodule breakdown ordered largest area / cell count first.
    pub hierarchy_area: Vec<ModuleAreaEntry>,
    /// Per-corner setup/hold STA & power summaries (multi-corner LibreLane or single-corner ORFS).
    #[serde(default)]
    pub sta_corners: Vec<crate::StaCornerSummary>,
    /// Static IR Drop (OpenROAD PSM) worst/average voltage drop summaries per supply net.
    #[serde(default)]
    pub ir_drop: Vec<crate::IrDropNetSummary>,
}

// --- 2. RTL Auto-Scan, Filelist (.f) Import, Batch Import & Preflight ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlParameterInfo {
    pub name: String,
    pub default_value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RtlScanRequest {
    /// Workspace-relative file or directory paths to scan. Empty scans the active workspace.
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RtlPortInfo {
    pub name: String,
    /// `"input"`, `"output"`, or `"inout"`.
    pub direction: String,
    #[serde(default = "default_one_u32")]
    pub width: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RtlMacroInstance {
    /// Hierarchical or top-level instance name inside the top module (e.g. `"u_ram"`, `"u_ota"`).
    pub instance_name: String,
    /// Instantiated module/cell name (e.g. `"sky130_sram_1kbyte_1rw1r_32x256_8"`).
    pub module_name: String,
}

fn default_one_u32() -> u32 {
    1
}

/// Result of statically scanning RTL `.v` / `.sv` / `.svh` files in the workspace.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RtlScanReport {
    /// Synthesizable RTL files ordered with package/header files first.
    pub rtl_files: Vec<String>,
    pub package_files: Vec<String>,
    /// Detected testbench files (excluded from `rtl_files`).
    pub testbench_files: Vec<String>,
    /// Detected simulation-only helper files (assertions, scoreboards; excluded from `rtl_files`).
    pub sim_helper_files: Vec<String>,
    /// Root RTL module not instantiated by any other detected RTL module.
    pub suggested_top_module: Option<String>,
    /// Likely primary clock input port on `suggested_top_module` (e.g. "clk").
    pub suggested_clock_port: Option<String>,
    /// All clock-like input ports detected on `suggested_top_module` (used for multi-clock SDC warnings).
    #[serde(default)]
    pub detected_clocks: Vec<String>,
    /// Parameters declared on `suggested_top_module`.
    pub top_parameters: Vec<RtlParameterInfo>,
    /// Rough sum of input/output port widths on `suggested_top_module` (for floorplan warnings).
    pub estimated_io_pins: Option<u32>,
    /// All non-testbench module names discovered across scanned RTL files.
    pub detected_modules: Vec<String>,
    /// Top-level ports declared on `suggested_top_module` (for Padring "Import RTL Ports").
    #[serde(default)]
    pub top_ports: Vec<RtlPortInfo>,
    /// Submodule/macro instances instantiated inside `suggested_top_module` (for Floorplan macro placement).
    #[serde(default)]
    pub macro_instances: Vec<RtlMacroInstance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportFilelistRequest {
    /// Workspace-relative path to a `.f` filelist.
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportFilelistResponse {
    /// Resolved workspace-relative source files in exact filelist order.
    pub source_files: Vec<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportFilesRequest {
    /// Host absolute paths (desktop mode) or workspace-relative paths to copy into `target_dir`.
    pub source_paths: Vec<String>,
    /// Destination directory relative to the active workspace root (e.g. "rtl").
    pub target_dir: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportFilesResponse {
    /// Workspace-relative paths of copied files (recursively expanded for directories).
    pub imported_paths: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightRequest {
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightIssue {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub title: String,
    pub detail: String,
    pub quick_fix: Option<QuickFix>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreflightResponse {
    pub issues: Vec<PreflightIssue>,
    /// False if any issue has `DiagnosticSeverity::Error`.
    pub ready: bool,
}

// --- 3. Workspace Maintenance Utilities ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanWorkResponse {
    pub cleaned: bool,
    pub removed_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevealPathResponse {
    pub revealed: bool,
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_report_and_rtl_scan_roundtrip_json() {
        let report = DesignReport {
            project_id: "mychip".into(),
            backend_id: "orfs".into(),
            stage: Some("finish".into()),
            power: Some(PowerBreakdown {
                internal_mw: Some(4.2),
                switching_mw: Some(3.1),
                leakage_mw: Some(0.05),
                total_mw: Some(7.35),
            }),
            critical_paths: vec![TimingPath {
                rank: 1,
                path_type: "setup".into(),
                startpoint: "u_frontend/reg_q".into(),
                endpoint: "u_fifo/mem_d".into(),
                clock_group: Some("core_clock".into()),
                corner: None,
                slack_ns: -0.15,
                arrival_ns: Some(10.15),
                required_ns: Some(10.0),
                logic_levels: Some(9),
            }],
            hierarchy_area: vec![ModuleAreaEntry {
                module_name: "sync_fifo".into(),
                instance_count: 640,
                sequential_count: Some(512),
                area_um2: Some(18200.5),
                area_pct: Some(42.3),
            }],
            ..Default::default()
        };
        let encoded = serde_json::to_string(&report).unwrap();
        let decoded: DesignReport = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.critical_paths.len(), 1);
        assert_eq!(decoded.critical_paths[0].path_type, "setup");
        assert_eq!(decoded.hierarchy_area[0].module_name, "sync_fifo");
    }
}
