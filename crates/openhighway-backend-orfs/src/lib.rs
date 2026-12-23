//! OpenROAD-flow-scripts (ORFS) backend adapter.
//!
//! Translates declarative GUI `ProjectManifest` settings into clean, Git-friendly
//! `config.mk` and `constraint.sdc` files (zero manual Tcl required), builds the
//! 6-stage RTL-to-GDSII DAG (`synth -> floorplan -> place -> cts -> route -> finish`),
//! and parses ORFS `metadata-base-ok.json` reports into unified `RunMetrics`.

use async_trait::async_trait;
use openhighway_core::{
    ArtifactKind, BackendInfo, ConfigField, ConfigFieldType, ConfigSchema, ConfigSection,
    DesignDomain, DigitalMetrics, EnumOption, FlowBackend, FlowGraph, FlowNode,
    GeneratedConfigBundle, NodeKind, NodeStatus, ProjectManifest, Result, RunMetrics,
};
use serde_json::json;
use std::collections::BTreeMap;

pub struct OrfsBackend;

impl OrfsBackend {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OrfsBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl FlowBackend for OrfsBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "orfs".into(),
            display_name: "OpenROAD-flow-scripts (ORFS)".into(),
            description: "Official OpenROAD RTL-to-GDSII flow bundling Yosys, OpenROAD, OpenSTA, and KLayout."
                .into(),
            supported_domains: vec![DesignDomain::Digital, DesignDomain::MixedSignal],
            supported_pdks: vec![
                "sky130hd".into(),
                "asap7".into(),
                "nangate45".into(),
                "ihp-sg13g2".into(),
                "gf180".into(),
            ],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        ConfigSchema {
            backend_id: "orfs".into(),
            version: "1.0".into(),
            sections: vec![
                ConfigSection {
                    id: "timing".into(),
                    title: "Clock & Timing".into(),
                    description: Some("Generates constraint.sdc automatically without hand-writing Tcl.".into()),
                    fields: vec![
                        ConfigField {
                            key: "clock_port".into(),
                            label: "Clock Port".into(),
                            description: "Top-level clock signal name".into(),
                            field_type: ConfigFieldType::String,
                            required: true,
                            default_value: Some(json!("clk")),
                            unit: None,
                            advanced: false,
                        },
                        ConfigField {
                            key: "clock_period_ns".into(),
                            label: "Clock Period".into(),
                            description: "Target clock period for synthesis and STA".into(),
                            field_type: ConfigFieldType::Float {
                                min: Some(0.1),
                                max: Some(1000.0),
                                step: Some(0.5),
                            },
                            required: true,
                            default_value: Some(json!(10.0)),
                            unit: Some("ns".into()),
                            advanced: false,
                        },
                    ],
                },
                ConfigSection {
                    id: "floorplan".into(),
                    title: "Floorplan & Density".into(),
                    description: Some("Controls die/core sizing and cell placement density.".into()),
                    fields: vec![
                        ConfigField {
                            key: "core_utilization".into(),
                            label: "Core Utilization".into(),
                            description: "Percentage of core area occupied by standard cells".into(),
                            field_type: ConfigFieldType::Integer {
                                min: Some(5),
                                max: Some(95),
                            },
                            required: false,
                            default_value: Some(json!(40)),
                            unit: Some("%".into()),
                            advanced: false,
                        },
                        ConfigField {
                            key: "place_density".into(),
                            label: "Placement Density".into(),
                            description: "Target global placement density (0.1 - 0.95)".into(),
                            field_type: ConfigFieldType::Float {
                                min: Some(0.1),
                                max: Some(0.95),
                                step: Some(0.05),
                            },
                            required: false,
                            default_value: Some(json!(0.60)),
                            unit: None,
                            advanced: false,
                        },
                        ConfigField {
                            key: "abc_area".into(),
                            label: "Synthesis Goal".into(),
                            description: "Optimize ABC mapping for delay or area".into(),
                            field_type: ConfigFieldType::Enum {
                                options: vec![
                                    EnumOption {
                                        value: "delay".into(),
                                        label: "Speed (Delay)".into(),
                                    },
                                    EnumOption {
                                        value: "area".into(),
                                        label: "Compact (Area)".into(),
                                    },
                                ],
                            },
                            required: false,
                            default_value: Some(json!("delay")),
                            unit: None,
                            advanced: true,
                        },
                    ],
                },
            ],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        let clock_port = project
            .config
            .get("clock_port")
            .and_then(|v| v.as_str())
            .unwrap_or("clk");
        let clock_period = project
            .config
            .get("clock_period_ns")
            .and_then(|v| v.as_f64())
            .unwrap_or(10.0);
        let core_util = project
            .config
            .get("core_utilization")
            .and_then(|v| v.as_i64())
            .unwrap_or(40);
        let place_density = project
            .config
            .get("place_density")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.60);

        let verilog_list = project.source_files.join(" \\\n    ");

        let config_mk = format!(
            "# Generated by OpenHIGHWAY (ORFS Adapter) — safe to commit to Git\n\
             export DESIGN_NAME = {design}\n\
             export PLATFORM    = {pdk}\n\n\
             export VERILOG_FILES = \\\n    {verilog}\n\
             export SDC_FILE      = $(DESIGN_HOME)/$(PLATFORM)/$(DESIGN_NAME)/constraint.sdc\n\n\
             export CORE_UTILIZATION = {util}\n\
             export PLACE_DENSITY    = {density:.2}\n",
            design = project.top_module,
            pdk = project.pdk,
            verilog = verilog_list,
            util = core_util,
            density = place_density,
        );

        let constraint_sdc = format!(
            "# Generated by OpenHIGHWAY — edit via GUI or override directly\n\
             current_design {design}\n\n\
             set clk_name   core_clock\n\
             set clk_port   [get_ports {clk_port}]\n\
             set clk_period {period:.3}\n\n\
             create_clock -name $clk_name -period $clk_period $clk_port\n\
             set_input_delay  [expr $clk_period * 0.2] -clock $clk_name [all_inputs]\n\
             set_output_delay [expr $clk_period * 0.2] -clock $clk_name [all_outputs]\n",
            design = project.top_module,
            clk_port = clock_port,
            period = clock_period,
        );

        let mut files = BTreeMap::new();
        files.insert("config.mk".into(), config_mk);
        files.insert("constraint.sdc".into(), constraint_sdc);

        Ok(GeneratedConfigBundle { files })
    }

    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        let stage = |id: &str,
                     label: &str,
                     kind: NodeKind,
                     group: &str,
                     deps: &[&str],
                     inputs: Vec<ArtifactKind>,
                     outputs: Vec<ArtifactKind>,
                     make_target: &str| FlowNode {
            id: id.into(),
            label: label.into(),
            kind,
            domain: DesignDomain::Digital,
            group: group.into(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            inputs,
            outputs,
            backend_params: BTreeMap::from([("make_target".into(), json!(make_target))]),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        };

        Ok(FlowGraph {
            id: format!("orfs-{}", project.id),
            backend_id: "orfs".into(),
            nodes: vec![
                stage(
                    "synth",
                    "Synthesis (Yosys)",
                    NodeKind::Synthesis,
                    "Synthesis",
                    &[],
                    vec![ArtifactKind::Verilog, ArtifactKind::Sdc],
                    vec![ArtifactKind::Netlist],
                    "synth",
                ),
                stage(
                    "floorplan",
                    "Floorplan & PDN",
                    NodeKind::Floorplan,
                    "Physical Design",
                    &["synth"],
                    vec![ArtifactKind::Netlist],
                    vec![ArtifactKind::Odb],
                    "floorplan",
                ),
                stage(
                    "place",
                    "Placement",
                    NodeKind::Placement,
                    "Physical Design",
                    &["floorplan"],
                    vec![ArtifactKind::Odb],
                    vec![ArtifactKind::Odb],
                    "place",
                ),
                stage(
                    "cts",
                    "Clock Tree Synthesis",
                    NodeKind::ClockTree,
                    "Physical Design",
                    &["place"],
                    vec![ArtifactKind::Odb],
                    vec![ArtifactKind::Odb],
                    "cts",
                ),
                stage(
                    "route",
                    "Global & Detailed Route",
                    NodeKind::Routing,
                    "Physical Design",
                    &["cts"],
                    vec![ArtifactKind::Odb],
                    vec![ArtifactKind::Odb, ArtifactKind::Def],
                    "route",
                ),
                stage(
                    "finish",
                    "Signoff STA & GDSII (KLayout)",
                    NodeKind::Finishing,
                    "Signoff & GDSII",
                    &["route"],
                    vec![ArtifactKind::Odb],
                    vec![
                        ArtifactKind::Gdsii,
                        ArtifactKind::TimingReport,
                        ArtifactKind::DrcReport,
                        ArtifactKind::MetricsJson,
                    ],
                    "finish",
                ),
            ],
        })
    }

    fn parse_metrics(&self, raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        let mut digital = DigitalMetrics::default();

        if let Some(json_str) = raw_reports.get("metadata-base-ok.json") {
            let v: serde_json::Value = serde_json::from_str(json_str)?;
            digital.die_area_um2 = v.get("floorplan__design__die__area").and_then(|x| x.as_f64());
            digital.core_area_um2 = v.get("floorplan__design__core__area").and_then(|x| x.as_f64());
            digital.utilization_pct = v
                .get("finish__design__instance__utilization")
                .and_then(|x| x.as_f64())
                .map(|u| if u <= 1.0 { u * 100.0 } else { u });
            digital.instance_count = v
                .get("finish__design__instance__count")
                .and_then(|x| x.as_u64());
            digital.wns_ns = v.get("finish__timing__setup__ws").and_then(|x| x.as_f64());
            digital.tns_ns = v.get("finish__timing__setup__tns").and_then(|x| x.as_f64());
            digital.hold_wns_ns = v.get("finish__timing__hold__ws").and_then(|x| x.as_f64());
            digital.total_power_mw = v
                .get("finish__power__total")
                .and_then(|x| x.as_f64())
                .map(|w| w * 1000.0);
            digital.drc_violations = v
                .get("detailedroute__route__drc_errors")
                .and_then(|x| x.as_u64());
        }

        Ok(RunMetrics {
            digital: Some(digital),
            analog_corners: vec![],
            extra: BTreeMap::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use openhighway_core::ExecutionTargetConfig;

    fn sample_project() -> ProjectManifest {
        let mut config = BTreeMap::new();
        config.insert("clock_port".into(), json!("clk"));
        config.insert("clock_period_ns".into(), json!(8.0));
        config.insert("core_utilization".into(), json!(45));
        ProjectManifest {
            id: "proj-1".into(),
            name: "Counter Demo".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130hd".into(),
            backend_id: "orfs".into(),
            top_module: "counter".into(),
            source_files: vec!["src/counter.v".into()],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config,
            macros: vec![],
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn generates_config_mk_and_sdc_without_tcl() {
        let backend = OrfsBackend::new();
        let bundle = backend.generate_config(&sample_project()).unwrap();
        assert!(bundle.files["config.mk"].contains("export DESIGN_NAME = counter"));
        assert!(bundle.files["config.mk"].contains("export PLATFORM    = sky130hd"));
        assert!(bundle.files["constraint.sdc"].contains("set clk_period 8.000"));
    }

    #[test]
    fn builds_valid_six_stage_dag() {
        let backend = OrfsBackend::new();
        let graph = backend.build_flow_graph(&sample_project()).unwrap();
        let waves = graph.execution_waves().unwrap();
        assert_eq!(waves.len(), 6);
        assert_eq!(graph.subgraph_to("place").unwrap(), vec!["synth", "floorplan", "place"]);
    }
}
