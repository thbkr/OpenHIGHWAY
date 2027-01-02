//! v1.2.0 shared contracts for:
//! 1. Interactive Critical Path & Gate-Level Schematic Viewer
//!    (`TimingPathSchematic`, `ModuleSchematicResponse`) with RTL & 2D/3D Layout cross-probing
//! 2. Digital + Analog Run Diff (`RunDiffResponse`) with per-corner Setup/Hold ΔSlack,
//!    endpoint-to-endpoint critical path deltas, config/floorplan diff, and automatic
//!    same-fingerprint Seed-Noise confidence band detection

use serde::{Deserialize, Serialize};

// --- 1. Interactive Critical Path & Gate-Level Schematic Viewer ---

/// IEEE/standard-cell schematic symbol classification derived from cell name or port direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateSymbolKind {
    PortIn,
    PortOut,
    Dff,
    Latch,
    Buf,
    Inv,
    And,
    Nand,
    Or,
    Nor,
    Xor,
    Xnor,
    Mux,
    AoiOai,
    Adder,
    Macro,
    Combo,
}

/// One cell, flip-flop, macro, or top-level port along an OpenSTA timing path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicStageNode {
    /// Zero-based sequential position along the data path.
    pub index: u32,
    /// Instance name (e.g. `"u_fifo/place140"`) or top-level port name (e.g. `"rst_n"`).
    pub instance_name: String,
    /// Standard cell name (e.g. `"sky130_fd_sc_hd__buf_6"`) or `"in"`/`"out"` for ports.
    pub cell_type: String,
    pub symbol: GateSymbolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_pin: Option<String>,
    /// Signal transition at the stage output: `"rise"` (`^`) or `"fall"` (`v`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<String>,
    /// Incremental delay through this cell/stage in nanoseconds.
    pub cell_delay_ns: f64,
    /// Incoming interconnect/net delay to this stage's input pin in nanoseconds.
    #[serde(default)]
    pub net_delay_ns: f64,
    /// Cumulative arrival time at this stage's output pin in nanoseconds.
    pub arrival_ns: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slew_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_pf: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<u32>,
    /// Share (`0.0..=100.0`) of total data-path delay contributed by this stage (`cell_delay_ns + net_delay_ns`).
    pub delay_share_pct: f64,
    /// `true` for the dominant delay bottleneck stage(s) on this path.
    #[serde(default)]
    pub is_bottleneck: bool,
    /// Physical XY bounding box `[min_x, min_y, max_x, max_y]` in micrometers from placed DEF when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_bounds_um: Option<[f64; 4]>,
    /// Best-effort workspace-relative RTL source file matching this hierarchical instance/register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtl_file: Option<String>,
    /// 1-indexed line number inside `rtl_file` when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtl_line: Option<u32>,
}

/// Directed net connection between two consecutive stages on a critical timing path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicNetEdge {
    pub from_index: u32,
    pub to_index: u32,
    pub net_name: String,
    #[serde(default)]
    pub net_delay_ns: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fanout: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_pf: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slew_ns: Option<f64>,
    /// Manhattan distance in micrometers between placed DEF centroids of `from_index` and `to_index`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manhattan_um: Option<f64>,
}

/// Full stage-by-stage timing schematic reconstructed from an OpenSTA `report_checks` path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimingPathSchematic {
    /// Deterministic ID matching signoff overlay IDs (`"setup-1"`, `"hold-1"`, ...).
    pub path_id: String,
    pub rank: u32,
    /// `"setup"` or `"hold"`.
    pub path_type: String,
    pub startpoint: String,
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corner: Option<String>,
    pub slack_ns: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_ns: Option<f64>,
    /// Sum of data-path stage delays (excluding launch clock network) in nanoseconds.
    pub data_path_delay_ns: f64,
    pub logic_levels: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_line: Option<u32>,
    /// Workspace-relative `.def`/`.gds`/`.oas` layout document for 1-click 2D/3D cross-probing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_document: Option<String>,
    pub nodes: Vec<SchematicStageNode>,
    pub edges: Vec<SchematicNetEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathSchematicsRequest {
    pub project_id: String,
    /// Optional historical run ID; uses latest project reports when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Maximum number of critical paths returned (default `12`, clamped `1..=30`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_paths: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PathSchematicsResponse {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_document: Option<String>,
    pub paths: Vec<TimingPathSchematic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// --- 2. Synthesized Gate-Level Module Connectivity Schematic ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleSchematicRequest {
    pub project_id: String,
    /// Target module inside the synthesized netlist; defaults to the top module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_name: Option<String>,
    /// Optional instance name to center a 1-hop/2-hop neighborhood around when the module is large.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_instance: Option<String>,
    /// Maximum cell/port nodes returned (default `80`, clamped `10..=250`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_nodes: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleSchematicNode {
    pub id: String,
    pub instance_name: String,
    pub cell_type: String,
    pub symbol: GateSymbolKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_bounds_um: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtl_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtl_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleSchematicEdge {
    pub from_node: String,
    pub from_pin: String,
    pub to_node: String,
    pub to_pin: String,
    pub net_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModuleSchematicResponse {
    pub project_id: String,
    pub module_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netlist_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_document: Option<String>,
    pub total_cells: usize,
    pub truncated: bool,
    pub nodes: Vec<ModuleSchematicNode>,
    pub edges: Vec<ModuleSchematicEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// --- 3. Digital & Analog Run Diff + Automatic Seed-Noise Band ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaVerdict {
    Improved,
    Regressed,
    Unchanged,
    WithinNoise,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    pub key: String,
    pub label: String,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_value: Option<f64>,
    /// `compare_value - base_value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_pct: Option<f64>,
    /// `Some(true)` if higher is better (e.g. WNS, Fmax, Gain), `Some(false)` if lower is better (Area, Power, DRC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub higher_is_better: Option<bool>,
    /// Half-width of empirical seed-noise band when auto-detected from peer same-fingerprint runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_band: Option<f64>,
    pub verdict: DeltaVerdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CornerTimingDelta {
    pub corner_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_setup_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_setup_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_setup_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hold_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_hold_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_hold_wns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_setup_tns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_setup_tns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_setup_tns_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_power_mw: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_power_mw: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_power_mw: Option<f64>,
    pub verdict: DeltaVerdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathSlackDelta {
    /// `"setup"` or `"hold"`.
    pub path_type: String,
    pub startpoint: String,
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_slack_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_slack_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_slack_ns: Option<f64>,
    /// `"improved"`, `"regressed"`, `"unchanged"`, `"within_noise"`, `"new_violation"`, `"fixed_violation"`, `"added"`, or `"removed"`.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalogCornerDelta {
    pub corner_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_passed: Option<bool>,
    pub metrics: Vec<MetricDelta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigDiffEntry {
    /// `"config"`, `"floorplan"`, or `"project"`.
    pub section: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_value: Option<String>,
}

/// Empirical run-to-run variance estimated automatically from peer runs sharing the same
/// `sources_fingerprint`, backend, PDK, and non-seed configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedNoiseEstimate {
    pub sample_count: usize,
    pub run_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wns_band_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_band_um2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wirelength_band_um: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_band_mw: Option<f64>,
    /// Statistical estimation method identifier (e.g. `"student_t_95"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Nominal two-sided confidence level in percent (e.g. `95.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunDiffRequest {
    pub project_id: String,
    pub base_run_id: String,
    pub compare_run_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunDiffResponse {
    pub project_id: String,
    pub base_run_id: String,
    pub base_label: String,
    pub base_pdk: String,
    pub base_backend_id: String,
    pub compare_run_id: String,
    pub compare_label: String,
    pub compare_pdk: String,
    pub compare_backend_id: String,
    pub same_sources_fingerprint: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub digital_metrics: Vec<MetricDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corner_timing: Vec<CornerTimingDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_deltas: Vec<PathSlackDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analog_corners: Vec<AnalogCornerDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_diffs: Vec<ConfigDiffEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_noise: Option<SeedNoiseEstimate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_schematic_roundtrips_json() {
        let resp = PathSchematicsResponse {
            project_id: "soc".into(),
            run_id: Some("run-2".into()),
            stage: Some("finish".into()),
            layout_document: Some("results/sky130hd/top/6_final.def".into()),
            paths: vec![TimingPathSchematic {
                path_id: "setup-1".into(),
                rank: 1,
                path_type: "setup".into(),
                startpoint: "u_fifo/rp[0]$_DFFE_PN0P_".into(),
                endpoint: "u_accum/sum[14]$_DFFE_PN0P_".into(),
                clock_group: Some("core_clock".into()),
                corner: Some("nom_tt_025C_1v80".into()),
                slack_ns: -0.18,
                arrival_ns: Some(4.18),
                required_ns: Some(4.00),
                data_path_delay_ns: 3.84,
                logic_levels: 1,
                report_file: Some("reports/6_finish.rpt".into()),
                report_line: Some(41),
                layout_document: Some("results/sky130hd/top/6_final.def".into()),
                nodes: vec![
                    SchematicStageNode {
                        index: 0,
                        instance_name: "u_fifo/rp[0]$_DFFE_PN0P_".into(),
                        cell_type: "sky130_fd_sc_hd__dfrtp_2".into(),
                        symbol: GateSymbolKind::Dff,
                        input_pin: Some("CLK".into()),
                        output_pin: Some("Q".into()),
                        transition: Some("rise".into()),
                        cell_delay_ns: 0.46,
                        net_delay_ns: 0.0,
                        arrival_ns: 0.79,
                        slew_ns: Some(0.17),
                        cap_pf: Some(0.03),
                        fanout: Some(5),
                        delay_share_pct: 77.97,
                        is_bottleneck: true,
                        layout_bounds_um: Some([10.0, 20.0, 14.0, 22.72]),
                        rtl_file: Some("rtl/fifo.v".into()),
                        rtl_line: Some(42),
                    },
                    SchematicStageNode {
                        index: 1,
                        instance_name: "u_fifo/place140".into(),
                        cell_type: "sky130_fd_sc_hd__buf_6".into(),
                        symbol: GateSymbolKind::Buf,
                        input_pin: Some("A".into()),
                        output_pin: Some("X".into()),
                        transition: Some("rise".into()),
                        cell_delay_ns: 0.13,
                        net_delay_ns: 0.01,
                        arrival_ns: 0.93,
                        slew_ns: Some(0.04),
                        cap_pf: Some(0.01),
                        fanout: Some(2),
                        delay_share_pct: 22.03,
                        is_bottleneck: false,
                        layout_bounds_um: None,
                        rtl_file: None,
                        rtl_line: None,
                    },
                ],
                edges: vec![SchematicNetEdge {
                    from_index: 0,
                    to_index: 1,
                    net_name: "u_fifo/rp[0]".into(),
                    net_delay_ns: 0.01,
                    fanout: Some(5),
                    cap_pf: Some(0.03),
                    slew_ns: Some(0.17),
                    manhattan_um: Some(12.5),
                }],
            }],
            warnings: vec![],
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("warnings"));
        let decoded: PathSchematicsResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(resp, decoded);
    }

    #[test]
    fn run_diff_and_seed_noise_roundtrip() {
        let diff = RunDiffResponse {
            project_id: "soc".into(),
            base_run_id: "run-1".into(),
            base_label: "Run #1".into(),
            base_pdk: "sky130hd".into(),
            base_backend_id: "orfs".into(),
            compare_run_id: "run-2".into(),
            compare_label: "Run #2".into(),
            compare_pdk: "sky130hd".into(),
            compare_backend_id: "orfs".into(),
            same_sources_fingerprint: true,
            digital_metrics: vec![MetricDelta {
                key: "wns_ns".into(),
                label: "Setup WNS".into(),
                unit: "ns".into(),
                base_value: Some(-0.20),
                compare_value: Some(-0.19),
                delta: Some(0.01),
                delta_pct: Some(5.0),
                higher_is_better: Some(true),
                noise_band: Some(0.03),
                verdict: DeltaVerdict::WithinNoise,
            }],
            corner_timing: vec![],
            path_deltas: vec![PathSlackDelta {
                path_type: "setup".into(),
                startpoint: "a".into(),
                endpoint: "b".into(),
                corner: None,
                base_slack_ns: Some(-0.20),
                compare_slack_ns: Some(0.05),
                delta_slack_ns: Some(0.25),
                status: "fixed_violation".into(),
            }],
            analog_corners: vec![],
            config_diffs: vec![ConfigDiffEntry {
                section: "config".into(),
                key: "CLOCK_PERIOD".into(),
                base_value: Some("10".into()),
                compare_value: Some("8".into()),
            }],
            seed_noise: Some(SeedNoiseEstimate {
                sample_count: 3,
                run_ids: vec!["s1".into(), "s2".into(), "s3".into()],
                wns_band_ns: Some(0.03),
                area_band_um2: Some(120.0),
                wirelength_band_um: None,
                power_band_mw: None,
                method: Some("student_t_95".into()),
                confidence_pct: Some(95.0),
            }),
            warnings: vec![],
        };
        let json = serde_json::to_string(&diff).unwrap();
        let decoded: RunDiffResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(diff, decoded);

        let legacy: SeedNoiseEstimate = serde_json::from_str(
            r#"{"sample_count":3,"run_ids":["a","b","c"],"wns_band_ns":0.02}"#,
        )
        .unwrap();
        assert!(legacy.method.is_none());
        assert!(legacy.confidence_pct.is_none());
    }
}
