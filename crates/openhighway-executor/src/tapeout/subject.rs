//! What is known about the final layout of a project, for packages and for reports.

use chrono::{DateTime, Utc};
use openhighway_core::{DesignReport, LecTargetStage, ProjectManifest, RunRecord};
use openhighway_reports::design_report;
use openhighway_workspace::{
    Workspace, lec_fingerprint, load_runs, newest_file, parse_python_json, stage_netlist, work_dir,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::audits::Audits;
use super::checklist::{Evidence, Outdated, Proof};
use super::files::{Flow, RESOLVED};
use super::readiness::{Checklist, Status};
use crate::RtlOptions;
use crate::lec::{rtl_digests, saved_lec};

/// Settings with constraints that someone wrote.
const SDC_SETTINGS: [&str; 3] = ["custom_sdc_file", "PNR_SDC_FILE", "SIGNOFF_SDC_FILE"];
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

/// What there is to say about the final layout of a digital design.
pub(crate) struct Assessment {
    pub(crate) evidence: Evidence,
    pub(crate) audits: Audits,
    pub(crate) checklist: Checklist,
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

    /// Whether the checks of analog circuits apply, instead of those of digital designs.
    pub(crate) fn is_analog(&self) -> bool {
        openhighway_rtl::is_simulated_circuit(&self.project)
    }

    pub(crate) fn top(&self) -> &str {
        self.project.top_module.trim()
    }

    /// The final layout, if it is in the workspace.
    pub(crate) fn find(&self) -> Option<Layout> {
        let root = &self.workspace_root;
        let flow = self.flow.clone()?;
        let latest = newest_file(root, &flow.layouts())?;
        let flow = flow.with_layout(&latest);
        // If one run has both, that of the flow is the GDSII file.
        let mut layouts = flow.layouts().into_iter();
        let path = layouts.find_map(|layout| newest_file(root, &[layout]))?;
        let time = modified(&root.join(&path))?;
        let mut earlier = flow.earlier().into_iter();
        let newer = earlier.find(|file| modified(&root.join(file)).is_some_and(|t| t > time));
        Some(Layout { flow, path, newer })
    }

    /// Judges the final layout, for packages as well as for reports.
    pub(crate) fn assess(
        &self,
        workspace: &Workspace,
        layout: Option<&Layout>,
        warnings: &mut Vec<String>,
    ) -> Assessment {
        let evidence = self.evidence(layout, warnings);
        let audits = Audits::run(workspace, &self.project);
        let mut checks = evidence.checks();
        checks.extend(audits.checks());
        let integration = self.analog_integration(workspace, layout);
        // The digital checks may all have passed, so this is told before anything else.
        let caveat = integration.iter().find(|c| c.status != Status::Pass);
        warnings.splice(0..0, caveat.map(|check| check.detail.clone()));
        checks.extend(integration);
        let checklist = Checklist::new(&self.workspace_root, &self.project.pdk, checks);
        self.warn(&evidence, &checklist, warnings);
        Assessment {
            evidence,
            audits,
            checklist,
        }
    }

    /// What is known about the layout.
    fn evidence(&self, layout: Option<&Layout>, warnings: &mut Vec<String>) -> Evidence {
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
            changed: run.as_ref().and_then(|run| self.changes_since(run)),
            run,
            report: Some(report).filter(is_final),
            proofs: self.proofs(),
        }
    }

    /// Results of LEC, and whether they are about the netlists and the RTL as they are now. They are not if the
    /// fingerprint is another one, by which the UI tells the same.
    fn proofs(&self) -> Vec<Proof> {
        let (root, id) = (&self.workspace_root, &self.project.id);
        let rtl = self.rtl.as_ref().and_then(|rtl| rtl_digests(rtl, root));
        let stages = [LecTargetStage::PostPnr, LecTargetStage::PostSynth];
        let proofs = stages.into_iter().filter_map(|stage| {
            let saved = saved_lec(root, id, stage)?;
            let netlist = stage_netlist(root, &self.project, stage);
            let now = lec_fingerprint(root, &self.project, stage).ok().flatten();
            let is_same = netlist.is_some_and(|netlist| {
                now.is_some()
                    && now == saved.result.sources_fingerprint
                    && netlist == saved.result.netlist_path
                    && saved.netlist_sha256.is_some()
                    && saved.netlist_sha256 == sha256(&root.join(netlist))
            });
            let before = saved.rtl_sha256.as_ref().filter(|_| is_same);
            let outdated = match (before, &rtl) {
                (Some(before), Some(rtl)) if *before == rtl.now => None,
                (Some(before), Some(rtl)) if Some(before) == rtl.unreliable.as_ref() => {
                    Some(Outdated::ByVersion)
                }
                _ => Some(Outdated::ByInputs),
            };
            Some(Proof { saved, outdated })
        });
        proofs.collect()
    }

    /// Files with constraints of the project.
    pub(crate) fn constraints(&self) -> impl Iterator<Item = &str> {
        let files = SDC_SETTINGS.iter();
        let files = files.filter_map(|key| self.project.config.get(*key)?.as_str());
        files.map(str::trim).filter(|file| !file.is_empty())
    }

    /// Everything that the layout is made from, as far as it is in the workspace.
    fn inputs(&self) -> Vec<String> {
        let project = &self.project;
        let headers = self
            .rtl
            .as_ref()
            .map(|rtl| rtl.headers(&self.workspace_root));
        let macros = project.macros.iter().flat_map(|reference| {
            let library = reference.lib_path.as_ref();
            [&reference.lef_path, &reference.gds_path]
                .into_iter()
                .chain(library)
        });
        let sources = project.source_files.iter();
        let files = sources.chain(headers.iter().flatten()).chain(macros);
        let files = files.map(String::as_str).chain(self.constraints());
        let mut seen = BTreeSet::new();
        files
            .filter(|file| !file.trim().is_empty() && seen.insert(*file))
            .map(String::from)
            .collect()
    }

    /// Inputs that somebody has changed since then.
    pub(crate) fn changed_since(&self, time: DateTime<Utc>) -> Vec<String> {
        let mut files = self.inputs();
        let is_newer =
            |file: &String| modified(&self.workspace_root.join(file)) > Some(time.into());
        files.retain(is_newer);
        files
    }

    /// What is not as it was when a run started.
    pub(super) fn changes_since(&self, run: &RunRecord) -> Option<String> {
        let changed = self.changed_since(run.started_at);
        if !changed.is_empty() {
            return Some(format!(
                "Sources were changed after the run that made it: {}.",
                changed.join(", ")
            ));
        }
        let work = self.workspace_root.join(work_dir(&self.project.id));
        // The testbench of a circuit also depends on what its netlists have.
        let is_known = |name: &str| !self.is_analog() || name.contains('/');
        let is_other = |(name, now): (&String, &String)| {
            let made = std::fs::read_to_string(work.join(name));
            is_known(name) && made.is_ok_and(|text| text != *now)
        };
        self.config
            .iter()
            .any(is_other)
            .then(|| "The settings of the project are not those of the run that made it.".into())
    }

    /// What does not fail a check, but should be known to whoever hands over the package.
    fn warn(&self, evidence: &Evidence, checklist: &Checklist, warnings: &mut Vec<String>) {
        let missing = checklist.missing();
        if !missing.is_empty() {
            warnings.push(format!("Not checked: {}.", missing.join(", ")));
        }
        if evidence.has_no_foundry_drc() {
            warnings.push(
                "Only the router has checked the layout for DRC errors. Check it with the rules of the foundry as well, e.g. with Magic or KLayout."
                    .into(),
            );
        }
        let proof = evidence.proof().filter(|proof| proof.is_current());
        if proof.is_some_and(|p| p.saved.result.target_stage == LecTargetStage::PostSynth) {
            warnings.push(
                "LEC has only compared the netlist after synthesis. Compare the final one as well."
                    .into(),
            );
        }
        if evidence.layout.is_some() && evidence.run.is_none() {
            warnings.push("The run that made the layout is not in the history of the project, so the results of its checks are not known.".into());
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
        let resolved = std::fs::read_to_string(root.join(flow.path(RESOLVED)));
        let resolved = resolved.ok().and_then(|text| parse_python_json(&text).ok());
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
