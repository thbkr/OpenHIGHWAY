//! OpenROAD-flow-scripts (ORFS) backend adapter.
//!
//! Translates declarative GUI `ProjectManifest` settings into clean, Git-friendly
//! `config.mk` and `constraint.sdc` files (zero manual Tcl required), builds the
//! 6-stage RTL-to-GDSII DAG (`synth -> floorplan -> place -> cts -> route -> finish`),
//! runs each stage with `make` through an `ExecutionRuntime`, and parses the resulting metadata,
//! timing and DRC reports into unified `RunMetrics`.

use async_trait::async_trait;
use openhighway_core::{
    ArtifactKind, BackendInfo, ConfigField, ConfigFieldType, ConfigSchema, ConfigSection,
    DesignDomain, EnumOption, FlowBackend, FlowGraph, FlowNode, GeneratedConfigBundle, NodeKind,
    NodeStatus, ProjectManifest, Result, RunMetrics,
};
use serde_json::json;
use std::collections::BTreeMap;

mod config;
mod exec;
mod reports;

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
        let area = |key: &str, label: &str, description: &str| ConfigField {
            key: key.into(),
            label: label.into(),
            description: description.into(),
            field_type: ConfigFieldType::String,
            required: false,
            default_value: None,
            unit: Some("µm".into()),
            advanced: true,
        };
        ConfigSchema {
            backend_id: "orfs".into(),
            version: "1.0".into(),
            sections: vec![
                ConfigSection {
                    id: "sources".into(),
                    title: "RTL Sources".into(),
                    description: None,
                    fields: vec![ConfigField {
                        key: "hdl_frontend".into(),
                        label: "HDL Frontend".into(),
                        description: "Reads the sources for synthesis. slang supports packages \
                                      and other SystemVerilog that Yosys itself does not"
                            .into(),
                        field_type: ConfigFieldType::Enum {
                            options: vec![
                                EnumOption {
                                    value: "auto".into(),
                                    label: "Automatic (slang for .sv / .svh)".into(),
                                },
                                EnumOption {
                                    value: "default".into(),
                                    label: "Yosys".into(),
                                },
                                EnumOption {
                                    value: "slang".into(),
                                    label: "slang (SystemVerilog)".into(),
                                },
                            ],
                        },
                        required: false,
                        default_value: Some(json!("auto")),
                        unit: None,
                        advanced: false,
                    }],
                },
                ConfigSection {
                    id: "timing".into(),
                    title: "Clock & Timing".into(),
                    description: Some(
                        "Generates constraint.sdc automatically without hand-writing Tcl.".into(),
                    ),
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
                    description: Some(
                        "Controls die/core sizing and cell placement density.".into(),
                    ),
                    fields: vec![
                        ConfigField {
                            key: "core_utilization".into(),
                            label: "Core Utilization".into(),
                            description: "Percentage of core area occupied by standard cells. \
                                          Not used if a die area is set"
                                .into(),
                            field_type: ConfigFieldType::Integer {
                                min: Some(5),
                                max: Some(95),
                            },
                            required: false,
                            default_value: Some(json!(40)),
                            unit: Some("%".into()),
                            advanced: false,
                        },
                        area(
                            "die_area",
                            "Die Area",
                            "Left, bottom, right and top edge, e.g. 0 0 800 800. Replaces the \
                             core utilization",
                        ),
                        area(
                            "core_area",
                            "Core Area",
                            "Area for cells inside of the die area, e.g. 10 10 790 790. Leaves a \
                             small margin if blank",
                        ),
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
                ConfigSection {
                    id: "tools".into(),
                    title: "Tool Setup".into(),
                    description: None,
                    fields: vec![ConfigField {
                        key: "flow_home".into(),
                        label: "ORFS Location".into(),
                        description: "OpenROAD-flow-scripts directory on the execution target. \
                                      Found automatically in the openroad/orfs image."
                            .into(),
                        field_type: ConfigFieldType::String,
                        required: false,
                        default_value: None,
                        unit: None,
                        advanced: true,
                    }],
                },
            ],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        config::generate(project, &self.config_schema())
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

    /// Accepts report texts keyed by file name: `metadata.json` (or `metadata-base-ok.json`),
    /// `5_route_drc.rpt`, `6_finish.rpt`, and `6_final.def` for placing timing path markers.
    fn parse_metrics(&self, raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        reports::run_metrics(raw_reports, "finish")
    }
}

#[cfg(test)]
mod tests;
