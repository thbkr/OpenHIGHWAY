//! Finds the files that the stages of a flow leave for people: layouts, netlists, reports and waveforms.

use openhighway_core::{ArtifactKind, ArtifactRef, FlowGraph, ProjectManifest, Result};
use openhighway_workspace::{load_runs, matching_files, stage_checkpoints};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

#[cfg(test)]
mod tests;

/// Files that a stage of a backend leaves. Its layouts need none, since those of all backends are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPattern {
    pub node_id: String,
    /// Not [`ArtifactKind::Custom`], which clients cannot show.
    pub kind: ArtifactKind,
    /// Relative to the workspace. `*` stands for any part of a name.
    pub path: String,
}

impl ArtifactPattern {
    pub fn new(node_id: &str, kind: ArtifactKind, path: String) -> Self {
        Self {
            node_id: node_id.into(),
            kind,
            path,
        }
    }
}

/// Artifacts by the id of the node that made them.
pub(crate) type Artifacts = BTreeMap<String, Vec<ArtifactRef>>;

struct Found {
    artifact: ArtifactRef,
    modified: SystemTime,
}

/// All files on this computer, by node. Those on a server that were not downloaded are not among them.
#[derive(Default)]
pub(crate) struct Files(BTreeMap<String, Vec<Found>>);

impl Files {
    /// Blocking.
    pub(crate) fn find(
        root: &Path,
        project: &ProjectManifest,
        patterns: &[ArtifactPattern],
    ) -> Result<Self> {
        let mut files = Self::default();
        let top = project.top_module.trim();
        for stage in stage_checkpoints(root, &project.id)? {
            for path in [stage.gds_path, stage.def_path, stage.odb_path] {
                // They may be left from before the design had this name.
                if let Some(path) = path.filter(|path| is_named(path, top))
                    && let Some(kind) = layout_kind(&path)
                {
                    files.add(root, &stage.node_id, kind, path);
                }
            }
        }
        for pattern in patterns {
            // The name of a design is a part of some of them.
            if pattern.path.split('/').any(|part| part == "..") {
                continue;
            }
            for path in matching_files(root, &pattern.path) {
                files.add(root, &pattern.node_id, pattern.kind.clone(), path);
            }
        }
        Ok(files)
    }

    fn add(&mut self, root: &Path, node_id: &str, kind: ArtifactKind, path: String) {
        let Ok(metadata) = root.join(&path).metadata() else {
            return;
        };
        // Interrupted tools leave empty files, but no violations are an empty file as well.
        let may_be_empty = kind == ArtifactKind::DrcReport;
        let Ok(modified) = metadata.modified() else {
            return;
        };
        let own = self.0.entry(node_id.into()).or_default();
        let is_known = own.iter().any(|found| found.artifact.relative_path == path);
        if is_known || (metadata.len() == 0 && !may_be_empty) {
            return;
        }
        let artifact = ArtifactRef {
            id: format!("{node_id}:{path}"),
            kind,
            relative_path: path,
            size_bytes: Some(metadata.len()),
            sha256: None,
        };
        own.push(Found { artifact, modified });
    }

    /// Those of a run, whose stages say from when on they made them. None if it does not matter, because the
    /// flow would have replaced them.
    pub(crate) fn of_stages(mut self, stages: &BTreeMap<String, Option<SystemTime>>) -> Artifacts {
        self.0.retain(|node, own| {
            let Some(since) = stages.get(node) else {
                return false;
            };
            own.retain(|found| since.is_none_or(|since| found.modified >= since));
            !own.is_empty()
        });
        self.into_artifacts()
    }

    /// Those that belong together, whichever runs made them: nothing before a stage is newer than its files.
    fn up_to_date(mut self, graph: &FlowGraph) -> Artifacts {
        let mut newest: BTreeMap<&str, SystemTime> = BTreeMap::new();
        // Nodes come after those that they depend on.
        for node in graph.execution_waves().unwrap_or_default().iter().flatten() {
            let Some(node) = graph.nodes.iter().find(|n| n.id == *node) else {
                continue;
            };
            let before = node.depends_on.iter();
            let before = before
                .filter_map(|id| newest.get(id.as_str()))
                .max()
                .copied();
            let own = self.0.get(&node.id).into_iter().flatten();
            let own = own.map(|found| found.modified).max();
            if own < before {
                self.0.remove(&node.id);
            }
            if let Some(time) = own.max(before) {
                newest.insert(&node.id, time);
            }
        }
        self.into_artifacts()
    }

    fn into_artifacts(self) -> Artifacts {
        let nodes = self.0.into_iter();
        let artifacts = nodes.map(|(node, own)| {
            let own = own.into_iter().map(|found| found.artifact);
            (node, own.collect())
        });
        artifacts.collect()
    }
}

/// `results/sky130hd/top/base/6_final.gds` or `final/gds/top.gds`
fn is_named(path: &str, top: &str) -> bool {
    path.split('/').any(|part| {
        part.strip_prefix(top)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

fn layout_kind(path: &str) -> Option<ArtifactKind> {
    let (_, extension) = path.rsplit_once('.')?;
    Some(match extension {
        "gds" | "gdsii" => ArtifactKind::Gdsii,
        "oas" | "oasis" => ArtifactKind::Oasis,
        "def" => ArtifactKind::Def,
        "odb" => ArtifactKind::Odb,
        _ => return None,
    })
}

/// Adds the results of earlier runs to the plan of a flow, as far as they are about this project. Blocking.
pub(crate) fn add_existing(
    root: &Path,
    project: &ProjectManifest,
    patterns: &[ArtifactPattern],
    graph: &mut FlowGraph,
) -> Result<()> {
    let files = Files::find(root, project, patterns)?;
    if files.0.is_empty() {
        return Ok(());
    }
    // Not every path tells the PDK.
    let runs = load_runs(root, &project.id)?;
    let last = runs
        .iter()
        .rfind(|run| run.backend_id == project.backend_id);
    if last.is_some_and(|run| run.pdk.trim() == project.pdk.trim()) {
        add_to(graph, files.up_to_date(graph));
    }
    Ok(())
}

pub(crate) fn add_to(graph: &mut FlowGraph, mut artifacts: Artifacts) {
    for node in &mut graph.nodes {
        if let Some(own) = artifacts.remove(&node.id) {
            node.produced_artifacts = own;
        }
    }
}
