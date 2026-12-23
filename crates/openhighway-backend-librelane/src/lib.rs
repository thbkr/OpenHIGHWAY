//! LibreLane (formerly OpenLane 2) backend adapter.
//!
//! Generates `config.json`, runs the Classic flow from RTL to a checked GDSII layout in six
//! stages through an `ExecutionRuntime`, and parses `final/metrics.json` and the DRC and LVS reports into unified
//! `RunMetrics`.

use async_trait::async_trait;
use openhighway_core::{
    BackendInfo, ConfigField, ConfigFieldType, ConfigSchema, ConfigSection, DesignDomain,
    EnumOption, FlowBackend, FlowGraph, GeneratedConfigBundle, ProjectManifest, Result, RunMetrics,
};
use serde_json::json;
use std::collections::BTreeMap;

mod config;
mod exec;
mod reports;
mod stages;

pub use reports::SIGNOFF_KEY;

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
            description:
                "Turnkey tapeout-focused RTL-to-GDSII flow with Magic/Netgen/KLayout signoff."
                    .into(),
            supported_domains: vec![DesignDomain::Digital, DesignDomain::MixedSignal],
            supported_pdks: vec!["sky130A".into(), "gf180mcuD".into(), "ihp-sg13g2".into()],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        let optional = |key: &str,
                        label: &str,
                        description: &str,
                        field_type: ConfigFieldType,
                        unit: Option<&str>| ConfigField {
            key: key.into(),
            label: label.into(),
            description: description.into(),
            field_type,
            required: false,
            default_value: None,
            unit: unit.map(String::from),
            advanced: true,
        };
        ConfigSchema {
            backend_id: "librelane".into(),
            version: "1.0".into(),
            sections: vec![
                ConfigSection {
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
                        ConfigField {
                            key: "USE_SLANG".into(),
                            label: "SystemVerilog Frontend (slang)".into(),
                            description: "Reads packages and other SystemVerilog that Yosys \
                                          itself does not support. Needs LibreLane 3"
                                .into(),
                            field_type: ConfigFieldType::Enum {
                                options: vec![
                                    EnumOption {
                                        value: "auto".into(),
                                        label: "Automatic (for .sv / .svh)".into(),
                                    },
                                    EnumOption {
                                        value: "true".into(),
                                        label: "On".into(),
                                    },
                                    EnumOption {
                                        value: "false".into(),
                                        label: "Off".into(),
                                    },
                                ],
                            },
                            required: false,
                            default_value: Some(json!("auto")),
                            unit: None,
                            advanced: false,
                        },
                    ],
                },
                ConfigSection {
                    id: "physical".into(),
                    title: "Floorplan & Placement".into(),
                    description: Some("Blank fields use the defaults of the PDK.".into()),
                    fields: vec![
                        optional(
                            "FP_CORE_UTIL",
                            "Core Utilization",
                            "Share of the core area covered by cells. Not used if a die area is set",
                            ConfigFieldType::Float {
                                min: Some(1.0),
                                max: Some(100.0),
                                step: Some(1.0),
                            },
                            Some("%"),
                        ),
                        optional(
                            "DIE_AREA",
                            "Die Area",
                            "Left, bottom, right and top edge, e.g. 0 0 800 800. Replaces the core utilization",
                            ConfigFieldType::String,
                            Some("µm"),
                        ),
                        optional(
                            "CORE_AREA",
                            "Core Area",
                            "Area for cells inside of the die area, e.g. 10 10 790 790. Leaves the margin of LibreLane if blank",
                            ConfigFieldType::String,
                            Some("µm"),
                        ),
                        optional(
                            "PL_TARGET_DENSITY_PCT",
                            "Placement Density",
                            "Target density of global placement",
                            ConfigFieldType::Float {
                                min: Some(1.0),
                                max: Some(100.0),
                                step: Some(1.0),
                            },
                            Some("%"),
                        ),
                        optional(
                            "STD_CELL_LIBRARY",
                            "Standard Cell Library",
                            "E.g. sky130_fd_sc_hd",
                            ConfigFieldType::String,
                            None,
                        ),
                    ],
                },
                ConfigSection {
                    id: "environment".into(),
                    title: "Tools".into(),
                    description: Some(
                        "Paths on the machine or in the container running the flow.".into(),
                    ),
                    fields: vec![
                        optional(
                            "librelane_home",
                            "LibreLane Location",
                            "Executable or installation directory. Searched on PATH if blank",
                            ConfigFieldType::String,
                            None,
                        ),
                        optional(
                            "pdk_root",
                            "PDK Location",
                            "Directory containing the PDK. Uses PDK_ROOT if blank; a missing PDK is downloaded",
                            ConfigFieldType::String,
                            None,
                        ),
                    ],
                },
            ],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        config::generate(project, &self.config_schema())
    }

    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        Ok(FlowGraph {
            id: format!("librelane-{}", project.id),
            backend_id: "librelane".into(),
            nodes: stages::nodes(),
        })
    }

    /// Accepts report texts keyed by file name: `metrics.json`, `<design>.drc` (OpenROAD),
    /// `drc.magic.rpt`, `drc.klayout.lyrdb`, `lvs.netgen.rpt`, and `config.json` for the clock
    /// period that the maximum frequency is derived from.
    fn parse_metrics(&self, raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        reports::run_metrics(raw_reports)
    }
}

#[cfg(test)]
mod tests;
