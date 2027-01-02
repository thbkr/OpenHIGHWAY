//! v0.6.0 shared contracts for Advanced Digital Signoff:
//! 1. Formal Logic Equivalence Checking (LEC: `eqy` / Yosys `equiv_*`)
//! 2. Multi-TB RTL Regression Runner & Code Coverage (`verilator --coverage-line --coverage-toggle`)
//! 3. Multi-Corner STA Matrix & IR Drop (PSM) Summaries (extended onto `DesignReport`)
//! 4. One-Click Foundry Tapeout Package (`.zip` + `tapeout_manifest.json` + `SHA256SUMS.txt`)

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{ProjectManifest, RtlSimulator, SimMode};

// --- 1. Formal Logic Equivalence Checking (LEC) ---

/// Gate-level netlist stage compared against golden RTL.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LecTargetStage {
    #[default]
    PostSynth,
    PostPnr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LecRequest {
    pub project: ProjectManifest,
    #[serde(default)]
    pub target_stage: LecTargetStage,
    /// Optional explicit workspace-relative gate netlist `.v` path; auto-resolved from stage when omitted.
    #[serde(default)]
    pub netlist_path: Option<String>,
    /// When `true` (default when `project.macros` is non-empty), blackboxes packaged sub-macros using `.bb.v` stubs for hierarchical SoC LEC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hierarchical_blackbox: Option<bool>,
    /// When `true` (default), feeds Yosys synthesis SVF/FSM encoding guidance into `eqy` / `yosys_equiv` when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_svf_guidance: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LecMismatch {
    pub signal: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LecResult {
    pub passed: bool,
    /// Verification backend used (`"eqy"` or `"yosys_equiv"`).
    pub engine: String,
    pub target_stage: LecTargetStage,
    pub netlist_path: String,
    pub checked_points: u64,
    pub unproven_points: u64,
    #[serde(default)]
    pub mismatches: Vec<LecMismatch>,
    /// Workspace-relative path to the saved LEC log/report (e.g. `.openhighway-work/<id>/lec/lec_post_synth.rpt`).
    pub report_path: Option<String>,
    pub duration_ms: u64,
    pub detail: String,
    /// Hard macro cells blackboxed during hierarchical LEC (v0.9.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blackboxed_macros: Vec<String>,
    /// Whether synthesis SVF/FSM encoding guidance was applied during proof (v0.9.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svf_guidance_used: Option<bool>,
    /// Stage-scoped LEC input fingerprint (RTL + target netlist + macro stubs) for `#148` Outdated detection (v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 2. Multi-TB Regression Runner & Verilator Code Coverage ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressionTestItem {
    pub testbench_file: String,
    #[serde(default)]
    pub top_module: Option<String>,
    pub simulator: RtlSimulator,
    #[serde(default)]
    pub sim_mode: SimMode,
    #[serde(default)]
    pub plusargs: Vec<String>,
    #[serde(default)]
    pub source_files_override: Option<Vec<String>>,
    #[serde(default)]
    pub extra_sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressionRequest {
    pub project: ProjectManifest,
    /// Ordered testbenches to execute. When empty, runs `project.sim_profiles` (or detected `project.sim_files`).
    #[serde(default)]
    pub tests: Vec<RegressionTestItem>,
    /// When `true`, compiles Verilator runs with `--coverage-line --coverage-toggle` and merges coverage.
    #[serde(default)]
    pub collect_coverage: bool,
    /// Optional parallel worker limit (clamped `1..=16` by backend).
    #[serde(default)]
    pub max_parallel: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCoverageEntry {
    pub file_path: String,
    pub lines_hit: u32,
    pub lines_total: u32,
    pub line_pct: f64,
    pub toggles_hit: u32,
    pub toggles_total: u32,
    pub toggle_pct: f64,
    /// Sorted 1-based line numbers with zero hits so UI can jump straight to uncovered lines in CodeMirror.
    #[serde(default)]
    pub uncovered_lines: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverageSummary {
    pub total_lines_hit: u32,
    pub total_lines: u32,
    pub line_coverage_pct: f64,
    pub total_toggles_hit: u32,
    pub total_toggles: u32,
    pub toggle_coverage_pct: f64,
    pub files: Vec<FileCoverageEntry>,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressionTestOutcome {
    /// 1-based test index.
    pub index: u32,
    pub testbench_file: String,
    pub top_module: Option<String>,
    pub simulator_used: String,
    /// `"pending"`, `"running"`, `"passed"`, `"failed"`, or `"cancelled"`.
    pub status: String,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    pub waveform_path: Option<String>,
}

/// Persisted to `.openhighway-work/<project_id>/regressions.json` and streamed via `AppEvent::RegressionUpdated`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressionRecord {
    pub reg_id: String,
    pub project_id: String,
    pub collect_coverage: bool,
    pub total_tests: u32,
    pub completed_tests: u32,
    pub passed_tests: u32,
    pub failed_tests: u32,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub cancelled: bool,
    pub results: Vec<RegressionTestOutcome>,
    #[serde(default)]
    pub coverage: Option<CoverageSummary>,
}

// --- 3. Multi-Corner STA & IR Drop (PSM) Summaries (Attached to DesignReport) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaCornerSummary {
    pub corner_name: String,
    pub setup_wns_ns: Option<f64>,
    pub setup_tns_ns: Option<f64>,
    pub hold_wns_ns: Option<f64>,
    pub hold_tns_ns: Option<f64>,
    pub max_slew_violations: Option<u64>,
    pub max_cap_violations: Option<u64>,
    pub total_power_mw: Option<f64>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IrDropNetSummary {
    pub net_name: String,
    pub corner_name: Option<String>,
    pub supply_v: Option<f64>,
    /// Worst static IR voltage drop in millivolts (mV).
    pub worst_drop_mv: f64,
    /// Average static IR voltage drop in millivolts (mV), when reported.
    pub avg_drop_mv: Option<f64>,
    /// Worst drop percentage relative to `supply_v` (`0.0..=100.0`).
    pub drop_pct: Option<f64>,
    /// `true` when `drop_pct <= 5.0` (standard signoff budget) or no violation threshold exceeded.
    pub passed: bool,
}

// --- 4. One-Click Foundry Tapeout Package Export (`.zip`) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeoutExportRequest {
    pub project: ProjectManifest,
    /// Optional workspace-relative `.zip` path; defaults to `outputs/<top>_tapeout_<timestamp>.zip`.
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default = "default_true")]
    pub include_netlists: bool,
    #[serde(default = "default_true")]
    pub include_reports: bool,
    #[serde(default)]
    pub include_sources: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeoutArtifactEntry {
    /// `"gds"`, `"lef"`, `"netlist"`, `"parasitics"`, `"report"`, `"manifest"`, or `"source"`.
    pub category: String,
    pub archive_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeoutChecklistItem {
    pub name: String,
    /// `"pass"`, `"warn"`, `"fail"`, or `"missing"`.
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeoutExportResponse {
    pub zip_path: String,
    pub size_bytes: u64,
    pub archive_sha256: String,
    /// `true` when Final GDSII exists and no checklist item has status `"fail"`.
    pub ready_for_tapeout: bool,
    pub checklist: Vec<TapeoutChecklistItem>,
    pub files: Vec<TapeoutArtifactEntry>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lec_stage_and_tapeout_defaults_roundtrip() {
        let stage: LecTargetStage = serde_json::from_str("\"post_pnr\"").unwrap();
        assert_eq!(stage, LecTargetStage::PostPnr);
        assert_eq!(LecTargetStage::default(), LecTargetStage::PostSynth);

        let entry = FileCoverageEntry {
            file_path: "rtl/core.sv".into(),
            lines_hit: 85,
            lines_total: 100,
            line_pct: 85.0,
            toggles_hit: 40,
            toggles_total: 50,
            toggle_pct: 80.0,
            uncovered_lines: vec![12, 47, 98],
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: FileCoverageEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.uncovered_lines, vec![12, 47, 98]);
    }
}
