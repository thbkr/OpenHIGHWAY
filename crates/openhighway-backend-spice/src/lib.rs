//! Analog SPICE (`ngspice`) backend adapter — Cadence ADE Explorer style PVT corner sweeps.
//!
//! Generates one ngspice deck per corner around a shared testbench, simulates the corners in
//! parallel through an `ExecutionRuntime`, and turns measurements and waveforms into
//! `AnalogCornerMetrics`. Schematics are exported with Xschem first.

use async_trait::async_trait;
use openhighway_core::{
    ArtifactKind, BackendInfo, ConfigField, ConfigFieldType, ConfigSchema, ConfigSection,
    DesignDomain, FlowBackend, FlowGraph, FlowNode, GeneratedConfigBundle, NodeKind, NodeStatus,
    ProjectManifest, Result, RunMetrics,
};
use openhighway_reports::{DEVICE_TABLE, parse_device_table};
use serde_json::json;
use std::collections::BTreeMap;

mod artifacts;
mod config;
mod exec;
mod mistakes;
mod netlist;
mod post_layout;
mod results;
mod setup;
mod specs;
mod supply;
mod top;

use config::{Corner, Sweep, node_id};

pub(crate) const NETLIST_NODE: &str = "netlist";
pub(crate) const SUMMARIZE_NODE: &str = "summarize";

/// `RunMetrics::extra` key holding the worst cases over all corners.
pub const SUMMARY_KEY: &str = "corner_summary";
/// `RunMetrics::extra` key telling what was simulated: the schematic, or the extracted layout.
pub const SIM_VIEW_KEY: &str = "sim_view";
/// `RunMetrics::extra` key with a warning, if the corners should have different supplies, but the
/// circuit has the same one in all of them.
pub const SUPPLY_WARNING_KEY: &str = "supply_warning";

pub struct SpiceBackend;

impl SpiceBackend {
    pub fn new() -> Self {
        Self
    }

    fn sweep(&self, project: &ProjectManifest) -> Result<Sweep> {
        Sweep::of(project, &self.config_schema())
    }
}

impl Default for SpiceBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl FlowBackend for SpiceBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "spice".into(),
            display_name: "Analog SPICE Cockpit (ngspice)".into(),
            description:
                "Headless ngspice simulation with parallel PVT corner sweeps and spec summaries."
                    .into(),
            supported_domains: vec![DesignDomain::Analog, DesignDomain::MixedSignal],
            supported_pdks: vec!["sky130A".into(), "ihp-sg13g2".into(), "gf180mcuD".into()],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        let field = |key: &str,
                     label: &str,
                     description: &str,
                     field_type: ConfigFieldType,
                     default_value: Option<serde_json::Value>,
                     unit: Option<&str>| ConfigField {
            key: key.into(),
            label: label.into(),
            description: description.into(),
            field_type,
            required: false,
            default_value,
            unit: unit.map(String::from),
            advanced: true,
        };
        ConfigSchema {
            backend_id: "spice".into(),
            version: "1.0".into(),
            sections: vec![ConfigSection {
                id: "pvt".into(),
                title: "PVT Corner Matrix".into(),
                description: Some("Runs ngspice corners in parallel waves via the shared DAG engine.".into()),
                fields: vec![
                    ConfigField {
                        key: "vdd_v".into(),
                        label: "Nominal Supply (VDD)".into(),
                        description: "Nominal supply voltage, by default 1.8 V for sky130A, 1.2 V for ihp-sg13g2 and 3.3 V for gf180mcuD. Netlists refer to the supply of the corner as {VDD}".into(),
                        field_type: ConfigFieldType::Float {
                            min: Some(0.5),
                            max: Some(5.0),
                            step: Some(0.1),
                        },
                        required: false,
                        // It depends on the PDK, which is not known here.
                        default_value: None,
                        unit: Some("V".into()),
                        advanced: false,
                    },
                    ConfigField {
                        key: "corners".into(),
                        label: "Corners".into(),
                        description: "Comma-separated: process, temperature, and optionally supply, e.g. tt_25c, ff_m40c, ss_125c_1v62".into(),
                        field_type: ConfigFieldType::String,
                        required: false,
                        default_value: Some(json!("tt_25c,ss_125c,ff_m40c")),
                        unit: None,
                        advanced: false,
                    },
                    ConfigField {
                        advanced: false,
                        ..field(
                            "specs",
                            "Specifications",
                            "Comma-separated limits, e.g. dc_gain_db >= 60, phase_margin_deg >= 55",
                            ConfigFieldType::String,
                            None,
                            None,
                        )
                    },
                    field(
                        "supply_tolerance_pct",
                        "Supply Tolerance",
                        "How far ss corners are below and ff corners above the nominal supply. By default 10 %, or 3.0 V to 3.6 V for gf180mcuD",
                        ConfigFieldType::Float {
                            min: Some(0.0),
                            max: Some(50.0),
                            step: Some(1.0),
                        },
                        None,
                        Some("%"),
                    ),
                ],
            },
            ConfigSection {
                id: "testbench".into(),
                title: "Testbench".into(),
                description: Some("Amplifiers without a testbench get a generated one.".into()),
                fields: vec![
                    field(
                        "load_cap_pf",
                        "Load Capacitance",
                        "Load of the generated amplifier testbench",
                        ConfigFieldType::Float {
                            min: Some(0.0),
                            max: Some(1e6),
                            step: Some(0.5),
                        },
                        Some(json!(1.0)),
                        Some("pF"),
                    ),
                    field(
                        "output_node",
                        "Output Node",
                        "Gain and phase margin are taken from here if a testbench has an .ac analysis with a 1 V source but does not measure them",
                        ConfigFieldType::String,
                        Some(json!("out")),
                        None,
                    ),
                    field(
                        "load_pdk_models",
                        "Load PDK Models",
                        "Load the device models of the PDK for the process of each corner",
                        ConfigFieldType::Boolean,
                        Some(json!(true)),
                        None,
                    ),
                ],
            },
            ConfigSection {
                id: "environment".into(),
                title: "Tools".into(),
                description: Some("Paths on the machine or in the container running the flow.".into()),
                fields: vec![
                    field(
                        "max_parallel",
                        "Parallel Corners",
                        "Corners simulated at the same time",
                        ConfigFieldType::Integer {
                            min: Some(1),
                            max: Some(256),
                        },
                        Some(json!(4)),
                        None,
                    ),
                    field(
                        "ngspice_home",
                        "ngspice Location",
                        "Executable or installation directory. Searched on PATH if blank",
                        ConfigFieldType::String,
                        None,
                        None,
                    ),
                    field(
                        "pdk_root",
                        "PDK Location",
                        "Directory containing the PDK. Uses PDK_ROOT if blank",
                        ConfigFieldType::String,
                        None,
                        None,
                    ),
                ],
            }],
        }
    }

    fn generate_config(&self, project: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        config::generate(project, &self.config_schema())
    }

    fn build_flow_graph(&self, project: &ProjectManifest) -> Result<FlowGraph> {
        let sweep = self.sweep(project)?;
        let mut nodes = vec![FlowNode {
            id: NETLIST_NODE.into(),
            label: "SPICE Netlist & Testbench".into(),
            kind: NodeKind::SchematicExport,
            domain: DesignDomain::Analog,
            group: "Preparation".into(),
            depends_on: vec![],
            inputs: vec![],
            outputs: vec![ArtifactKind::SpiceNetlist],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        }];

        let mut corner_node_ids = Vec::new();
        for corner in &sweep.corners {
            let nid = node_id(corner);
            corner_node_ids.push(nid.clone());
            nodes.push(FlowNode {
                id: nid,
                label: format!("ngspice ({})", corner.name),
                kind: NodeKind::SpiceSimulation,
                domain: DesignDomain::Analog,
                group: "PVT Corners".into(),
                depends_on: vec![NETLIST_NODE.into()],
                inputs: vec![ArtifactKind::SpiceNetlist],
                outputs: vec![ArtifactKind::SpiceRaw, ArtifactKind::Log],
                backend_params: BTreeMap::from([("corner".into(), json!(corner.name))]),
                status: NodeStatus::Pending,
                started_at: None,
                finished_at: None,
                produced_artifacts: vec![],
            });
        }

        nodes.push(FlowNode {
            id: SUMMARIZE_NODE.into(),
            label: "Spec & Corner Summary".into(),
            kind: NodeKind::CornerSummarize,
            domain: DesignDomain::Analog,
            group: "Signoff".into(),
            depends_on: corner_node_ids,
            inputs: vec![ArtifactKind::SpiceRaw, ArtifactKind::Log],
            outputs: vec![ArtifactKind::MetricsJson],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        });

        Ok(FlowGraph {
            id: format!("spice-{}", project.id),
            backend_id: "spice".into(),
            nodes,
        })
    }

    /// Accepts the files of each corner, keyed by paths like `sim_tt_25c/ngspice.log`: the log,
    /// `ac.raw` (ASCII), the device table, and `deck.spice` for the supply voltage. Limits are not part of these
    /// files, so corners pass if all of their measurements succeeded.
    fn parse_metrics(&self, raw_reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
        let mut corners = Vec::new();
        for (path, log) in raw_reports {
            let Some((dir, exec::LOG)) = path.rsplit_once('/') else {
                continue;
            };
            let directory = dir.rsplit('/').next().unwrap_or(dir);
            let name = directory.strip_prefix("sim_").unwrap_or(directory);
            let file = |name: &str| {
                raw_reports
                    .get(&format!("{dir}/{name}"))
                    .map(String::as_str)
            };
            let supply = file(config::DECK).and_then(|deck| {
                let mut lines = deck.lines().rev();
                lines.find_map(|line| line.strip_prefix(".param VDD=")?.parse().ok())
            });
            let mut corner = Corner::parse(name, 0.0, 0.0)?;
            corner.voltage_v = supply.unwrap_or(corner.voltage_v);
            let measurements = results::parse_log(log);
            let devices = file(DEVICE_TABLE).map(parse_device_table);
            let outputs = results::Outputs {
                ac_raw: file(exec::AC_RAW),
                devices: devices.as_ref(),
            };
            let metrics = results::corner_metrics(&corner, &measurements, &outputs, "out", &[]);
            corners.push(metrics);
        }
        Ok(RunMetrics {
            extra: BTreeMap::from([(SUMMARY_KEY.into(), results::summary(&corners))]),
            analog_corners: corners,
            digital: None,
        })
    }
}

#[cfg(test)]
mod tests;
