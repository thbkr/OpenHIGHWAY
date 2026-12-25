//! What is known about the final layout of a project, for packages and for reports.

use openhighway_core::{DesignReport, LecTargetStage, ProjectManifest, TapeoutChecklistItem};
use openhighway_reports::design_report;
use openhighway_workspace::{load_runs, work_dir};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::checklist::{Evidence, Proof, missing};
use super::files::{Flow, RESOLVED};
use crate::RtlOptions;
use crate::lec::{rtl_digest, saved_lec};
use crate::results::{netlists, newest};

/// Tools print their version soon after they start.
const MAX_HEADER_BYTES: u64 = 256 * 1024;

/// A project with what is needed to judge its layout.
pub(crate) struct Subject {
    pub(crate) project: ProjectManifest,
    pub(crate) flow: Option<Flow>,
    /// None if the settings are wrong, so that it is unknown how the sources are read.
    pub(crate) rtl: Option<RtlOptions>,
    /// Files that the backend would generate now.
    pub(crate) config: BTreeMap<String, String>,
    pub(crate) workspace_root: PathBuf,
}

/// The final layout of a project.
pub(crate) struct Layout {
    pub(crate) flow: Flow,
    /// Relative to the workspace.
    pub(crate) path: String,
    /// A result of an earlier stage that is newer.
    pub(crate) newer: Option<String>,
}

impl Subject {
    pub(crate) fn new(
        project: ProjectManifest,
        rtl: Option<RtlOptions>,
        config: BTreeMap<String, String>,
        workspace_root: PathBuf,
    ) -> Self {
        Self {
            flow: Flow::of(&project, work_dir(&project.id)),
            project,
            rtl,
            config,
            workspace_root,
        }
    }

    pub(crate) fn top(&self) -> &str {
        self.project.top_module.trim()
    }

    /// The final layout, if it is in the workspace.
    pub(crate) fn find(&self) -> Option<Layout> {
        let root = &self.workspace_root;
        let flow = self.flow.clone()?;
        let path = newest(root, &[flow.layout()])?;
        let flow = flow.with_layout(&path);
        let time = modified(&root.join(&path))?;
        let mut earlier = flow.earlier().into_iter();
        let newer = earlier.find(|file| modified(&root.join(file)).is_some_and(|t| t > time));
        Some(Layout { flow, path, newer })
    }

    /// What is known about the layout.
    pub(crate) fn evidence(&self, layout: Option<&Layout>, warnings: &mut Vec<String>) -> Evidence {
        let (root, project) = (&self.workspace_root, &self.project);
        let runs = load_runs(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The run history cannot be read: {e}"));
            vec![]
        });
        let run = runs.into_iter().rfind(|run| {
            let document = run.metrics.extra.get("layout_document");
            layout.is_some_and(|l| document.and_then(Value::as_str) == Some(&l.path))
        });
        let outdated = match (layout.and_then(|l| l.newer.as_ref()), &run) {
            (Some(newer), _) => Some(format!(
                "The layout is older than '{newer}' of an earlier stage. Run the flow to its last step again."
            )),
            (None, Some(run)) if run.pdk != project.pdk => Some(format!(
                "The layout was made for the PDK '{}' instead of '{}'. Run the flow again.",
                run.pdk, project.pdk
            )),
            _ => None,
        };
        // It is about the last stage that has run.
        let is_final = |report: &DesignReport| {
            let stage = report.stage.as_deref();
            report.backend_id == project.backend_id
                && stage.is_some_and(|stage| ["finish", "signoff"].contains(&stage))
        };
        let report = design_report(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The reports cannot be read: {e}"));
            DesignReport::default()
        });
        let layout = layout.map(|layout| {
            let size = root.join(&layout.path).metadata().map_or(0, |m| m.len());
            (layout.path.clone(), size)
        });
        Evidence {
            layout,
            outdated,
            run,
            report: Some(report).filter(is_final),
            proofs: self.proofs(),
        }
    }

    /// Results of LEC, and whether they are about the netlists and the RTL as they are now.
    fn proofs(&self) -> Vec<Proof> {
        let (root, id) = (&self.workspace_root, &self.project.id);
        let rtl = self.rtl.as_ref().and_then(|rtl| rtl_digest(rtl, root));
        let stages = [LecTargetStage::PostPnr, LecTargetStage::PostSynth];
        let proofs = stages.into_iter().filter_map(|stage| {
            let saved = saved_lec(root, id, stage)?;
            let netlist = newest(root, &netlists(stage, &work_dir(id), self.top()));
            let is_current = netlist.is_some_and(|netlist| {
                netlist == saved.result.netlist_path
                    && saved.netlist_sha256.is_some()
                    && saved.netlist_sha256 == sha256(&root.join(netlist))
                    && saved.rtl_sha256.is_some()
                    && saved.rtl_sha256 == rtl
            });
            Some(Proof { saved, is_current })
        });
        proofs.collect()
    }

    /// What does not fail a check, but should be known to whoever hands over the package.
    pub(crate) fn warn(
        &self,
        evidence: &Evidence,
        checklist: &[TapeoutChecklistItem],
        warnings: &mut Vec<String>,
    ) {
        let missing = missing(checklist);
        if !missing.is_empty() {
            warnings.push(format!("Not checked: {}.", missing.join(", ")));
        }
        if evidence.has_no_foundry_drc() {
            warnings.push(
                "Only the router has checked the layout for DRC errors. Check it with the rules of the foundry as well, e.g. with Magic or KLayout."
                    .into(),
            );
        }
        let proof = evidence.proof().filter(|proof| proof.is_current);
        if proof.is_some_and(|p| p.saved.result.target_stage == LecTargetStage::PostSynth) {
            warnings.push(
                "LEC has only compared the netlist after synthesis. Compare the final one as well."
                    .into(),
            );
        }
        if evidence.layout.is_none() {
            return;
        }
        let Some(run) = &evidence.run else {
            warnings.push("The run that made the layout is not in the history of the project, so the results of its checks are not known.".into());
            return;
        };
        let started = SystemTime::from(run.started_at);
        let is_newer = |file: &&String| {
            modified(&self.workspace_root.join(file)).is_some_and(|time| time > started)
        };
        let sources = &self.project.source_files;
        let changed: Vec<&str> = sources
            .iter()
            .filter(is_newer)
            .map(|f| f.as_str())
            .collect();
        if !changed.is_empty() {
            warnings.push(format!(
                "Sources were changed after the run that made the layout: {}.",
                changed.join(", ")
            ));
        }
        let work = self.workspace_root.join(work_dir(&self.project.id));
        let is_other = |(name, now): (&String, &String)| {
            std::fs::read_to_string(work.join(name)).is_ok_and(|text| text != *now)
        };
        if self.config.iter().any(is_other) {
            warnings.push(
                "The settings of the project are not those of the run that made the layout.".into(),
            );
        }
    }

    /// Versions of the tools that say so in their logs.
    pub(crate) fn tool_versions(&self, flow: &Flow) -> BTreeMap<String, String> {
        let root = &self.workspace_root;
        let mut versions = BTreeMap::new();
        for (pattern, tool) in flow.versions() {
            let logs = flow.find(root, pattern);
            let version = logs.iter().find_map(|log| {
                let start = File::open(root.join(log)).ok()?.take(MAX_HEADER_BYTES);
                version_in(BufReader::new(start), tool)
            });
            versions.extend(version.map(|version| (tool.to_string(), version)));
        }
        let resolved = std::fs::read(root.join(flow.path(RESOLVED)));
        let resolved = resolved
            .ok()
            .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
        let librelane = resolved.as_ref().map(|r| &r["meta"]["librelane_version"]);
        if let Some(version) = librelane.and_then(Value::as_str) {
            versions.insert("LibreLane".into(), version.into());
        }
        versions
    }
}

/// The version in a line such as `Yosys 0.71 (git sha1 ...)` or `Magic 8.3 revision 715`.
fn version_in(log: impl BufRead, tool: &str) -> Option<String> {
    log.split(b'\n')
        .map_while(|line| line.ok())
        .find_map(|line| {
            let line = String::from_utf8_lossy(&line).into_owned();
            let mut words = line
                .split_whitespace()
                .skip_while(|word| *word != tool)
                .skip(1);
            let version = words.next()?;
            if !version.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            Some(match (words.next(), words.next()) {
                (Some("revision"), Some(revision)) => format!("{version}.{revision}"),
                _ => version.into(),
            })
        })
}

pub(crate) fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

fn sha256(path: &Path) -> Option<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(path).ok()?, &mut hash).ok()?;
    Some(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests;
