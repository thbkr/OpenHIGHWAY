//! v0.3 shared contracts for:
//! 1. Unified Digital (VCD/FST) & Analog (SPICE .raw/.csv) Waveform Viewer + RTL Simulation
//! 2. Parallel Parameter Sweep & Pareto Front Explorer
//! 3. LibreLane 6-stage Flow IDs
//! 4. Rule-Based Error Diagnostics & 1-Click Quick-Fix

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::{ExecutionTargetConfig, LogLine, ProjectManifest, RunMetrics};

/// Built-in synthetic waveform document ID available without running external simulators.
pub const DEMO_WAVEFORM_ID: &str = "demo_waveform";

/// Canonical 6-stage node IDs for LibreLane v0.3 multi-stage flows (aligned with ORFS UX).
pub const LIBRELANE_STAGE_IDS: [&str; 6] = [
    "synth",
    "floorplan",
    "place",
    "cts",
    "route",
    "signoff",
];

// --- 1. Unified Waveform Viewer & RTL Simulation ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveformFormat {
    Vcd,
    Fst,
    SpiceRaw,
    Csv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveformDomain {
    Digital,
    Analog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    Wire,
    Reg,
    Integer,
    Real,
    Voltage,
    Current,
    Frequency,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformSignalInfo {
    /// Unique hierarchical identifier (e.g. "tb.dut.count" or "tran1.v(out)").
    pub id: String,
    /// Parent hierarchy/analysis scope (e.g. "tb.dut" or "tran1").
    pub scope: String,
    /// Leaf signal name (e.g. "count" or "v(out)").
    pub name: String,
    /// Bit width for digital buses (1 for scalar digital or analog signals).
    pub bit_width: u32,
    pub kind: SignalKind,
    pub domain: WaveformDomain,
    pub unit: Option<String>,
}

/// Metadata returned when opening a waveform file (without transferring raw samples).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformInfo {
    pub document_id: String,
    pub format: WaveformFormat,
    /// Axis label (e.g. "Time" or "Frequency").
    pub x_axis_label: String,
    /// Unit for all X coordinates in queries and responses (e.g. "ns", "ps", "s", "Hz").
    pub x_unit: String,
    /// True for SPICE AC frequency sweeps; false for linear time-domain waveforms.
    pub x_is_log: bool,
    /// Full X domain `[min_x, max_x]` in `x_unit`.
    pub x_bounds: [f64; 2],
    pub signals: Vec<WaveformSignalInfo>,
}

/// Waveform file discovered inside a project workspace or `.openhighway-work/<project_id>/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformArtifact {
    pub path: String,
    pub label: String,
    pub format: WaveformFormat,
    pub size_bytes: u64,
    pub modified_at: Option<DateTime<Utc>>,
}

/// Viewport query sent from UI canvas to Rust waveform engine.
/// Raw millions-of-samples traces NEVER cross IPC — Rust returns downsampled buckets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformQueryRequest {
    pub document_id: String,
    pub signal_ids: Vec<String>,
    /// Visible viewport `[x_min, x_max]` in `WaveformInfo.x_unit`.
    pub x_range: [f64; 2],
    /// Target bucket count matching canvas pixel width (clamped 64..=4096 by backend).
    pub max_buckets: u32,
    /// Optional exact cursor X positions (e.g. `[cursor_a, cursor_b]`) evaluated against the
    /// full-resolution trace so zoomed-out A/B cursor readouts are exact (`#M16`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cursor_x: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalTransition {
    pub x: f64,
    /// Canonical logic/bit string (e.g. "0", "1", "x", "z", "01011010").
    pub value: String,
    /// True when multiple transitions collapsed inside a single pixel bucket (draw hatched busy region).
    pub is_multi: bool,
}

/// Min/Max envelope bucket for lossless analog glitch/spike visualization at any zoom level.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogBucket {
    pub x: f64,
    pub min: f64,
    pub max: f64,
    pub first: f64,
    pub last: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "domain", rename_all = "snake_case")]
pub enum WaveformSeries {
    Digital {
        signal_id: String,
        bit_width: u32,
        /// Value active immediately before `x_range[0]`, if known.
        initial_value: Option<String>,
        transitions: Vec<DigitalTransition>,
    },
    Analog {
        signal_id: String,
        unit: Option<String>,
        /// Auto-computed `[min_y, max_y]` across the queried range for quick Y scaling.
        y_bounds: [f64; 2],
        buckets: Vec<AnalogBucket>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformQueryResponse {
    pub document_id: String,
    pub x_range: [f64; 2],
    pub series: Vec<WaveformSeries>,
    /// Exact full-resolution signal values at each requested `cursor_x`, keyed by `signal_id`.
    /// Digital signals return canonical bit strings (`"0"`, `"1"`, `"01011010"`); analog signals
    /// return decimal floats (`v.to_string()`), or `None` when outside the trace domain (`#M16`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub cursor_values: std::collections::BTreeMap<String, Vec<Option<String>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RtlSimulator {
    Auto,
    Iverilog,
    Verilator,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlSimRequest {
    pub project: ProjectManifest,
    /// Workspace-relative path to a Verilog/SystemVerilog testbench file.
    pub testbench_file: String,
    /// Optional testbench top module name; auto-detected when omitted.
    pub top_module: Option<String>,
    pub simulator: RtlSimulator,
    /// Additional RTL/header files beyond `project.source_files`.
    #[serde(default)]
    pub extra_sources: Vec<String>,
    /// Runtime simulator plusargs (e.g. "+DUMP_VCD", "+N_CYCLES=1000").
    #[serde(default)]
    pub plusargs: Vec<String>,
    /// Optional explicit subset of design source files to compile instead of all `project.source_files`
    /// (prevents duplicate-module errors with unit testbenches or stubs).
    #[serde(default)]
    pub source_files_override: Option<Vec<String>>,
    /// Abstraction level to simulate (`rtl`, `post_synth`, or `post_pnr`).
    #[serde(default)]
    pub sim_mode: crate::SimMode,
    /// Compiler optimization profile (`fast_debug` vs `fast_run`).
    #[serde(default)]
    pub build_profile: crate::SimBuildProfile,
    /// Force clean rebuild ignoring cached Verilator object directory.
    #[serde(default)]
    pub clean_build: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlSimResult {
    pub succeeded: bool,
    pub simulator_used: String,
    pub duration_ms: u64,
    /// Workspace-relative `.vcd` / `.fst` produced by the simulation, if any.
    pub waveform_path: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
    /// True if a cached compiled binary was reused (skipping recompilation).
    #[serde(default)]
    pub cache_hit: bool,
    /// Abstraction level actually simulated.
    #[serde(default)]
    pub sim_mode_used: crate::SimMode,
    /// True when simulating a post-synth/post-PnR netlist that predates newer RTL source edits (`#120`).
    #[serde(default)]
    pub stale_netlist: bool,
    /// Non-fatal simulation warnings (such as stale gate-level netlist warnings).
    #[serde(default)]
    pub warnings: Vec<String>,
}

// --- 2. Parameter Sweep & Pareto Front Explorer ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepAxis {
    /// Config key from the backend's `ConfigSchema` (e.g. "clock_period_ns", "core_utilization").
    pub key: String,
    pub label: String,
    /// Ordered list of values to sweep along this axis.
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepRequest {
    pub project: ProjectManifest,
    pub name: String,
    pub axes: Vec<SweepAxis>,
    /// Optional concurrency limit across sweep points.
    pub max_parallel: Option<usize>,
    /// Optional partial target node ID (e.g. "synth" or "place") for fast early exploration.
    pub target_node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepPointStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepPoint {
    pub index: usize,
    pub label: String,
    pub overrides: BTreeMap<String, Value>,
    pub status: SweepPointStatus,
    pub run_id: Option<String>,
    pub metrics: Option<RunMetrics>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    /// True if this point lies on the default Pareto frontier among succeeded points.
    pub is_pareto: bool,
}

/// Persisted to `.openhighway-work/<project_id>/sweeps.json` and streamed via `AppEvent::SweepUpdated`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepRecord {
    pub sweep_id: String,
    pub project_id: String,
    pub name: String,
    pub backend_id: String,
    pub pdk: String,
    pub axes: Vec<SweepAxis>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub cancelled: bool,
    pub points: Vec<SweepPoint>,
}

// --- 4. Rule-Based Error Diagnostics & 1-Click Quick-Fix ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuickFixAction {
    SetConfig {
        key: String,
        value: Value,
        rerun_from_node: Option<String>,
    },
    SwitchTarget {
        target: ExecutionTargetConfig,
    },
    OpenFile {
        path: String,
        line: Option<u32>,
    },
    RunCommandHint {
        command: String,
    },
    /// Navigates directly to a specific UI panel/dialog (e.g. `"analog_setup"`, `"macro_packager"`, `"cosim"`, `"floorplan"`).
    OpenPanel {
        panel: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickFix {
    pub id: String,
    pub label: String,
    pub description: String,
    pub action: QuickFixAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowDiagnostic {
    pub id: String,
    /// Stable rule identifier (e.g. "orfs.routing_congestion", "timing.setup_violation").
    pub rule_id: String,
    pub severity: DiagnosticSeverity,
    pub node_id: Option<String>,
    pub title: String,
    pub summary: String,
    /// Matching log line or metric snippet explaining why the rule fired.
    pub evidence: Option<String>,
    pub file_path: Option<String>,
    pub line_number: Option<u32>,
    pub quick_fixes: Vec<QuickFix>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzeDiagnosticsRequest {
    pub project: ProjectManifest,
    pub logs: Vec<LogLine>,
    pub metrics: Option<RunMetrics>,
    pub failed_node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzeDiagnosticsResponse {
    pub diagnostics: Vec<FlowDiagnostic>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn waveform_series_tags_match_ts_contract() {
        let digital = WaveformSeries::Digital {
            signal_id: "tb.clk".into(),
            bit_width: 1,
            initial_value: Some("0".into()),
            transitions: vec![DigitalTransition {
                x: 5.0,
                value: "1".into(),
                is_multi: false,
            }],
        };
        let v = serde_json::to_value(&digital).unwrap();
        assert_eq!(v["domain"], "digital");
        assert_eq!(v["signal_id"], "tb.clk");

        let analog = WaveformSeries::Analog {
            signal_id: "tran1.v(out)".into(),
            unit: Some("V".into()),
            y_bounds: [0.0, 1.8],
            buckets: vec![AnalogBucket {
                x: 10.0,
                min: 0.1,
                max: 1.7,
                first: 0.2,
                last: 1.6,
            }],
        };
        let v = serde_json::to_value(&analog).unwrap();
        assert_eq!(v["domain"], "analog");
        assert_eq!(v["y_bounds"], json!([0.0, 1.8]));
    }

    #[test]
    fn quick_fix_action_tags_match_ts_contract() {
        let action = QuickFixAction::SetConfig {
            key: "core_utilization".into(),
            value: json!(45),
            rerun_from_node: Some("floorplan".into()),
        };
        let v = serde_json::to_value(&action).unwrap();
        assert_eq!(v["kind"], "set_config");
        assert_eq!(v["key"], "core_utilization");
        assert_eq!(v["rerun_from_node"], "floorplan");
    }
}
