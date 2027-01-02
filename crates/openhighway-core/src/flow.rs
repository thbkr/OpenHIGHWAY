use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::{CoreError, Result};

/// Broad domain of a design node or project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignDomain {
    Digital,
    Analog,
    MixedSignal,
}

/// Semantic category of a step in any EDA DAG.
/// Designed to cover Digital RTL-to-GDS, Simulation, Analog SPICE sweeps, and Mixed-Signal integration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    // Digital front-end & verification
    Lint,
    Simulation,
    Synthesis,
    // Digital physical design
    Floorplan,
    Placement,
    ClockTree,
    Routing,
    Finishing,
    // Signoff & extraction
    TimingAnalysis,
    ParasiticExtraction,
    Drc,
    Lvs,
    // Analog & mixed-signal
    SchematicExport,
    SpiceSimulation,
    CornerSummarize,
    MacroAbstract,
    // Escape hatch for plugins / user steps
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Queued,
    Running,
    Succeeded,
    SucceededWithWarnings,
    Failed,
    Skipped,
    Cancelled,
}

/// Typed artifact exchanged between DAG nodes and exposed to viewers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Verilog,
    SystemVerilog,
    Sdc,
    Netlist,
    Odb,
    Def,
    Lef,
    Liberty,
    Spef,
    Gdsii,
    Oasis,
    SpiceNetlist,
    SpiceRaw,
    Vcd,
    Fst,
    DrcReport,
    LvsReport,
    TimingReport,
    MetricsJson,
    Log,
    Custom(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub id: String,
    pub kind: ArtifactKind,
    /// Relative path inside the execution workspace (portable across Local / Docker / SSH).
    pub relative_path: String,
    pub size_bytes: Option<u64>,
    pub sha256: Option<String>,
}

/// A single executable unit inside a flow DAG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub kind: NodeKind,
    pub domain: DesignDomain,
    /// Optional visual grouping (e.g. "Synthesis", "Physical Design", "PVT Corners").
    pub group: String,
    /// IDs of upstream nodes that must complete before this node can run.
    pub depends_on: Vec<String>,
    /// Declared input/output artifact keys for incremental caching & viewer linking.
    pub inputs: Vec<ArtifactKind>,
    pub outputs: Vec<ArtifactKind>,
    /// Backend-specific command or target metadata (e.g., ORFS make target, ngspice corner params).
    pub backend_params: BTreeMap<String, serde_json::Value>,
    pub status: NodeStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub produced_artifacts: Vec<ArtifactRef>,
}

/// Directed Acyclic Graph representing a complete digital, analog, or mixed-signal flow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowGraph {
    pub id: String,
    pub backend_id: String,
    pub nodes: Vec<FlowNode>,
}

impl FlowGraph {
    /// Validates that all dependencies exist and the graph contains no cycles,
    /// returning a deterministic topological execution order (grouped by parallelizable waves).
    pub fn execution_waves(&self) -> Result<Vec<Vec<String>>> {
        let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            if index_by_id.insert(n.id.as_str(), i).is_some() {
                return Err(CoreError::InvalidGraph(format!(
                    "duplicate node id '{}'",
                    n.id
                )));
            }
        }

        let mut indegree: HashMap<&str, usize> = HashMap::with_capacity(self.nodes.len());
        let mut dependents: HashMap<&str, Vec<&str>> = HashMap::with_capacity(self.nodes.len());

        for n in &self.nodes {
            indegree.insert(n.id.as_str(), n.depends_on.len());
            for dep in &n.depends_on {
                if !index_by_id.contains_key(dep.as_str()) {
                    return Err(CoreError::InvalidGraph(format!(
                        "node '{}' depends on unknown node '{}'",
                        n.id, dep
                    )));
                }
                dependents
                    .entry(dep.as_str())
                    .or_default()
                    .push(n.id.as_str());
            }
        }

        let mut ready: VecDeque<&str> = self
            .nodes
            .iter()
            .filter(|n| indegree[n.id.as_str()] == 0)
            .map(|n| n.id.as_str())
            .collect();

        let mut waves = Vec::new();
        let mut visited = 0usize;

        while !ready.is_empty() {
            let wave_len = ready.len();
            let mut wave = Vec::with_capacity(wave_len);
            for _ in 0..wave_len {
                let current = ready.pop_front().expect("queue non-empty");
                wave.push(current.to_string());
                visited += 1;

                if let Some(children) = dependents.get(current) {
                    for &child in children {
                        let deg = indegree.get_mut(child).expect("child in indegree");
                        *deg -= 1;
                        if *deg == 0 {
                            ready.push_back(child);
                        }
                    }
                }
            }
            waves.push(wave);
        }

        if visited != self.nodes.len() {
            return Err(CoreError::InvalidGraph(
                "cycle detected in flow graph".into(),
            ));
        }

        Ok(waves)
    }

    /// Computes the minimal subgraph required to execute up to `target_node_id` (inclusive).
    pub fn subgraph_to(&self, target_node_id: &str) -> Result<Vec<String>> {
        let by_id: HashMap<&str, &FlowNode> =
            self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        if !by_id.contains_key(target_node_id) {
            return Err(CoreError::NotFound(format!(
                "flow node '{}'",
                target_node_id
            )));
        }

        let mut needed: HashSet<&str> = HashSet::new();
        let mut stack = vec![target_node_id];
        while let Some(id) = stack.pop() {
            if needed.insert(id) {
                for dep in &by_id[id].depends_on {
                    stack.push(dep.as_str());
                }
            }
        }

        // Preserve topological order across waves.
        let ordered = self
            .execution_waves()?
            .into_iter()
            .flatten()
            .filter(|id| needed.contains(id.as_str()))
            .collect();

        Ok(ordered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_node(id: &str, deps: &[&str]) -> FlowNode {
        FlowNode {
            id: id.into(),
            label: id.into(),
            kind: NodeKind::Custom(id.into()),
            domain: DesignDomain::Digital,
            group: "Test".into(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            inputs: vec![],
            outputs: vec![],
            backend_params: BTreeMap::new(),
            status: NodeStatus::Pending,
            started_at: None,
            finished_at: None,
            produced_artifacts: vec![],
        }
    }

    #[test]
    fn computes_parallel_waves_for_fanout_dag() {
        let graph = FlowGraph {
            id: "sweep".into(),
            backend_id: "spice".into(),
            nodes: vec![
                dummy_node("netlist", &[]),
                dummy_node("tt_25c", &["netlist"]),
                dummy_node("ss_125c", &["netlist"]),
                dummy_node("ff_m40c", &["netlist"]),
                dummy_node("summary", &["tt_25c", "ss_125c", "ff_m40c"]),
            ],
        };

        let waves = graph.execution_waves().unwrap();
        assert_eq!(waves.len(), 3);
        assert_eq!(waves[0], vec!["netlist"]);
        assert_eq!(waves[1].len(), 3);
        assert_eq!(waves[2], vec!["summary"]);
    }

    #[test]
    fn detects_cycle() {
        let graph = FlowGraph {
            id: "bad".into(),
            backend_id: "test".into(),
            nodes: vec![dummy_node("a", &["b"]), dummy_node("b", &["a"])],
        };
        assert!(graph.execution_waves().is_err());
    }
}
