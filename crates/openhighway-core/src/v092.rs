//! v0.9.2 shared contracts for Final Pre-v1.0.0 Feature Freeze:
//! 1. VCD/SAIF Dynamic Power & Activity-Weighted Dynamic IR Drop (OpenSTA + OpenROAD PDNSim)
//! 2. Native OASIS (`.oas`, SEMI P39) Layout Support & Non-Flattened Hierarchy Metadata
//! 3. Post-v0.9.1 QA Polish (`#148`–`#152`)

use serde::{Deserialize, Serialize};

use crate::{IrDropNetSummary, LayoutHeatmap, PowerBreakdown, ProjectManifest};

// --- 1. VCD/SAIF Dynamic Power & Dynamic IR Drop ---

/// Switching-activity file format consumed by OpenSTA dynamic power analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityFormat {
    Vcd,
    Saif,
}

/// Request to run activity-annotated dynamic power (and optional dynamic IR drop) analysis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicPowerRequest {
    pub project: ProjectManifest,
    /// Workspace-relative `.vcd` or `.saif` file path (e.g. from RTL or post-PnR simulation).
    pub activity_path: String,
    /// Explicit activity format; inferred from `activity_path` extension when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ActivityFormat>,
    /// Optional hierarchical DUT instance path inside the VCD/SAIF (e.g. `"tb/u_dut"`).
    /// Auto-detected from the VCD hierarchy matching `project.top_module` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Optional simulation time window `[start_ns, end_ns]` in nanoseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_window_ns: Option<[f64; 2]>,
    /// When `true`, also runs activity-weighted Dynamic IR Drop (OpenROAD PDNSim) and
    /// produces a `HeatmapKind::DynamicIrDrop` spatial heatmap when the routed layout supports it.
    #[serde(default)]
    pub run_dynamic_ir_drop: bool,
    /// Optional explicit supply net for Dynamic IR Drop (e.g. `"VDD"`, `"VPWR"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_net: Option<String>,
}

/// Persisted result of activity-annotated dynamic power and optional dynamic IR drop analysis.
/// Stored at `.openhighway-work/<project_slug>/power/dynamic_power.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicPowerResult {
    pub project_id: String,
    /// Execution engine summary (e.g. `"opensta+pdnsim"`, `"opensta"`).
    pub engine: String,
    pub activity_path: String,
    pub format: ActivityFormat,
    /// Resolved hierarchical DUT scope applied to `read_vcd` / `read_saif`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Effective simulation time window `[start_ns, end_ns]` applied to VCD analysis (`None` = full trace, `#155`, v0.9.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_window_ns: Option<[f64; 2]>,
    /// Physical/logical checkpoint analyzed (e.g. `"finish"`, `"route"`, `"synth"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Activity-annotated OpenSTA `report_power` breakdown (mW).
    pub dynamic_power: PowerBreakdown,
    /// Vectorless baseline `report_power` breakdown (mW) for side-by-side comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub static_power: Option<PowerBreakdown>,
    /// Percentage (`0.0..=100.0`) of design nets/pins matched by the VCD/SAIF activity file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_coverage_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotated_nets: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_nets: Option<u64>,
    /// Activity-weighted Dynamic IR Drop summaries per supply net.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dynamic_ir_drop: Vec<IrDropNetSummary>,
    /// Spatial `HeatmapKind::DynamicIrDrop` grid when Dynamic IR Drop succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heatmap: Option<LayoutHeatmap>,
    /// Workspace-relative path to the raw OpenSTA/PDNSim power report text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    /// Digital `sources_fingerprint` captured when this analysis ran (for Outdated detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicPowerCancelResponse {
    pub cancelled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DesignDomain, HeatmapKind};

    #[test]
    fn dynamic_power_request_omits_default_optionals() {
        let now = chrono::Utc::now();
        let req = DynamicPowerRequest {
            project: ProjectManifest {
                id: "soc".into(),
                name: "SoC".into(),
                domain: DesignDomain::Digital,
                pdk: "sky130hd".into(),
                backend_id: "orfs".into(),
                top_module: "top".into(),
                source_files: vec!["rtl/top.v".into()],
                sim_files: vec![],
                sim_profiles: vec![],
                target: crate::ExecutionTargetConfig::Local { tool_root: None },
                config: Default::default(),
                backend_configs: Default::default(),
                macros: vec![],
                floorplan: None,
                analog_setup: None,
                cosim_setup: None,
                created_at: now,
                updated_at: now,
            },
            activity_path: "sim/top.vcd".into(),
            format: None,
            scope: None,
            time_window_ns: None,
            run_dynamic_ir_drop: false,
            supply_net: None,
        };
        let value = serde_json::to_value(&req).unwrap();
        assert!(value.get("format").is_none());
        assert!(value.get("scope").is_none());
        assert!(value.get("time_window_ns").is_none());
        assert!(value.get("supply_net").is_none());
        let decoded: DynamicPowerRequest = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.activity_path, "sim/top.vcd");
        assert!(!decoded.run_dynamic_ir_drop);
    }

    #[test]
    fn dynamic_power_result_roundtrip_with_heatmap() {
        let result = DynamicPowerResult {
            project_id: "soc".into(),
            engine: "opensta+pdnsim".into(),
            activity_path: "sim/top.vcd".into(),
            format: ActivityFormat::Vcd,
            scope: Some("tb/u_dut".into()),
            time_window_ns: Some([50.0, 150.0]),
            stage: Some("finish".into()),
            dynamic_power: PowerBreakdown {
                internal_mw: Some(1.25),
                switching_mw: Some(0.84),
                leakage_mw: Some(0.02),
                total_mw: Some(2.11),
            },
            static_power: Some(PowerBreakdown {
                internal_mw: Some(0.90),
                switching_mw: Some(0.55),
                leakage_mw: Some(0.02),
                total_mw: Some(1.47),
            }),
            toggle_coverage_pct: Some(87.5),
            annotated_nets: Some(350),
            total_nets: Some(400),
            dynamic_ir_drop: vec![IrDropNetSummary {
                net_name: "VDD".into(),
                corner_name: Some("typical".into()),
                supply_v: Some(1.8),
                worst_drop_mv: 14.2,
                avg_drop_mv: Some(4.1),
                drop_pct: Some(0.79),
                passed: true,
            }],
            heatmap: Some(LayoutHeatmap {
                kind: HeatmapKind::DynamicIrDrop,
                label: "Dynamic IR Drop (VDD)".into(),
                unit: "mV".into(),
                bounds_um: [0.0, 0.0, 200.0, 200.0],
                cols: 2,
                rows: 2,
                min_value: 1.0,
                max_value: 14.2,
                values: vec![1.0, 4.0, 8.0, 14.2],
            }),
            report_path: Some(".openhighway-work/soc/power/dynamic_power.rpt".into()),
            sources_fingerprint: Some("abc123".into()),
            warnings: vec![],
            duration_ms: 1450,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["format"], "vcd");
        assert_eq!(json["heatmap"]["kind"], "dynamic_ir_drop");
        assert!(json.get("warnings").is_none());
        let decoded: DynamicPowerResult = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.format, ActivityFormat::Vcd);
        assert_eq!(decoded.dynamic_ir_drop.len(), 1);
        assert_eq!(
            decoded.heatmap.as_ref().unwrap().kind,
            HeatmapKind::DynamicIrDrop
        );
    }
}
