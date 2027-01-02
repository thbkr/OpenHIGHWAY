//! Finds signals that go from one clock or reset to another without a synchronizer.
//!
//! The design is read from the netlist of the last synthesis if there is one, and otherwise from its
//! sources. The rules are the same for both.

mod graph;
mod latest_netlist;
mod netlist;
mod rules;
mod shape;
mod structural;

use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, CoreError, DiagnosticSeverity, ProjectManifest, Result,
};
use openhighway_workspace::{Workspace, cdc_fingerprint, save_cdc_audit, sources_fingerprint};
use std::collections::BTreeSet;
use std::time::Instant;

use crate::macro_checks::needs_no_source;
use crate::preflight::audited_sources;
use crate::scan::read;
use graph::Graph;
use latest_netlist::netlist_of;

pub use latest_netlist::{ORFS_RTL_NETLIST, SynthesisInputs};

/// How the warning about modules without a source begins.
pub const MISSING_MODULES: &str = "These modules are not in the sources";

/// Checks all clock and reset domain crossings of a project. `load_cdc_audit` finds the result again. A design with
/// missing modules never passes, unless these are hard macros of the project or cells of the PDK. Blocking.
pub fn cdc_audit(workspace: &Workspace, request: &CdcAuditRequest) -> Result<CdcAuditResponse> {
    let start = Instant::now();
    let project = &request.project;
    let paths = audited_sources(workspace, project)?;

    // Before anything is read, so that a change in the meantime is noticed.
    let sources_fingerprint = sources_fingerprint(workspace.root(), project).ok();
    let inputs = cdc_fingerprint(workspace.root(), project).ok().flatten();
    let mut warnings = Vec::new();
    // Synthesis stops at missing modules, so its netlist has none.
    let mut is_complete = true;
    let (engine, graph): (&str, Graph) = match netlist_of(workspace, project, &mut warnings) {
        Some(graph) => ("yosys_netlist", graph),
        None => {
            let texts = paths.iter().map(|path| read(workspace, path));
            let texts = texts.collect::<Result<Vec<String>>>()?;
            let files = paths.iter().zip(&texts);
            let files: Vec<(&str, &str)> = files.map(|(p, t)| (p.as_str(), t.as_str())).collect();
            let design =
                structural::read(&files, &project.top_module).map_err(CoreError::Config)?;
            let mut missing = design.missing.iter();
            is_complete = missing.all(|module| needs_no_source(project, module));
            warnings.extend(design.warnings);
            ("rust_structural", design.graph)
        }
    };

    let mut findings = rules::audit(&graph);
    for violation in &mut findings.violations {
        // Tools that run in a container know the workspace by another path.
        let path = violation.file_path.take();
        violation.file_path = path.and_then(|path| source_path(workspace, &paths, &path));
        violation.line = violation.line.filter(|_| violation.file_path.is_some());
    }
    warnings.extend(findings.warnings);
    let is_error = |severity: DiagnosticSeverity| severity == DiagnosticSeverity::Error;
    let audit = CdcAuditResponse {
        engine: engine.into(),
        duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        clocks: findings.clocks,
        resets: findings.resets,
        matrix: findings.matrix,
        // Modules that are missing may have more of them.
        passed: is_complete && !findings.violations.iter().any(|v| is_error(v.severity)),
        incomplete: !is_complete,
        coverage_note: None,
        violations: findings.violations,
        warnings,
        sources_fingerprint,
    };
    // It is as good if it cannot be kept.
    let _ = save_cdc_audit(workspace.root(), &project.id, inputs, &audit);
    Ok(audit)
}

/// What the registers of a design use as clocks and resets.
pub(crate) struct ClockTree {
    pub(crate) clocks: Vec<String>,
    pub(crate) resets: Vec<String>,
    /// Clocks that registers make from others, with the names of these.
    pub(crate) derived: Vec<(String, String)>,
    /// Modules that the sources use, but do not have. Some of them may need no source.
    pub(crate) missing: BTreeSet<String>,
}

/// Looks for the clocks of a design in sources without comments, which are given by path and text.
/// None if there is no such module.
pub(crate) fn clock_tree(files: &[(&str, &str)], top: &str) -> Option<ClockTree> {
    let design = structural::read(files, top).ok()?;
    let findings = rules::audit(&design.graph);
    Some(ClockTree {
        clocks: findings.clocks,
        resets: findings.resets,
        derived: findings.derived,
        missing: design.missing,
    })
}

/// Those of some modules without a source that a project cannot do without, by the same rules as [`cdc_audit`].
pub(crate) fn needed_modules(
    workspace: &Workspace,
    project: &ProjectManifest,
    missing: &BTreeSet<String>,
) -> Vec<String> {
    let needed = missing.iter();
    let needed: Vec<String> = needed
        .filter(|module| !needs_no_source(project, module))
        .cloned()
        .collect();
    // The flow may know them from its settings. Its netlist can be large, so it is only read for these.
    match needed.is_empty() || netlist_of(workspace, project, &mut vec![]).is_none() {
        true => needed,
        false => vec![],
    }
}

/// Path of a source file in the workspace.
fn source_path(workspace: &Workspace, sources: &[&String], path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    let is_end = |source: &&&String| {
        let before = path.strip_suffix(source.as_str());
        before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    // The longest one, because others may have the same name in another directory.
    let source = sources
        .iter()
        .filter(is_end)
        .max_by_key(|source| source.len());
    source.map(|source| source.to_string()).or_else(|| {
        workspace
            .relative_path(path)
            .ok()
            .filter(|_| !path.starts_with('/'))
    })
}

#[cfg(test)]
mod tests;
