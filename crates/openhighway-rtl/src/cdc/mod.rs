//! Finds signals that go from one clock or reset to another without a synchronizer.
//!
//! The design is read from the netlist of the last synthesis if there is one, and otherwise from its
//! sources. The rules are the same for both.

mod code;
mod graph;
mod netlist;
mod rules;
mod shape;
mod structural;

use openhighway_core::{CdcAuditRequest, CdcAuditResponse, CoreError, DiagnosticSeverity, Result};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, work_dir};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::changes::changed_since;
use crate::scan::read;
use graph::Graph;

/// Netlist of the design before it is mapped to cells, which our ORFS backend writes next to the
/// results of the synthesis.
pub const ORFS_RTL_NETLIST: &str = "1_openhighway_rtl.json";

/// Larger netlists would need more memory than the machine may have.
const MAX_NETLIST_BYTES: u64 = 512 << 20;

/// Checks all clock and reset domain crossings of a project. Blocking.
pub fn cdc_audit(workspace: &Workspace, request: &CdcAuditRequest) -> Result<CdcAuditResponse> {
    let start = Instant::now();
    let project = &request.project;
    let is_source = |path: &&String| is_verilog(path) || is_verilog_header(path);
    let paths: Vec<&String> = project.source_files.iter().filter(is_source).collect();
    if paths.is_empty() {
        return Err(CoreError::Config(
            "the project has no Verilog sources to check".into(),
        ));
    }

    let mut warnings = Vec::new();
    let sources = &project.source_files;
    let from_netlist =
        netlist_of(workspace, &project.id, sources, &mut warnings).and_then(|path| {
            let text = std::fs::read_to_string(&path).ok();
            let graph = text.and_then(|text| netlist::read(&text, project.top_module.trim()));
            if graph.is_none() {
                warnings.push(
                "The netlist of the last synthesis cannot be used. The sources were checked instead"
                    .into(),
            );
            }
            graph
        });
    let (engine, graph): (&str, Graph) = match from_netlist {
        Some(graph) => ("yosys_netlist", graph),
        None => {
            let texts = paths.iter().map(|path| read(workspace, path));
            let texts = texts.collect::<Result<Vec<String>>>()?;
            let files = paths.iter().zip(&texts);
            let files: Vec<(&str, &str)> = files.map(|(p, t)| (p.as_str(), t.as_str())).collect();
            let (graph, notes) =
                structural::read(&files, &project.top_module).map_err(CoreError::Config)?;
            warnings.extend(notes);
            ("rust_structural", graph)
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
    Ok(CdcAuditResponse {
        engine: engine.into(),
        duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        clocks: findings.clocks,
        resets: findings.resets,
        matrix: findings.matrix,
        passed: !findings.violations.iter().any(|v| is_error(v.severity)),
        violations: findings.violations,
        warnings,
    })
}

/// What the registers of a design use as clocks and resets.
pub(crate) struct ClockTree {
    pub(crate) clocks: Vec<String>,
    pub(crate) resets: Vec<String>,
    /// Clocks that registers make from others, with the names of these.
    pub(crate) derived: Vec<(String, String)>,
}

/// Looks for the clocks of a design in sources without comments, which are given by path and text.
/// None if there is no such module.
pub(crate) fn clock_tree(files: &[(&str, &str)], top: &str) -> Option<ClockTree> {
    let (graph, _) = structural::read(files, top).ok()?;
    let findings = rules::audit(&graph);
    Some(ClockTree {
        clocks: findings.clocks,
        resets: findings.resets,
        derived: findings.derived,
    })
}

/// The latest netlist of a project that is not older than its sources.
fn netlist_of(
    workspace: &Workspace,
    project_id: &str,
    sources: &[String],
    warnings: &mut Vec<String>,
) -> Option<PathBuf> {
    let Ok(work) = workspace.locate(&work_dir(project_id)) else {
        return None;
    };
    let mut candidates = Vec::new();
    // `results/<platform>/<design>/<variant>`
    for platform in entries(&work.join("results")) {
        for design in entries(&platform) {
            for variant in entries(&design) {
                candidates.push(variant.join(ORFS_RTL_NETLIST));
            }
        }
    }
    let run = work.join("runs/openhighway");
    let steps = entries(&run).into_iter();
    for step in steps.filter(|step| name(step).contains("yosys-jsonheader")) {
        let files = entries(&step).into_iter();
        candidates.extend(files.filter(|file| name(file).ends_with(".h.json")));
    }
    // Written by the user.
    let own = entries(&work).into_iter();
    candidates.extend(own.filter(|file| name(file).ends_with(".yosys.json")));

    let candidates = candidates.into_iter().filter_map(|path| {
        let details = path.metadata().ok()?;
        let is_usable = details.is_file() && (1..=MAX_NETLIST_BYTES).contains(&details.len());
        Some((details.modified().ok()?, path)).filter(|_| is_usable)
    });
    let (time, path) = candidates.max()?;
    if let Some(source) = changed_since(workspace, sources, time) {
        warnings.push(format!(
            "{source} has changed since the last synthesis, so the sources were checked instead of the netlist"
        ));
        return None;
    }
    Some(path)
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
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
