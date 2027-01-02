//! v0.5.0 shared contracts for the Analog ADE Cockpit:
//! 1. Declarative multi-analysis SPICE setup (`OP`, `AC`, `Tran`, `DC`, `Noise`) & measurements
//! 2. Per-transistor DC operating-point (`.op`) inspector with saturation/headroom checks
//! 3. Multi-corner analog waveform overlay & synchronized Bode stability markers
//! 4. Parallel Monte Carlo mismatch/process yield analysis & histogram statistics
//! 5. Headless Xschem `.sch` SVG schematic preview

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{AnalogBucket, ProjectManifest};

// --- 1. Declarative Analog Analysis & Measurement Setup ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcSweepType {
    Dec,
    Oct,
    Lin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnalogAnalysisSpec {
    /// DC operating point (`.op`) with optional per-device MOSFET/BJT bias table extraction.
    Op {
        #[serde(default = "default_true")]
        include_device_table: bool,
    },
    /// Small-signal AC frequency sweep (`.ac <dec|oct|lin> <points> <start_hz> <stop_hz>`).
    Ac {
        sweep_type: AcSweepType,
        points: u32,
        start_hz: f64,
        stop_hz: f64,
        #[serde(default)]
        output_node: Option<String>,
    },
    /// Time-domain transient analysis (`.tran <step_ns>n <stop_ns>n ...`).
    Tran {
        step_ns: f64,
        stop_ns: f64,
        #[serde(default)]
        start_ns: Option<f64>,
        #[serde(default)]
        max_step_ns: Option<f64>,
    },
    /// DC transfer sweep (`.dc <source> <start> <stop> <step> [second_source ...]`).
    Dc {
        source: String,
        start: f64,
        stop: f64,
        step: f64,
        #[serde(default)]
        second_source: Option<String>,
        #[serde(default)]
        second_start: Option<f64>,
        #[serde(default)]
        second_stop: Option<f64>,
        #[serde(default)]
        second_step: Option<f64>,
    },
    /// Small-signal noise analysis (`.noise v(<out>[,<ref>]) <in_src> <sweep> <pts> <start> <stop>`).
    Noise {
        output_node: String,
        #[serde(default)]
        reference_node: Option<String>,
        input_source: String,
        sweep_type: AcSweepType,
        points: u32,
        start_hz: f64,
        stop_hz: f64,
    },
}

/// Structured SPICE `.meas` specification emitted by the SPICE backend when building a testbench.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogMeasurementSpec {
    /// Measurement identifier (e.g. `"slew_rate_v_us"`, `"vref_tc_ppm"`).
    pub name: String,
    /// Target analysis type (`"op"`, `"ac"`, `"tran"`, `"dc"`, `"noise"`).
    pub analysis: String,
    /// ngspice `.meas` clause following the name (e.g. `"find v(out) at=100n"`).
    pub expression: String,
    /// Optional display unit shown in tables and Monte Carlo histograms.
    #[serde(default)]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonteCarloMode {
    Mismatch,
    Process,
    Both,
}

/// Default Monte Carlo settings persisted in `.ohw` under `project.analog_setup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonteCarloConfig {
    pub trials: u32,
    pub seed: u64,
    /// Base PVT corner name (e.g. `"tt_25c"`).
    pub corner: String,
    pub mode: MonteCarloMode,
    #[serde(default)]
    pub max_parallel: Option<u32>,
}

/// Persisted ADE Explorer-style analog analysis setup stored on `ProjectManifest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnalogSetupConfig {
    #[serde(default)]
    pub analyses: Vec<AnalogAnalysisSpec>,
    #[serde(default)]
    pub measurements: Vec<AnalogMeasurementSpec>,
    #[serde(default)]
    pub monte_carlo: Option<MonteCarloConfig>,
    /// Active simulation netlist view (`schematic` Pre-Layout vs `post_layout_pex` Post-Layout).
    #[serde(default)]
    pub sim_view: crate::AnalogSimView,
    /// Optional workspace-relative `.gds` or `.mag` layout path for analog DRC/LVS/PEX & macro packaging.
    #[serde(default)]
    pub layout_path: Option<String>,
    /// Optional extracted PEX `.spice` netlist substituted for the DUT when `sim_view == PostLayoutPex`.
    #[serde(default)]
    pub pex_netlist_path: Option<String>,
    /// Last or preferred PEX extraction mode (`c_only` vs `rc`).
    #[serde(default)]
    pub pex_mode: Option<crate::PexMode>,
    /// Optional analog subcircuit/schematic top cell name (kept distinct from digital `project.top_module` in mixed-signal projects).
    #[serde(default)]
    pub top_cell: Option<String>,
}

// --- 2. Per-Device DC Operating Point (`.op`) Inspector ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalogDeviceType {
    Nmos,
    Pmos,
    Npn,
    Pnp,
    Diode,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatingRegion {
    Cutoff,
    Subthreshold,
    Linear,
    Saturation,
    ForwardActive,
    Reverse,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceOpEntry {
    /// Full hierarchical ngspice instance name (e.g. `"m.xm1.msky130_fd_pr__nfet_01v8"`).
    pub instance: String,
    /// Device model name (e.g. `"sky130_fd_pr__nfet_01v8"`).
    pub model: String,
    pub device_type: AnalogDeviceType,
    pub region: OperatingRegion,
    /// Drain/collector current in microamperes (µA).
    pub id_ua: Option<f64>,
    pub vgs_v: Option<f64>,
    pub vds_v: Option<f64>,
    pub vth_v: Option<f64>,
    pub vdsat_v: Option<f64>,
    /// Overdrive voltage `|Vgs| - |Vth|` in volts.
    pub vov_v: Option<f64>,
    /// Saturation headroom `|Vds| - |Vdsat|` in volts (negative means linear/triode).
    pub headroom_v: Option<f64>,
    /// Transconductance `gm` in microsiemens (µS).
    pub gm_us: Option<f64>,
    /// Output conductance `gds` in microsiemens (µS).
    pub gds_us: Option<f64>,
    /// Transconductance efficiency `gm / Id` in V^-1.
    pub gm_id: Option<f64>,
    /// Small-signal output resistance `1 / gds` in kΩ.
    pub ro_kohm: Option<f64>,
    /// Total gate capacitance `cgg` in femtofarads (fF), when reported by the device model.
    pub cgg_ff: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogOpReportRequest {
    pub project_id: String,
    /// Optional corner name (e.g. `"tt_25c"`). Defaults to the first corner with an OP dump.
    #[serde(default)]
    pub corner: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalogOpReport {
    pub project_id: String,
    pub corner: String,
    pub available_corners: Vec<String>,
    pub supply_v: Option<f64>,
    pub temperature_c: Option<f64>,
    pub total_power_mw: Option<f64>,
    pub devices: Vec<DeviceOpEntry>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Workspace-relative source netlist or schematic simulated to produce this OP report (prevents cross-circuit schematic probe collisions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// Simulated top cell / subcircuit name associated with this OP report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_cell: Option<String>,
}

// --- 3. Multi-Corner Waveform Overlay & Bode Stability Markers ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayTraceSource {
    /// Workspace-relative path to a `.raw` or `.csv` waveform artifact (e.g. `.openhighway-work/<id>/sim_tt_25c/ac.raw`).
    pub path: String,
    /// Human-readable curve label (e.g. `"tt_25c"`).
    pub label: String,
    /// Signal ID inside the waveform document (e.g. `"ac1.db(v(out))"`).
    pub signal_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformOverlayRequest {
    pub project_id: String,
    pub sources: Vec<OverlayTraceSource>,
    /// Optional visible `[x_min, x_max]` range. When omitted, uses the union domain across all sources.
    #[serde(default)]
    pub x_range: Option<[f64; 2]>,
    /// Target bucket count matching plot pixel width (clamped 64..=4096 by backend).
    pub max_buckets: u32,
    /// Optional cursor X positions (linear X-axis units, up to 16) for exact raw-sample interpolation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cursor_x: Vec<f64>,
}

/// Stability annotations automatically computed for AC magnitude (`db(...)`) curves when paired with phase.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodeStabilityMarkers {
    pub dc_gain_db: Option<f64>,
    pub ugbw_hz: Option<f64>,
    pub phase_margin_deg: Option<f64>,
    pub gain_margin_db: Option<f64>,
    pub phase_crossover_hz: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayTraceSeries {
    pub label: String,
    pub path: String,
    pub signal_id: String,
    pub unit: Option<String>,
    pub y_bounds: [f64; 2],
    pub buckets: Vec<AnalogBucket>,
    #[serde(default)]
    pub bode_markers: Option<BodeStabilityMarkers>,
    /// Exact interpolated trace values at `WaveformOverlayRequest::cursor_x` (parallel order; `None` outside trace domain).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cursor_values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformOverlayResponse {
    pub x_axis_label: String,
    pub x_unit: String,
    pub x_is_log: bool,
    /// Union full X domain across all overlaid sources.
    pub x_bounds: [f64; 2],
    /// Queried visible X range.
    pub x_range: [f64; 2],
    /// Union Y bounds across all returned traces for synchronized Y-axis scaling.
    pub y_bounds: [f64; 2],
    pub traces: Vec<OverlayTraceSeries>,
}

// --- 4. Parallel Monte Carlo Mismatch & Yield Analysis ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloRequest {
    pub project: ProjectManifest,
    /// Number of random trials to execute (clamped 2..=1000 by backend).
    pub trials: u32,
    /// Deterministic base seed so trial `i` receives a reproducible seed derived from `seed`.
    pub seed: u64,
    /// Base PVT corner name (e.g. `"tt_25c"`).
    pub corner: String,
    pub mode: MonteCarloMode,
    /// Optional concurrency cap; falls back to project `max_parallel` when omitted.
    #[serde(default)]
    pub max_parallel: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloTrial {
    /// 1-based trial index (`1..=total_trials`).
    pub index: u32,
    pub seed: u64,
    pub succeeded: bool,
    pub passed: bool,
    pub error: Option<String>,
    pub measurements: BTreeMap<String, f64>,
    #[serde(default)]
    pub raw_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloHistogramBin {
    pub low: f64,
    pub high: f64,
    pub count: u32,
    pub pass_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloSpecStats {
    pub name: String,
    pub unit: Option<String>,
    pub sample_count: u32,
    pub mean: f64,
    pub std_dev: f64,
    pub min: f64,
    pub max: f64,
    pub p05: f64,
    pub median: f64,
    pub p95: f64,
    pub sigma3_low: f64,
    pub sigma3_high: f64,
    pub limit_min: Option<f64>,
    pub limit_max: Option<f64>,
    pub passed_count: u32,
    pub yield_pct: f64,
    pub worst_trial_index: Option<u32>,
    pub bins: Vec<MonteCarloHistogramBin>,
}

/// Persisted to `.openhighway-work/<project_id>/monte_carlo.json` and streamed via `AppEvent::MonteCarloUpdated`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloRecord {
    pub mc_id: String,
    pub project_id: String,
    pub corner: String,
    pub mode: MonteCarloMode,
    pub seed: u64,
    pub total_trials: u32,
    pub completed_trials: u32,
    pub passed_trials: u32,
    pub overall_yield_pct: f64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub cancelled: bool,
    #[serde(default)]
    pub warning: Option<String>,
    pub stats: Vec<MonteCarloSpecStats>,
    pub trials: Vec<MonteCarloTrial>,
}

// --- 5. Built-in Xschem `.sch` SVG Schematic Preview ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchematicPreviewRequest {
    pub project: ProjectManifest,
    /// Workspace-relative path to a `.sch` schematic file.
    pub schematic_path: String,
    #[serde(default)]
    pub force_refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchematicPreviewResponse {
    pub schematic_path: String,
    /// Sanitized SVG markup safe for inline viewing (no `<script>` or inline event handlers).
    pub svg: String,
    pub cache_hit: bool,
    pub duration_ms: u64,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Interactive device/net hit-targets for clicking `.op` bias tooltips and adding nets to Waveforms (v0.9.0).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probes: Vec<crate::SchematicProbeTarget>,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analog_setup_round_trips_all_analysis_variants() {
        let setup = AnalogSetupConfig {
            analyses: vec![
                AnalogAnalysisSpec::Op {
                    include_device_table: true,
                },
                AnalogAnalysisSpec::Ac {
                    sweep_type: AcSweepType::Dec,
                    points: 20,
                    start_hz: 1.0,
                    stop_hz: 1e9,
                    output_node: Some("out".into()),
                },
                AnalogAnalysisSpec::Tran {
                    step_ns: 1.0,
                    stop_ns: 500.0,
                    start_ns: None,
                    max_step_ns: Some(2.0),
                },
                AnalogAnalysisSpec::Dc {
                    source: "Vin".into(),
                    start: 0.0,
                    stop: 1.8,
                    step: 0.01,
                    second_source: None,
                    second_start: None,
                    second_stop: None,
                    second_step: None,
                },
                AnalogAnalysisSpec::Noise {
                    output_node: "out".into(),
                    reference_node: None,
                    input_source: "Vin".into(),
                    sweep_type: AcSweepType::Dec,
                    points: 20,
                    start_hz: 10.0,
                    stop_hz: 1e8,
                },
            ],
            measurements: vec![AnalogMeasurementSpec {
                name: "slew_rate".into(),
                analysis: "tran".into(),
                expression: "trig v(out) val=0.3 rise=1 targ v(out) val=1.5 rise=1".into(),
                unit: Some("s".into()),
            }],
            monte_carlo: Some(MonteCarloConfig {
                trials: 50,
                seed: 42,
                corner: "tt_25c".into(),
                mode: MonteCarloMode::Mismatch,
                max_parallel: Some(4),
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&setup).unwrap();
        let parsed: AnalogSetupConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, setup);
    }

    #[test]
    fn op_analysis_defaults_include_device_table_to_true() {
        let parsed: AnalogAnalysisSpec = serde_json::from_str(r#"{"kind":"op"}"#).unwrap();
        assert_eq!(
            parsed,
            AnalogAnalysisSpec::Op {
                include_device_table: true
            }
        );
    }
}
