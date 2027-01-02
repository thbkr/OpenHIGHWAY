//! v0.3.4 shared contracts for:
//! 1. High-Speed RTL Simulation, Build Profiles, Functional Gate-Level Sim (GLS), & Per-TB Profiles
//! 2. One-Click RTL Lint (`verilator --lint-only`)
//! 3. One-Click Post-ORFS LVS (`Magic + Netgen`)
//! 4. Off-Screen Waveform Edge Navigation (`find_waveform_edge`)

use serde::{Deserialize, Serialize};

use crate::{DiagnosticSeverity, ProjectManifest, RtlSimulator};

// --- 1. Simulation Modes, Build Profiles, Saved Per-TB Profiles & Cancellation ---

/// Target netlist abstraction level for simulation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimMode {
    /// Standard RTL Verilog/SystemVerilog sources.
    #[default]
    Rtl,
    /// Post-synthesis gate-level netlist (`1_synth.v` / `1_2_yosys.v`) + PDK stdcell Verilog models.
    PostSynth,
    /// Post-P&R gate-level netlist (`6_final.v`) + PDK stdcell Verilog models.
    PostPnr,
}

/// Trade-off between C++ compile speed and long-regression runtime speed (Verilator).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimBuildProfile {
    /// Rapid edit-compile-debug (`-CFLAGS "-O0"`).
    #[default]
    FastDebug,
    /// Optimized binary for long regressions (`-O3`).
    FastRun,
}

/// Saved per-testbench simulation configuration persisted inside `.ohw` (`ProjectManifest.sim_profiles`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimProfile {
    pub testbench_file: String,
    #[serde(default)]
    pub top_module: Option<String>,
    pub simulator: RtlSimulator,
    #[serde(default)]
    pub sim_mode: SimMode,
    #[serde(default)]
    pub build_profile: SimBuildProfile,
    #[serde(default)]
    pub plusargs: Vec<String>,
    #[serde(default)]
    pub source_files_override: Option<Vec<String>>,
    #[serde(default)]
    pub extra_sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelSimResponse {
    pub cancelled: bool,
}

// --- 2. One-Click RTL Lint (`verilator --lint-only`) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlLintRequest {
    pub project: ProjectManifest,
    /// Optional explicit workspace-relative files to lint; defaults to `project.source_files` when empty.
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlLintIssue {
    pub severity: DiagnosticSeverity,
    /// Tool rule code (e.g. `"LATCH"`, `"WIDTH"`, `"MULTIDRIVEN"`, `"BLKSEQ"`, `"PINMISSING"`, `"UNUSED"`).
    pub code: String,
    pub file_path: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlLintResponse {
    pub tool_used: String,
    pub duration_ms: u64,
    pub passed: bool,
    pub error_count: u32,
    pub warning_count: u32,
    pub issues: Vec<RtlLintIssue>,
    pub raw_output: String,
}

// --- 3. One-Click Post-ORFS LVS (`Magic + Netgen`) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLvsRequest {
    pub project: ProjectManifest,
    /// Optional workspace-relative `.gds` path; defaults to latest `6_final.gds` when omitted.
    #[serde(default)]
    pub gds_path: Option<String>,
    /// Optional workspace-relative gate netlist `.v` path; defaults to power-pin-inclusive netlist from `6_final.odb`.
    #[serde(default)]
    pub netlist_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LvsMismatch {
    /// `"net"`, `"pin"`, `"device"`, `"property"`, `"subcircuit"`, or `"other"`.
    pub kind: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LvsResult {
    /// `false` for virtual/educational PDKs without foundry Magic techfiles (e.g. `nangate45`, `asap7`).
    pub supported: bool,
    pub passed: bool,
    /// Mapped Magic/Netgen PDK name (e.g. `sky130hd` -> `"sky130A"`).
    pub pdk_mapped: Option<String>,
    pub error_count: u64,
    pub matched_nets: Option<u64>,
    pub matched_devices: Option<u64>,
    pub mismatches: Vec<LvsMismatch>,
    /// Workspace-relative path to the raw Netgen report (`lvs.rpt`) for 1-click viewing.
    pub report_path: Option<String>,
    pub duration_ms: u64,
    pub detail: String,
    /// Flow `run_id` whose final layout this LVS verified, when known (v0.9.10+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Project `sources_fingerprint` at the time LVS ran, for Outdated detection (v0.9.10+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 4. Waveform Edge Navigation (`find_waveform_edge`) ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeDirection {
    Prev,
    Next,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformEdgeRequest {
    pub document_id: String,
    pub signal_id: String,
    pub from_x: f64,
    pub direction: EdgeDirection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformEdgeResponse {
    pub found: bool,
    pub x: Option<f64>,
    pub value: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_mode_and_build_profile_defaults_roundtrip() {
        let json = r#"{
            "testbench_file": "sim/tb_frontend_core.sv",
            "simulator": "auto"
        }"#;
        let profile: SimProfile = serde_json::from_str(json).unwrap();
        assert_eq!(profile.sim_mode, SimMode::Rtl);
        assert_eq!(profile.build_profile, SimBuildProfile::FastDebug);
        assert!(profile.plusargs.is_empty());

        let edge_req: WaveformEdgeRequest = serde_json::from_str(
            r#"{"document_id":"sim.vcd","signal_id":"tb.clk","from_x":100.0,"direction":"next"}"#,
        )
        .unwrap();
        assert_eq!(edge_req.direction, EdgeDirection::Next);
    }

    #[test]
    fn lvs_and_lint_responses_roundtrip() {
        let lvs = LvsResult {
            supported: true,
            passed: true,
            pdk_mapped: Some("sky130A".into()),
            error_count: 0,
            matched_nets: Some(420),
            matched_devices: Some(1200),
            mismatches: vec![],
            report_path: Some("outputs/lvs/lvs.rpt".into()),
            duration_ms: 4820,
            detail: "Circuits match uniquely.".into(),
            run_id: Some("run-20261230-1".into()),
            sources_fingerprint: Some("a".repeat(64)),
        };
        let decoded: LvsResult =
            serde_json::from_str(&serde_json::to_string(&lvs).unwrap()).unwrap();
        assert!(decoded.passed);
        assert_eq!(decoded.pdk_mapped.as_deref(), Some("sky130A"));
        assert_eq!(decoded.run_id.as_deref(), Some("run-20261230-1"));
        assert_eq!(decoded.sources_fingerprint.as_deref(), Some("a".repeat(64).as_str()));

        let legacy: LvsResult = serde_json::from_str(
            r#"{"supported":true,"passed":true,"pdk_mapped":null,"error_count":0,"matched_nets":null,"matched_devices":null,"mismatches":[],"report_path":null,"duration_ms":10,"detail":"ok"}"#,
        )
        .unwrap();
        assert_eq!(legacy.run_id, None);
        assert_eq!(legacy.sources_fingerprint, None);

        let lint = RtlLintResponse {
            tool_used: "verilator".into(),
            duration_ms: 410,
            passed: false,
            error_count: 1,
            warning_count: 2,
            issues: vec![RtlLintIssue {
                severity: DiagnosticSeverity::Warning,
                code: "LATCH".into(),
                file_path: Some("sources/fsm.sv".into()),
                line: Some(42),
                column: Some(9),
                message: "Latch inferred for signal 'next_state'".into(),
                snippet: None,
            }],
            raw_output: String::new(),
        };
        let lint_dec: RtlLintResponse =
            serde_json::from_str(&serde_json::to_string(&lint).unwrap()).unwrap();
        assert_eq!(lint_dec.issues[0].code, "LATCH");
    }
}
