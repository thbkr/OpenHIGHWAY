use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Digital PPA & Signoff summary parsed from ORFS / LibreLane reports.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DigitalMetrics {
    pub die_area_um2: Option<f64>,
    pub core_area_um2: Option<f64>,
    /// Gate-level standard cell area reported right after Synthesis (Yosys stat) in µm².
    #[serde(default)]
    pub synth_area_um2: Option<f64>,
    pub utilization_pct: Option<f64>,
    pub instance_count: Option<u64>,
    /// Number of sequential cells (flip-flops / latches) reported from Synthesis onward.
    #[serde(default)]
    pub sequential_count: Option<u64>,
    pub total_wirelength_um: Option<f64>,
    /// Worst Negative Slack (ns). Negative indicates setup violation.
    pub wns_ns: Option<f64>,
    /// Total Negative Slack (ns).
    pub tns_ns: Option<f64>,
    pub hold_wns_ns: Option<f64>,
    pub fmax_mhz: Option<f64>,
    pub total_power_mw: Option<f64>,
    pub drc_violations: Option<u64>,
    pub lvs_errors: Option<u64>,
    pub antenna_violations: Option<u64>,
}

/// Analog PVT corner specification summary parsed from ngspice runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalogCornerMetrics {
    pub corner_name: String,
    pub process: String,
    pub voltage_v: f64,
    pub temperature_c: f64,
    pub dc_gain_db: Option<f64>,
    pub ugbw_hz: Option<f64>,
    pub phase_margin_deg: Option<f64>,
    /// Small-signal AC gain margin in dB (positive indicates stable margin at -180 deg).
    #[serde(default)]
    pub gain_margin_db: Option<f64>,
    pub power_mw: Option<f64>,
    /// Integrated output/input RMS noise in microvolts when `.noise` analysis is enabled.
    #[serde(default)]
    pub integrated_noise_uvrms: Option<f64>,
    /// Number of MOSFETs operating outside saturation (cutoff/linear) in `.op` analysis.
    #[serde(default)]
    pub non_sat_mosfets: Option<u32>,
    pub passed: bool,
    pub custom_specs: BTreeMap<String, f64>,
    /// Human-readable failed specification explanations (e.g. `"dc_gain_db: 52.1 < 60"`, `"gian_db: not measured (did you mean dc_gain_db?)"`).
    #[serde(default)]
    pub failed_specs: Vec<String>,
    /// Corner-level warnings (e.g. fixed VDD supply ignoring corner voltage).
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunMetrics {
    pub digital: Option<DigitalMetrics>,
    pub analog_corners: Vec<AnalogCornerMetrics>,
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Persisted snapshot of a single flow run for Run-to-Run comparison in the PPA dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub label: String,
    pub project_id: String,
    pub backend_id: String,
    pub pdk: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_secs: Option<f64>,
    pub succeeded: bool,
    pub metrics: RunMetrics,
    /// Snapshot of the project configuration used for this run (for Run Comparison & 1-click Restore).
    #[serde(default)]
    pub config_snapshot: Option<crate::ConfigValues>,
    /// SHA-256 fingerprint of project sources & config at run start (for Outdated detection).
    #[serde(default)]
    pub sources_fingerprint: Option<String>,
    /// Target stage when this was a partial run (e.g. `"place"`), or `None` for a full flow run.
    #[serde(default)]
    pub target_node_id: Option<String>,
    /// Per-run archived/hardlinked layout artifact (`.gds`/`.def`) so historical runs open their own layout.
    #[serde(default)]
    pub layout_snapshot_path: Option<String>,
    /// Per-run archived `design_report.json` path so selecting a historical run shows that run's Design Report.
    #[serde(default)]
    pub report_snapshot_path: Option<String>,
    /// Simulation view (`schematic` vs `post_layout_pex`) recorded on analog runs for Pre/Post comparison badges.
    #[serde(default)]
    pub sim_view: Option<crate::AnalogSimView>,
    /// Snapshot of `project.floorplan` (die/core bounds, macro placements, IO pins) at run start for Restore Settings.
    /// `Some(empty FloorplanPlan)` (v0.9.10+) explicitly records that the run used automatic/empty floorplan settings;
    /// `None` (omitted in JSON) indicates a legacy pre-v0.9.10 record without a captured floorplan snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floorplan_snapshot: Option<crate::FloorplanPlan>,
}
