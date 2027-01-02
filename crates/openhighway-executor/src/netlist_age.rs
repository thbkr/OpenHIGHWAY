//! Tells whether the netlist of a gate-level simulation is older than the RTL. Such a simulation shows what
//! the design was, not what it is.

use openhighway_core::{ProjectManifest, Result, RunRecord};
use openhighway_rtl::design_sources;
use openhighway_workspace::{
    Workspace, is_verilog, is_verilog_header, load_runs, rtl_inputs, sources_fingerprint,
};
use std::path::Path;
use std::time::SystemTime;

use crate::resume::is_resumed;

/// More of them are only counted.
const MAX_NAMED: usize = 3;

/// The warning about a netlist, unless it was made from the RTL as it is now. `made` is when it was written,
/// and `others` are files that are compiled in addition to it, such as the testbench.
pub(crate) fn warning(
    workspace_root: &Path,
    project: &ProjectManifest,
    netlist: &str,
    made: SystemTime,
    others: &[&String],
) -> Result<Option<String>> {
    // The flow has read the sources at some time after its start. Without a record of it, nothing is known
    // about those that were changed while it ran.
    let runs = load_runs(workspace_root, &project.id).unwrap_or_default();
    let run = runs.iter().rev().find(|run| {
        let finished = run.finished_at.map(SystemTime::from);
        SystemTime::from(run.started_at) <= made && finished.is_some_and(|time| made <= time)
    });
    // Also if they were written again, e.g. by a version control system.
    if let Some(before) = run.and_then(|run| run.sources_fingerprint.as_ref())
        && sources_fingerprint(workspace_root, project)? == *before
    {
        return Ok(None);
    }
    // One that started in the middle of the flow has read nothing: the sources are those of an earlier run.
    let reader = run.map(|run| match is_resumed(run) {
        true => {
            let is_same = |r: &&RunRecord| r.sources_fingerprint == run.sources_fingerprint;
            runs.iter().find(is_same).unwrap_or(run)
        }
        false => run,
    });
    let read = reader.map_or(made, |run| run.started_at.into());

    let workspace = Workspace::open(workspace_root)?;
    let modified = |file: &String| {
        workspace
            .locate(file)
            .ok()?
            .metadata()
            .ok()?
            .modified()
            .ok()
    };
    let mut changed = rtl(&workspace, workspace_root, project, others)?;
    changed.retain(|file| modified(file).is_some_and(|time| time > read));
    if changed.is_empty() {
        return Ok(None);
    }
    let more = match changed.len().saturating_sub(MAX_NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    changed.truncate(MAX_NAMED);
    Ok(Some(format!(
        "Stale netlist: RTL sources were modified after '{netlist}' was generated ({}{more}) — re-run Synthesis/PnR before trusting gate-level results.",
        changed.join(", ")
    )))
}

/// The files that the netlist depends on, without testbenches.
fn rtl(
    workspace: &Workspace,
    workspace_root: &Path,
    project: &ProjectManifest,
    others: &[&String],
) -> Result<Vec<String>> {
    let sources = project.source_files.iter();
    let sources = sources.filter(|file| is_verilog(file) || is_verilog_header(file));
    let texts = sources.clone();
    let texts = texts.filter_map(|file| Some((file.clone(), workspace.read_lossy(file).ok()?)));
    let texts: Vec<(String, String)> = texts.collect();
    let design = design_sources(&texts, project.top_module.trim());
    let design = design.unwrap_or_else(|| {
        let known = sources.filter(|file| !others.contains(file));
        known.cloned().collect()
    });
    let project = ProjectManifest {
        source_files: design,
        ..project.clone()
    };
    rtl_inputs(workspace_root, &project)
}
