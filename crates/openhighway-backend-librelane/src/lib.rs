//! LibreLane (formerly OpenLane 2) backend adapter skeleton.
//!
//! Demonstrates multi-backend pluggability over the exact same `FlowBackend` trait.
//! TODO(Claude): Complete LibreLane step execution (`librelane config.json`) and `metrics.json` parsing.

use async_trait::async_trait;
use openhighway_core::{
    ArtifactKind, BackendInfo, ConfigField, ConfigFieldType, ConfigSchema, ConfigSection,
    DesignDomain, FlowBackend, FlowGraph, FlowNode, GeneratedConfigBundle, NodeKind, NodeStatus,
    ProjectManifest, Result, RunMetrics,
};
use serde_json::json;
use std::collections::BTreeMap;

pub struct LibreLaneBackend;

impl LibreLaneBackend {
    pub fn new() -> Self {
        Self
    }
}

impl Default for LibreLaneBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl FlowBackend for LibreLaneBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "librelane".into(),
            display_name: "LibreLane (FOSSi Foundation)".into(),
            description: "Turnkey tapeout-focused RTL-to-GDSII flow with Magic/Netgen/KLayout signoff."
                .into(),
            supported_domains: vec![DesignDomain::Digital, DesignDomain::MixedSignal],
            supported_pdks: vec![
                "sky130A".into(),
                "gf180mcuD".into(),
                "ihp-sg13g2".into(),
            ],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        ConfigSchema {
            backend_id: "librelane".into(),
            version: "1.0".into(),
            sections: vec![ConfigSection {
                id: "basic".into(),
                title: "LibreLane Basics".into(),
                description: Some("Generates config.json for LibreLane Classic flow.".into()),
                fields: vec![
                    ConfigField {
                        key: "CLOCK_PORT".into(),
                        label: "Clock Port".into(),
                        description: "Primary clock port name".into(),
                        field_type: ConfigFieldType::String,
                        required: true,
                        default_value: Some(json!("clk")),
                        unit: None,
                        advanced: false,
                    },
                    ConfigField {
                        key: "CLOCK_PERIOD".into(),
                        label: "Clock Period".into(),
                        description: "Target clock period".into(),
                        field_type: ConfigFieldType::Float {
                            min: Some(0.5),
                            max: Some(1000.0),
                            step: Some(0.5),
                        },
                        required: true,
                        default_value: Some(json!(10.0)),
                        unit: Some("ns".into()),
                        advanced: false,
                    },
                ],
            }],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        let clock_port = project
            .config
            .get("CLOCK_PORT")
            .and_then(|v| v.as_str())
            .unwrap_or("clk");
        let clock_period = project
            .config
            .get("CLOCK_PERIOD")
            .and_then(|v| v.as_f64())
            .unwrap_or(10.0);

        let cfg = json!({
            "DESIGN_NAME": project.top_module,
            "VERILOG_FILES": project.source_files,
            "CLOCK_PORT": clock_port,
            "CLOCK_PERIOD": clock_period
        });

        let mut files = BTreeMap::new();
        files.insert("config.json".into(), serde_json::to_string_pretty(&cfg)?);
        Ok(GeneratedConfigBundle { files })
    }

    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        Ok(FlowGraph {
            id: format!("librelane-{}", project.id),
            backend_id: "librelane".into(),
            nodes: vec![
                FlowNode {
                    id: "classic_flow".into(),
                    label: "LibreLane Classic Flow (RTL → Signoff GDSII)".into(),
                    kind: NodeKind::Finishing,
                    domain: DesignDomain::Digital,
                    group: "LibreLane".into(),
                    depends_on: vec![],
                    inputs: vec![ArtifactKind::Verilog],
                    outputs: vec![
                        ArtifactKind::Gdsii,
                        ArtifactKind::DrcReport,
                        ArtifactKind::LvsReport,
                        ArtifactKind::MetricsJson,
                    ],
                    backend_params: BTreeMap::from([("flow".into(), json!("Classic"))]),
                    status: NodeStatus::Pending,
                    started_at: None,
                    finished_at: None,
                    produced_artifacts: vec![],
                },
            ],
        })
    }

    fn parse_metrics(&self, _raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        // TODO(Claude): Parse LibreLane `final/metrics.json`.
        Ok(RunMetrics::default())
    }
}
