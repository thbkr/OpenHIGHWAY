//! Finds what would make every simulation fail, before any of them is started.

use openhighway_core::{
    DiagnosticSeverity, ExecutionTargetConfig, PreflightIssue, ProjectManifest,
};

use crate::netlist::NO_ANALYSIS;
use crate::post_layout::{Missing, Readable};
use crate::setup::Setup;

/// Commands that simulate something.
const ANALYSES: [&str; 12] = [
    ".op", ".ac", ".dc", ".tran", ".noise", ".tf", ".sens", ".pz", ".disto", ".sp", ".pss",
    ".control",
];

/// Files that the netlists load, and that do not exist.
pub(crate) fn missing_includes(
    project: &ProjectManifest,
    readable: &Readable,
) -> Vec<PreflightIssue> {
    let is_remote = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let issue = |missing: &Missing| {
        let Missing {
            from,
            line,
            file,
            path,
        } = missing;
        let mut sources = project.source_files.iter();
        let advice = if is_remote {
            "It has to exist on the execution target".into()
        } else if let Some(source) = sources.find(|source| name(source) == name(path)) {
            format!("The project has '{source}', so correct the path in the netlist")
        } else {
            "Add the file, or correct its path in the netlist".into()
        };
        PreflightIssue {
            severity: match is_remote {
                true => DiagnosticSeverity::Warning,
                false => DiagnosticSeverity::Error,
            },
            code: "missing_include".into(),
            title: format!("Included file '{file}' is missing"),
            detail: format!(
                "'{from}' loads '{file}' in line {line}, but the workspace has no file '{path}'. {advice}."
            ),
            quick_fix: None,
        }
    };
    readable.missing.iter().map(issue).collect()
}

/// Whether a schematic has an analysis among its texts: `value=".tran 1n 1u"`
fn draws_analysis(schematic: &str) -> bool {
    let words = schematic.split(|c: char| c.is_whitespace() || "\"'{}=".contains(c));
    words
        .map(str::to_ascii_lowercase)
        .any(|word| ANALYSES.contains(&word.as_str()))
}

/// A circuit with everything but an analysis. Nobody can tell if some of the files are not known.
pub(crate) fn missing_analysis(readable: &Readable, setup: &Setup) -> Option<PreflightIssue> {
    if !readable.is_complete {
        return None;
    }
    let contents = readable.contents();
    let mut drawn = readable
        .files
        .iter()
        .filter(|file| file.path.ends_with(".sch"))
        .peekable();
    let severity = if drawn.peek().is_none() {
        contents
            .lacks_analysis(setup)
            .then_some(DiagnosticSeverity::Error)?
    } else {
        // Those with sources are testbenches. Symbols may bring an analysis with them.
        let is_testbench = |text: &str| text.contains("vsource") || text.contains("isource");
        let has_testbench = drawn.clone().any(|file| is_testbench(&file.text));
        let has_analysis = !setup.is_empty()
            || contents.has_control
            || !contents.analyses.is_empty()
            || drawn.any(|file| draws_analysis(&file.text));
        (has_testbench && !has_analysis).then_some(DiagnosticSeverity::Warning)?
    };
    Some(PreflightIssue {
        severity,
        code: "no_analysis".into(),
        title: "No analysis is enabled".into(),
        detail: format!(
            "{NO_ANALYSIS}. The circuit is complete, but neither its netlist nor the setup tells what to simulate."
        ),
        quick_fix: None,
    })
}
