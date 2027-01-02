//! Finds signals that go from one clock or reset to another without a synchronizer.
//!
//! The design is read from the netlist of the last synthesis if there is one, and otherwise from its
//! sources. The rules are the same for both.

mod graph;
mod gray;
mod latest_netlist;
mod macros;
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
/// The same for macros, and for everything else that keeps an audit from seeing the whole design.
const UNEXPANDED_MACROS: &str = "These macros are not expanded";
const TOO_LARGE: &str = "The design is too large for this check";
const TOO_MANY_RESETS: &str = "There are too many combinations of clocks and resets";

const ABOUT_SOURCES: &str = "Advisory pre-check of the RTL structure, without a synthesized netlist. Latches, macros that are not expanded, and clock or reset gating that synthesis adds need a synthesized Yosys netlist or a dedicated formal CDC signoff tool.";
const ABOUT_NETLISTS: &str = "Advisory structural CDC/RDC check of the synthesized Yosys netlist. It does not look into black boxes, and it does not replace dedicated formal CDC signoff.";

/// The warnings of an audit that tell why it has not seen the whole design.
pub fn incomplete_reasons(audit: &CdcAuditResponse) -> Vec<&str> {
    let reasons = [
        MISSING_MODULES,
        UNEXPANDED_MACROS,
        TOO_LARGE,
        TOO_MANY_RESETS,
    ];
    let warnings = audit.warnings.iter().filter(|_| audit.incomplete);
    let is_reason = |warning: &&String| reasons.iter().any(|reason| warning.starts_with(reason));
    warnings.filter(is_reason).map(String::as_str).collect()
}

/// Checks all clock and reset domain crossings of a project. `load_cdc_audit` finds the result again. A design that
/// cannot be seen as a whole never passes. Modules without a source are only fine if they are hard macros of the
/// project or cells of the PDK. Blocking.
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
    let netlist = netlist_of(workspace, project, &mut warnings);
    let (engine, about, graph): (&str, &str, Graph) = match netlist {
        Some(graph) => ("yosys_netlist", ABOUT_NETLISTS, graph),
        None => {
            let texts = paths.iter().map(|path| read(workspace, path));
            let texts = texts.collect::<Result<Vec<String>>>()?;
            let files = paths.iter().zip(&texts);
            let files: Vec<(&str, &str)> = files.map(|(p, t)| (p.as_str(), t.as_str())).collect();
            let design =
                structural::read(&files, &project.top_module).map_err(CoreError::Config)?;
            let mut needed = design.needed.iter();
            is_complete = needed.all(|module| needs_no_source(project, module))
                && design.unexpanded.is_empty()
                && !design.is_too_large;
            if !design.missing.is_empty() {
                let names = listed(&design.missing);
                warnings.push(format!(
                    "{MISSING_MODULES}, so crossings in them are not found: {names}"
                ));
            }
            if !design.unexpanded.is_empty() {
                let names = listed(&design.unexpanded);
                warnings.push(format!(
                    "{UNEXPANDED_MACROS}, so registers and crossings in them are not found: {names}"
                ));
            }
            if design.is_too_large {
                warnings.push(format!("{TOO_LARGE}. Only a part of it was read"));
            }
            ("rust_structural", ABOUT_SOURCES, design.graph)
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
    if graph.is_cut() {
        is_complete = false;
        warnings.push(format!(
            "{TOO_LARGE}. Some of its logic was not followed to the end"
        ));
    }
    if let Some(count) = findings.reset_domains_left_out {
        is_complete = false;
        warnings.push(format!(
            "{TOO_MANY_RESETS}: {count}. Crossings between resets were not checked"
        ));
    }
    let is_error = |severity: DiagnosticSeverity| severity == DiagnosticSeverity::Error;
    let audit = CdcAuditResponse {
        engine: engine.into(),
        duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        clocks: findings.clocks,
        resets: findings.resets,
        matrix: findings.matrix,
        // What was not seen may have more of them.
        passed: is_complete && !findings.violations.iter().any(|v| is_error(v.severity)),
        incomplete: !is_complete,
        coverage_note: Some(about.into()),
        violations: findings.violations,
        warnings,
        sources_fingerprint,
    };
    // It is as good if it cannot be kept.
    let _ = save_cdc_audit(workspace.root(), &project.id, inputs, &audit);
    Ok(audit)
}

fn listed(names: &BTreeSet<String>) -> String {
    const SHOWN: usize = 8;
    let shown: Vec<&str> = names.iter().map(String::as_str).take(SHOWN).collect();
    let shown = shown.join(", ");
    match names.len().saturating_sub(SHOWN) {
        0 => shown,
        others => format!("{shown} and {others} more"),
    }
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
        missing: design.needed,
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
