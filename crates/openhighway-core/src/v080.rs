//! v0.8.0 shared contracts for Full-Chip Mixed-Signal Co-Simulation, I/O Padring Planner,
//! Lab HPC / Slurm Cockpit, and Smart Adaptive PPA Auto-Tuner:
//! 1. Mixed-Signal True Co-Simulation (`ngspice d_cosim` + Verilator A/D & D/A bridges)
//! 2. Full-Chip I/O Padring & Bondpad Planner (attached to `FloorplanPlan.padring`)
//! 3. Lab HPC / Slurm Cluster Queue & Resource Monitor + Job Cancellation
//! 4. Smart Adaptive PPA Auto-Tuner & Auto-Closure Loop

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::{
    ExecutionTargetConfig, FloorplanIssue, PinEdge, ProjectManifest, RunMetrics, SweepPointStatus,
};

// --- 1. Mixed-Signal True Co-Simulation (`ngspice d_cosim` + Verilator) ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgePinDirection {
    /// Analog SPICE node drives a digital RTL input via XSPICE `adc_bridge`.
    AnalogToDigital,
    /// Digital RTL output drives an analog SPICE node via XSPICE `dac_bridge`.
    DigitalToAnalog,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixedSignalBridgePin {
    /// Digital RTL port name on `digital_top` (e.g. `"comp_in"` or `"dac_code"`).
    pub name: String,
    /// SPICE netlist node name (or base prefix `<node>_0..<width-1>` when `bit_width > 1`).
    pub analog_node: String,
    pub direction: BridgePinDirection,
    #[serde(default = "default_one")]
    pub bit_width: u32,
    /// Optional per-pin supply override in volts for bridge logic levels.
    #[serde(default)]
    pub vdd_v: Option<f64>,
}

/// Persisted Mixed-Signal Co-Simulation configuration stored in `.ohw` under `project.cosim_setup`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MixedSignalCosimSetup {
    #[serde(default)]
    pub digital_top: Option<String>,
    #[serde(default)]
    pub digital_sources: Vec<String>,
    #[serde(default)]
    pub analog_netlist: Option<String>,
    #[serde(default)]
    pub bridges: Vec<MixedSignalBridgePin>,
    #[serde(default)]
    pub vdd_v: Option<f64>,
    #[serde(default)]
    pub v_il_v: Option<f64>,
    #[serde(default)]
    pub v_ih_v: Option<f64>,
    #[serde(default)]
    pub t_rise_ns: Option<f64>,
    #[serde(default)]
    pub t_fall_ns: Option<f64>,
    #[serde(default)]
    pub tran_step_ns: Option<f64>,
    #[serde(default)]
    pub tran_stop_ns: Option<f64>,
    #[serde(default)]
    pub corner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixedSignalCosimRequest {
    pub project: ProjectManifest,
    /// Digital RTL top module compiled into an XSPICE `d_cosim` shared library via Verilator.
    pub digital_top: String,
    /// Workspace-relative Verilog/SV sources; defaults to RTL files in `project.source_files` when empty.
    #[serde(default)]
    pub digital_sources: Vec<String>,
    /// Workspace-relative analog SPICE netlist or Xschem `.sch` circuit/testbench.
    pub analog_netlist: String,
    /// Explicit A/D & D/A bridge mappings between `digital_top` ports and SPICE nodes.
    pub bridges: Vec<MixedSignalBridgePin>,
    /// Nominal supply voltage (V) for default bridge thresholds (`v_il = 0.3*vdd`, `v_ih = 0.7*vdd`).
    #[serde(default = "default_vdd")]
    pub vdd_v: f64,
    #[serde(default)]
    pub v_il_v: Option<f64>,
    #[serde(default)]
    pub v_ih_v: Option<f64>,
    #[serde(default)]
    pub t_rise_ns: Option<f64>,
    #[serde(default)]
    pub t_fall_ns: Option<f64>,
    pub tran_step_ns: f64,
    pub tran_stop_ns: f64,
    /// Optional PVT corner (e.g. `"tt_25c"`) when PDK device models are enabled.
    #[serde(default)]
    pub corner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MixedSignalCosimResult {
    pub succeeded: bool,
    /// Co-simulation engine used (e.g. `"ngspice_d_cosim"`).
    pub engine: String,
    pub duration_ms: u64,
    /// Workspace-relative unified `.raw` waveform containing synchronized analog & digital bridge traces.
    pub waveform_path: Option<String>,
    /// Workspace-relative generated co-simulation wrapper SPICE deck.
    pub bridge_spice_path: Option<String>,
    #[serde(default)]
    pub digital_signals: Vec<String>,
    #[serde(default)]
    pub analog_signals: Vec<String>,
    #[serde(default)]
    pub measurements: BTreeMap<String, f64>,
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// SHA-256 project/input fingerprint at co-simulation start so UI can show an Outdated badge after edits (`#113`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
}

// --- 2. Full-Chip I/O Padring & Bondpad Planner ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadRole {
    DigitalIn,
    DigitalOut,
    DigitalInout,
    AnalogIo,
    VddCore,
    VssCore,
    VddIo,
    VssIo,
    Avdd,
    Avss,
    Corner,
    Spacer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PadPlacement {
    pub instance_name: String,
    pub edge: PinEdge,
    pub order: u32,
    pub role: PadRole,
    /// Core signal/port name connected to this pad (`None` for power/ground/spacer/corner pads).
    #[serde(default)]
    pub signal_name: Option<String>,
    /// Optional explicit PDK IO pad cell override (auto-resolved from PDK pad library when omitted).
    #[serde(default)]
    pub cell_name: Option<String>,
    #[serde(default = "default_true")]
    pub bondpad: bool,
}

/// Full-chip I/O padring plan persisted inside `FloorplanPlan.padring`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PadringPlan {
    #[serde(default)]
    pub enabled: bool,
    pub die_width_um: f64,
    pub die_height_um: f64,
    /// Distance from die edge to inner core boundary in micrometers (e.g. `200.0`).
    pub pad_ring_margin_um: f64,
    #[serde(default)]
    pub pad_pitch_um: Option<f64>,
    #[serde(default)]
    pub corner_cell: Option<String>,
    #[serde(default)]
    pub pads: Vec<PadPlacement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PadringGenerateRequest {
    pub project: ProjectManifest,
    /// Optional explicit padring override; falls back to `project.floorplan.padring` when omitted.
    #[serde(default)]
    pub padring: Option<PadringPlan>,
    /// Optional workspace-relative output folder; defaults to `padring`.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// When `false`, validates and previews generated files without writing to disk.
    #[serde(default = "default_true")]
    pub write_files: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PadringGenerateResponse {
    pub valid: bool,
    pub issues: Vec<FloorplanIssue>,
    pub wrapper_verilog_path: String,
    pub padring_tcl_path: String,
    pub pin_map_path: String,
    /// Generated file previews keyed by relative path.
    pub files: BTreeMap<String, String>,
    pub pad_count: u32,
    pub core_bounds_um: [f64; 4],
}

// --- 3. Lab HPC / Slurm Cockpit ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmStatusRequest {
    pub target: ExecutionTargetConfig,
    /// When `true` (default), filters `squeue` to the connected user's jobs.
    #[serde(default = "default_true")]
    pub user_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmPartitionInfo {
    pub name: String,
    pub state: String,
    pub nodes_total: u32,
    pub nodes_idle: u32,
    pub nodes_allocated: u32,
    pub cpus_total: u32,
    pub cpus_idle: u32,
    #[serde(default)]
    pub max_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmJobInfo {
    pub job_id: String,
    pub name: String,
    pub user: String,
    pub partition: String,
    pub state: String,
    pub elapsed: String,
    #[serde(default)]
    pub time_limit: Option<String>,
    pub nodes: u32,
    pub cpus: u32,
    pub reason_or_nodelist: String,
    pub is_openhighway: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmClusterStatus {
    pub available: bool,
    #[serde(default)]
    pub cluster_name: Option<String>,
    pub host: String,
    pub checked_at: DateTime<Utc>,
    #[serde(default)]
    pub partitions: Vec<SlurmPartitionInfo>,
    #[serde(default)]
    pub jobs: Vec<SlurmJobInfo>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmCancelRequest {
    pub target: ExecutionTargetConfig,
    pub job_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlurmCancelResponse {
    pub job_id: String,
    pub cancelled: bool,
    pub detail: String,
}

// --- 4. Smart Adaptive PPA Auto-Tuner & Auto-Closure ---

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoTuneObjective {
    #[default]
    CloseTiming,
    MaxFmax,
    MinArea,
    MinPower,
    BalancedPpa,
    /// Analog SPICE: satisfy all configured specs across PVT corners with maximum worst-case margin.
    MeetSpecs,
    /// Analog SPICE: maximize worst-case `dc_gain_db` across PVT corners.
    MaxGain,
    /// Analog SPICE: maximize worst-case `ugbw_hz` across PVT corners.
    MaxBandwidth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoTuneKnob {
    pub key: String,
    pub label: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoTuneRequest {
    pub project: ProjectManifest,
    #[serde(default)]
    pub objective: AutoTuneObjective,
    /// Trial budget (clamped `2..=50` by backend, default `8`).
    #[serde(default = "default_trials")]
    pub max_trials: u32,
    /// Optional explicit knobs; backend picks sensible defaults for ORFS/LibreLane when empty.
    /// For SPICE projects, `.param` knobs use keys prefixed with `"param."` (e.g. `"param.W_in"`).
    #[serde(default)]
    pub knobs: Vec<AutoTuneKnob>,
    /// Optional partial target node ID (e.g. `"place"` or `"route"`).
    #[serde(default)]
    pub target_node_id: Option<String>,
    #[serde(default = "default_true")]
    pub require_drc_clean: bool,
    #[serde(default = "default_true")]
    pub require_timing_clean: bool,
    /// Analog SPICE constraint gate: require all configured PVT corners to pass `specs` (default `true`).
    #[serde(default = "default_true")]
    pub require_specs_met: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoTuneTrial {
    /// 1-based trial index.
    pub index: u32,
    pub overrides: BTreeMap<String, Value>,
    /// Human-readable explanation of why the optimizer selected these overrides.
    pub rationale: String,
    pub status: SweepPointStatus,
    pub score: Option<f64>,
    pub constraints_met: bool,
    pub metrics: Option<RunMetrics>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
}

/// Persisted to `.openhighway-work/<project_id>/autotune.json` and streamed via `AppEvent::AutoTuneUpdated`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoTuneRecord {
    pub tune_id: String,
    pub project_id: String,
    pub backend_id: String,
    pub pdk: String,
    pub objective: AutoTuneObjective,
    pub knobs: Vec<AutoTuneKnob>,
    pub max_trials: u32,
    pub completed_trials: u32,
    pub best_trial_index: Option<u32>,
    #[serde(default)]
    pub best_overrides: BTreeMap<String, Value>,
    pub converged: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub cancelled: bool,
    pub trials: Vec<AutoTuneTrial>,
}

fn default_true() -> bool {
    true
}

fn default_one() -> u32 {
    1
}

fn default_vdd() -> f64 {
    1.8
}

fn default_trials() -> u32 {
    8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosim_padring_and_autotune_defaults_roundtrip() {
        let pin: MixedSignalBridgePin = serde_json::from_str(
            r#"{"name":"comp_in","analog_node":"v_comp","direction":"analog_to_digital"}"#,
        )
        .unwrap();
        assert_eq!(pin.bit_width, 1);

        let pad: PadPlacement = serde_json::from_str(
            r#"{"instance_name":"u_pad_clk","edge":"south","order":0,"role":"digital_in","signal_name":"clk"}"#,
        )
        .unwrap();
        assert!(pad.bondpad);
        assert_eq!(pad.role, PadRole::DigitalIn);

        let obj: AutoTuneObjective = serde_json::from_str("\"balanced_ppa\"").unwrap();
        assert_eq!(obj, AutoTuneObjective::BalancedPpa);
    }
}
