//! Finds the layouts that the stages of a flow left in the run directory of a project.

use openhighway_core::{Result, StageCheckpoint};
use serde::Deserialize;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use crate::work_dir;

struct Stage {
    node_id: &'static str,
    label: &'static str,
    /// File name without extension in the results of ORFS.
    orfs: &'static str,
    /// Steps of LibreLane, the most complete one first.
    librelane: &'static [&'static str],
}

const STAGES: [Stage; 6] = [
    Stage {
        node_id: "synth",
        label: "Synthesis",
        orfs: "1_synth",
        librelane: &[],
    },
    Stage {
        node_id: "floorplan",
        label: "Floorplan",
        orfs: "2_floorplan",
        librelane: &["openroad-generatepdn", "openroad-floorplan"],
    },
    Stage {
        node_id: "place",
        label: "Placement",
        orfs: "3_place",
        librelane: &["openroad-detailedplacement", "openroad-globalplacement"],
    },
    Stage {
        node_id: "cts",
        label: "Clock Tree",
        orfs: "4_cts",
        librelane: &["openroad-cts"],
    },
    Stage {
        node_id: "route",
        label: "Routing",
        orfs: "5_route",
        librelane: &["openroad-detailedrouting"],
    },
    Stage {
        node_id: "finish",
        label: "Final Layout",
        orfs: "6_final",
        librelane: &[],
    },
];

/// Written by the LibreLane backend.
#[derive(Deserialize)]
struct LibreLaneProgress {
    stages: Vec<StageCheckpoint>,
}

/// Layouts of a project by stage, in the order of the flow. Stages without any are left out. Only looks
/// into the run directory of the project, so one that has never run has none, whatever other projects
/// left in the workspace.
pub fn stage_checkpoints(workspace_root: &Path, project_id: &str) -> Result<Vec<StageCheckpoint>> {
    let work = PathBuf::from(work_dir(project_id));
    let search = Search { workspace_root };
    let orfs = search.orfs(&work.join("results"))?;
    // A project may have been moved from one backend to the other. The latest results count.
    let path = workspace_root.join(&work).join("stages.json");
    if let Ok(modified) = path.metadata().and_then(|m| m.modified())
        && orfs.as_ref().is_none_or(|(time, _)| *time <= modified)
        && let Ok(progress) = std::fs::read(&path)
        && let Ok(progress) = serde_json::from_slice::<LibreLaneProgress>(&progress)
    {
        let stages = progress.stages.into_iter();
        let stages = stages.filter_map(|stage| search.existing(&work, stage));
        return Ok(stages.collect());
    }
    match orfs {
        Some((_, checkpoints)) => Ok(checkpoints),
        None => search.librelane(&work.join("runs/openhighway")),
    }
}

struct Search<'a> {
    workspace_root: &'a Path,
}

/// Paths are relative to the workspace.
type Found = (PathBuf, Metadata);

impl Search<'_> {
    /// Leaves out files that are gone, or that are still on a remote server. So are those outside of the
    /// run directory `work`, which belong to something else.
    fn existing(&self, work: &Path, stage: StageCheckpoint) -> Option<StageCheckpoint> {
        let is_own = |path: &str| {
            let path = Path::new(path);
            path.starts_with(work) && !path.components().any(|c| c == Component::ParentDir)
        };
        let existing = |path: Option<String>| {
            path.filter(|path| {
                if !is_own(path) {
                    return false;
                }
                let metadata = self.workspace_root.join(path).metadata();
                metadata.is_ok_and(|m| m.is_file() && m.len() > 0)
            })
        };
        let stage = StageCheckpoint {
            def_path: existing(stage.def_path),
            odb_path: existing(stage.odb_path),
            gds_path: existing(stage.gds_path),
            ..stage
        };
        has_layout(&stage).then_some(stage)
    }

    /// Entries of a directory by name. None if there is no such directory.
    fn list(&self, dir: &Path) -> Result<Vec<Found>> {
        let entries = match std::fs::read_dir(self.workspace_root.join(dir)) {
            Ok(entries) => entries,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(vec![]);
            }
            Err(e) => return Err(e.into()),
        };
        let mut found: Vec<Found> = entries
            .flatten()
            // Files may disappear while a flow is running.
            .filter_map(|e| Some((dir.join(e.file_name()), e.path().metadata().ok()?)))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    fn directories(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        let entries = self.list(dir)?.into_iter();
        Ok(entries.filter(|e| e.1.is_dir()).map(|e| e.0).collect())
    }

    /// `results/<platform>/<design>/<variant>/2_floorplan.odb`
    fn orfs(&self, results: &Path) -> Result<Option<(SystemTime, Vec<StageCheckpoint>)>> {
        let mut latest: Option<(SystemTime, Vec<StageCheckpoint>)> = None;
        for platform in self.directories(results)? {
            for design in self.directories(&platform)? {
                for variant in self.directories(&design)? {
                    let files = self.list(&variant)?;
                    let modified = files.iter().filter_map(|f| f.1.modified().ok()).max();
                    let stages = STAGES.iter().filter_map(|stage| {
                        let own = files
                            .iter()
                            .filter(|f| f.0.file_stem().is_some_and(|s| s == stage.orfs));
                        checkpoint(stage, own)
                    });
                    let stages: Vec<_> = stages.collect();
                    // Others are left from before the design or its PDK was changed.
                    if let Some(modified) = modified
                        && !stages.is_empty()
                        && latest.as_ref().is_none_or(|(time, _)| *time < modified)
                    {
                        latest = Some((modified, stages));
                    }
                }
            }
        }
        Ok(latest)
    }

    /// Results from before the flow was divided into stages:
    /// `<run>/13-openroad-floorplan/<design>.def` and `<run>/final/def/<design>.def`
    fn librelane(&self, run: &Path) -> Result<Vec<StageCheckpoint>> {
        let mut steps: Vec<(u32, String, PathBuf)> = Vec::new();
        for dir in self.directories(run)? {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            if let Some((number, step)) = name.split_once('-')
                && let Ok(number) = number.parse()
            {
                steps.push((number, step.to_string(), dir.clone()));
            }
        }
        steps.sort();
        let mut checkpoints = Vec::new();
        for stage in &STAGES {
            if stage.node_id == "finish" {
                let mut files = Vec::new();
                for kind in ["def", "odb", "gds", "oas"] {
                    files.extend(self.list(&run.join("final").join(kind))?);
                }
                let stage = Stage {
                    node_id: "signoff",
                    ..*stage
                };
                checkpoints.extend(checkpoint(&stage, files.iter()));
                continue;
            }
            for step in stage.librelane {
                // Steps may be repeated. The last one counts.
                let mut dirs = steps.iter().rev().filter(|(_, name, _)| name == step);
                if let Some((.., dir)) = dirs.next()
                    && let Some(found) = checkpoint(stage, self.list(dir)?.iter())
                {
                    checkpoints.push(found);
                    break;
                }
            }
        }
        Ok(checkpoints)
    }
}

fn checkpoint<'a>(
    stage: &Stage,
    files: impl Iterator<Item = &'a Found>,
) -> Option<StageCheckpoint> {
    let mut found = StageCheckpoint {
        node_id: stage.node_id.into(),
        label: stage.label.into(),
        def_path: None,
        odb_path: None,
        gds_path: None,
    };
    let mut oasis = None;
    for (path, metadata) in files {
        // Interrupted tools leave empty files.
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        let slot = match path.extension().and_then(|e| e.to_str()) {
            Some("def") => &mut found.def_path,
            Some("odb") => &mut found.odb_path,
            Some("gds" | "gdsii") => &mut found.gds_path,
            Some("oas" | "oasis") => &mut oasis,
            _ => continue,
        };
        *slot = Some(crate::paths::portable(path));
    }
    // More tools can read GDSII.
    found.gds_path = found.gds_path.or(oasis);
    has_layout(&found).then_some(found)
}

fn has_layout(stage: &StageCheckpoint) -> bool {
    stage.def_path.is_some() || stage.odb_path.is_some() || stage.gds_path.is_some()
}
