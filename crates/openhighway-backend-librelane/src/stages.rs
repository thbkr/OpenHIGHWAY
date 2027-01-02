//! The stages of the Classic flow, and what is kept about completed ones.
//!
//! Every stage is a separate start of LibreLane that continues in the same run directory. Together
//! they execute exactly the steps of an undivided run.

use openhighway_core::{
    ArtifactKind, DesignDomain, FlowNode, NodeKind, NodeStatus, ProjectManifest, RunMetrics,
    StageCheckpoint,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::config::ToolSettings;
use crate::floorplan::PIN_ORDER_CFG;
use crate::power::PDN_MACROS_TCL;

pub(crate) struct Stage {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    group: &'static str,
    kind: NodeKind,
    /// First and last step. They have the same names in LibreLane 2.4 and 3, and a stage begins
    /// right after the end of the one before it.
    pub(crate) from: Option<&'static str>,
    pub(crate) to: Option<&'static str>,
    outputs: &'static [ArtifactKind],
    /// Settings that do not matter before. A change leaves the earlier stages valid.
    settings: &'static [&'static str],
}

pub(crate) const STAGES: [Stage; 6] = [
    Stage {
        id: "synth",
        label: "Synthesis",
        group: "Frontend",
        kind: NodeKind::Synthesis,
        from: None,
        to: Some("OpenROAD.STAPrePNR"),
        outputs: &[ArtifactKind::Netlist, ArtifactKind::TimingReport],
        settings: &[],
    },
    Stage {
        id: "floorplan",
        label: "Floorplan",
        group: "Physical",
        kind: NodeKind::Floorplan,
        from: Some("OpenROAD.Floorplan"),
        to: Some("Odb.AddRoutingObstructions"),
        outputs: &[ArtifactKind::Def, ArtifactKind::Odb],
        settings: &[
            "FP_CORE_UTIL",
            "FP_ASPECT_RATIO",
            "FP_SIZING",
            "DIE_AREA",
            "CORE_AREA",
            "RT_MIN_LAYER",
            "RT_MAX_LAYER",
            "FP_MACRO_HORIZONTAL_HALO",
            "FP_MACRO_VERTICAL_HALO",
            "PDN_MACRO_CONNECTIONS",
            "PDN_CFG",
            "PDN_MULTILAYER",
        ],
    },
    Stage {
        id: "place",
        label: "Placement",
        group: "Physical",
        kind: NodeKind::Placement,
        from: Some("OpenROAD.GlobalPlacementSkipIO"),
        to: Some("OpenROAD.DetailedPlacement"),
        outputs: &[ArtifactKind::Def, ArtifactKind::Odb],
        settings: &[
            "PL_TARGET_DENSITY_PCT",
            "GRT_ADJUSTMENT",
            "FP_PIN_ORDER_CFG",
            "ERRORS_ON_UNMATCHED_IO",
        ],
    },
    Stage {
        id: "cts",
        label: "Clock Tree Synthesis",
        group: "Physical",
        kind: NodeKind::ClockTree,
        from: Some("OpenROAD.CTS"),
        // The third one, after optimizing the timing.
        to: Some("OpenROAD.STAMidPNR-2"),
        outputs: &[ArtifactKind::Def, ArtifactKind::Odb],
        settings: &[],
    },
    Stage {
        id: "route",
        label: "Routing",
        group: "Physical",
        kind: NodeKind::Routing,
        from: Some("OpenROAD.GlobalRouting"),
        to: Some("Checker.WireLength"),
        outputs: &[
            ArtifactKind::Def,
            ArtifactKind::Odb,
            ArtifactKind::DrcReport,
        ],
        settings: &["GRT_REPAIR_ANTENNAS"],
    },
    Stage {
        id: "signoff",
        label: "Signoff (DRC / LVS / GDSII)",
        group: "Signoff",
        kind: NodeKind::Finishing,
        from: Some("OpenROAD.FillInsertion"),
        to: None,
        outputs: &[
            ArtifactKind::Gdsii,
            ArtifactKind::DrcReport,
            ArtifactKind::LvsReport,
            ArtifactKind::MetricsJson,
        ],
        settings: &["RUN_MAGIC_DRC", "RUN_KLAYOUT_DRC", "RUN_LVS"],
    },
];

pub(crate) fn nodes() -> Vec<FlowNode> {
    let node = |(i, stage): (usize, &Stage)| FlowNode {
        id: stage.id.into(),
        label: stage.label.into(),
        kind: stage.kind.clone(),
        domain: DesignDomain::Digital,
        group: stage.group.into(),
        depends_on: STAGES[..i]
            .iter()
            .map(|s| s.id.into())
            .next_back()
            .into_iter()
            .collect(),
        inputs: match i {
            0 => vec![ArtifactKind::Verilog],
            1 => vec![ArtifactKind::Netlist],
            _ => vec![ArtifactKind::Odb],
        },
        outputs: stage.outputs.to_vec(),
        backend_params: BTreeMap::from([
            ("flow".into(), json!("Classic")),
            ("from".into(), json!(stage.from)),
            ("to".into(), json!(stage.to)),
        ]),
        status: NodeStatus::Pending,
        started_at: None,
        finished_at: None,
        produced_artifacts: vec![],
    };
    STAGES.iter().enumerate().map(node).collect()
}

/// Everything that the result of each stage depends on, in the order of the stages. `files` are the
/// generated ones, and `sources` are the checksums of the source files.
pub(crate) fn inputs(
    project: &ProjectManifest,
    config: &Value,
    files: &BTreeMap<String, String>,
    tools: &ToolSettings,
    sources: Vec<String>,
) -> Vec<Value> {
    let mut known = config.clone();
    for key in STAGES.iter().flat_map(|stage| stage.settings) {
        // Not known to the stages before.
        known.as_object_mut().and_then(|known| known.remove(*key));
    }
    // Synthesis needs the files of the macros, but not their places.
    let macros = known.get_mut("MACROS").and_then(Value::as_object_mut);
    let macros = macros.into_iter().flatten();
    for files in macros.filter_map(|(_, files)| files.as_object_mut()) {
        files.remove("instances");
    }
    let mut inputs = json!({
        "config": known,
        "tools": tools,
        "sources": sources,
        "pdk": project.pdk,
        "target": project.target,
    });
    let stubs = files.iter().filter(|(name, _)| name.ends_with(".bb.v"));
    let stubs: BTreeMap<&String, &String> = stubs.collect();
    if !stubs.is_empty() {
        inputs["stubs"] = json!(stubs);
    }
    let stages = STAGES.iter().map(|stage| {
        for key in stage.settings {
            inputs["config"][key] = config[key].clone();
        }
        let file = match stage.id {
            "floorplan" => Some(("power_grid", PDN_MACROS_TCL)),
            "place" => Some(("pin_order", PIN_ORDER_CFG)),
            _ => None,
        };
        if let Some((key, content)) = file.and_then(|(key, name)| Some((key, files.get(name)?))) {
            inputs[key] = json!(content);
        }
        if stage.id == "floorplan" && config["MACROS"].is_object() {
            inputs["config"]["MACROS"] = config["MACROS"].clone();
        }
        inputs.clone()
    });
    stages.collect()
}

/// A completed stage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Completed {
    /// The file manager reads these fields as well.
    #[serde(flatten)]
    pub(crate) checkpoint: StageCheckpoint,
    pub(crate) inputs: Value,
    /// Number of its last step. LibreLane counts them over the whole run.
    pub(crate) last_step: u32,
    pub(crate) warnings: bool,
    pub(crate) metrics: RunMetrics,
}

/// Content of `stages.json` in the run directory of a project.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Progress {
    /// What the stages of the current run depend on, see [`inputs`].
    pub(crate) inputs: Vec<Value>,
    /// The first stages of the flow. There are no gaps.
    pub(crate) stages: Vec<Completed>,
}

impl Progress {
    /// Forgets stages that are out of date and all that follow them. `exists` tells whether the
    /// results are still there.
    pub(crate) fn update(&mut self, inputs: Vec<Value>, exists: impl Fn(&Completed) -> bool) {
        let valid = self.stages.iter().zip(&inputs).zip(&STAGES);
        let valid = valid.take_while(|((completed, inputs), stage)| {
            completed.checkpoint.node_id == stage.id
                && completed.inputs == **inputs
                && exists(completed)
        });
        let count = valid.count();
        self.stages.truncate(count);
        self.inputs = inputs;
    }

    /// Forgets a stage and all that follow it. Those before it are kept, whatever they were made with.
    pub(crate) fn start_at(&mut self, stage: &str, inputs: Vec<Value>) {
        let first = self.stages.iter();
        let mut first = first.map(|completed| completed.checkpoint.node_id.as_str());
        if let Some(index) = first.position(|id| id == stage) {
            self.stages.truncate(index);
        }
        self.inputs = inputs;
    }
}
