//! Finds the netlist of the last synthesis, unless it is about other sources than those that the project has now.

use openhighway_core::{ProjectManifest, Result};
use openhighway_workspace::{
    MadeNetlist, Workspace, cdc_fingerprint, is_netlist_current, is_verilog, portable_path,
    rtl_inputs, save_netlist_inputs, work_dir,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::graph::Graph;
use super::netlist;
use crate::changes::changed_since;

/// Netlist of the design before it is mapped to cells, which our ORFS backend writes next to the
/// results of the synthesis.
pub const ORFS_RTL_NETLIST: &str = "1_openhighway_rtl.json";

/// Larger netlists would need more memory than the machine may have.
const MAX_NETLIST_BYTES: u64 = 512 << 20;

/// What a synthesis is going to read. Asked for before it starts, because anybody may change the sources while it runs.
#[derive(Debug, Clone, Default)]
pub struct SynthesisInputs {
    /// None if the project has no RTL, or cannot be read.
    fingerprint: Option<String>,
    /// The netlist that an earlier synthesis has left.
    earlier: Option<MadeNetlist>,
}

impl SynthesisInputs {
    /// Reads all sources of a project. Blocking.
    pub fn of(workspace: &Workspace, project: &ProjectManifest) -> Self {
        let fingerprint = cdc_fingerprint(workspace.root(), project);
        Self {
            fingerprint: fingerprint.ok().flatten(),
            earlier: made_by_flow(workspace, &project.id),
        }
    }

    /// Remembers after the synthesis that its netlist was made of these. If the tools have left the earlier one alone,
    /// what is known about that stays as it is.
    pub fn save(&self, workspace: &Workspace, project_id: &str) -> Result<()> {
        let made =
            made_by_flow(workspace, project_id).filter(|made| Some(made) != self.earlier.as_ref());
        match (made, &self.fingerprint) {
            (Some(made), Some(inputs)) => {
                save_netlist_inputs(workspace.root(), project_id, made, inputs.clone())
            }
            _ => Ok(()),
        }
    }
}

/// In the order in which they were written.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    modified: SystemTime,
    path: PathBuf,
    /// Written by the user, and not by a flow.
    is_own: bool,
}

/// All netlists in the run directory of a project.
fn candidates(work: &Path) -> impl Iterator<Item = Candidate> {
    let mut made = Vec::new();
    // `results/<platform>/<design>/<variant>`
    for platform in entries(&work.join("results")) {
        for design in entries(&platform) {
            for variant in entries(&design) {
                made.push(variant.join(ORFS_RTL_NETLIST));
            }
        }
    }
    let steps = entries(&work.join("runs/openhighway")).into_iter();
    for step in steps.filter(|step| name(step).contains("yosys-jsonheader")) {
        let files = entries(&step).into_iter();
        made.extend(files.filter(|file| name(file).ends_with(".h.json")));
    }
    let own = entries(work).into_iter();
    let own = own.filter(|file| name(file).ends_with(".yosys.json"));
    let made = made.into_iter().map(|path| (path, false));
    let all = made.chain(own.map(|path| (path, true)));
    all.filter_map(|(path, is_own)| {
        let details = path.metadata().ok()?;
        let is_usable = details.is_file() && (1..=MAX_NETLIST_BYTES).contains(&details.len());
        let modified = details.modified().ok()?;
        is_usable.then_some(Candidate {
            modified,
            path,
            is_own,
        })
    })
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl Candidate {
    fn made(&self, work: &Path) -> MadeNetlist {
        MadeNetlist {
            path: portable_path(self.path.strip_prefix(work).unwrap_or(&self.path)),
            modified: self.modified,
        }
    }
}

/// The latest netlist that a flow has left.
fn made_by_flow(workspace: &Workspace, project_id: &str) -> Option<MadeNetlist> {
    let work = workspace.locate(&work_dir(project_id)).ok()?;
    let made = candidates(&work).filter(|netlist| !netlist.is_own).max()?;
    Some(made.made(&work))
}

/// The latest netlist of a project, if it is about the sources as they are now. Otherwise, a warning tells why not.
pub(super) fn netlist_of(
    workspace: &Workspace,
    project: &ProjectManifest,
    warnings: &mut Vec<String>,
) -> Option<Graph> {
    let work = workspace.locate(&work_dir(&project.id)).ok()?;
    let latest = candidates(&work).max()?;
    let top = project.top_module.trim();
    let mut problem = latest.problem(workspace, project, &work);
    let mut graph = None;
    if problem.is_none() {
        let text = std::fs::read_to_string(&latest.path).unwrap_or_default();
        if latest.is_own {
            problem = removed_source(workspace, project, &text).map(|source| {
                format!("The netlist was made of '{source}', which is not among the sources")
            });
        }
        graph = netlist::read(&text, top).filter(|_| problem.is_none());
    }
    if graph.is_none() {
        warnings.push(match problem {
            Some(problem) => {
                format!("{problem}, so the sources were checked instead of the netlist")
            }
            None => {
                "The netlist of the last synthesis cannot be used. The sources were checked instead"
                    .into()
            }
        });
    }
    graph
}

impl Candidate {
    /// Why this netlist says nothing about the sources as they are now.
    fn problem(
        &self,
        workspace: &Workspace,
        project: &ProjectManifest,
        work: &Path,
    ) -> Option<String> {
        if let Some(source) = changed_since(workspace, &project.source_files, self.modified) {
            return Some(format!("{source} has changed since the last synthesis"));
        }
        if self.is_own {
            return None;
        }
        // Sources that were removed or added since, and settings, leave no trace in the times of the files.
        match is_netlist_current(workspace.root(), project, &self.made(work)) {
            Ok(Some(true)) => None,
            Ok(Some(false)) => Some(
                "The sources or settings of the project are not those of the last synthesis".into(),
            ),
            Ok(None) | Err(_) => {
                Some("It is not known which sources the last synthesis has read".into())
            }
        }
    }
}

/// A file that a netlist of the user was made of, but that the project does not have. Nobody knows more about its
/// inputs. The tools may have seen the files in other directories, so only the names count.
fn removed_source(workspace: &Workspace, project: &ProjectManifest, text: &str) -> Option<String> {
    let name = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
    let inputs = rtl_inputs(workspace.root(), project).ok()?;
    let known: HashSet<String> = inputs.iter().map(|path| name(path)).collect();
    let files = netlist::source_files(text, project.top_module.trim());
    files.into_iter().find(|file| {
        // Yosys has some files of its own for the mapping to cells.
        is_verilog(file) && !file.contains("/yosys/") && !known.contains(&name(file))
    })
}
