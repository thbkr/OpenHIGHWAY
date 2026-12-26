//! Explains why a flow failed or missed its goals, and offers fixes that the UI can apply.
//!
//! [`analyze`] only looks at what it is given: log lines, metrics and project settings. The same
//! input always gives the same answer, in a few milliseconds.

use openhighway_core::{AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse, FlowDiagnostic};
use openhighway_workspace::Workspace;

mod devices;
mod fixes;
mod macros;
mod rules;
mod scan;
mod spice;
mod ssh;
mod warnings;

pub use devices::{distance, is_pdk_file};
pub use fixes::rename_spec;
pub use ssh::{SshProblem, explain_ssh};

/// Diagnostics in the order in which they should be solved: problems of the environment first,
/// then those of the sources, then those of the layout.
pub fn analyze(request: &AnalyzeDiagnosticsRequest) -> AnalyzeDiagnosticsResponse {
    analyze_with(request, &|_| None)
}

/// Like [`analyze`], but also looks into the sources of the project if the log names a module and not
/// its file.
pub fn analyze_in(
    workspace: Option<&Workspace>,
    request: &AnalyzeDiagnosticsRequest,
) -> AnalyzeDiagnosticsResponse {
    analyze_with(request, &|path| workspace?.read_lossy(path).ok())
}

fn analyze_with(
    request: &AnalyzeDiagnosticsRequest,
    read: &dyn Fn(&str) -> Option<String>,
) -> AnalyzeDiagnosticsResponse {
    let found = scan::scan(&request.logs);
    let context = rules::Context {
        request,
        found,
        read,
    };
    let mut diagnostics: Vec<FlowDiagnostic> = [
        rules::connection,
        rules::environment,
        rules::rtl,
        spice::includes,
        spice::netlists,
        spice::simulations,
        spice::specifications,
        macros::instances,
        macros::placement,
        macros::power_grid,
        macros::repair,
        macros::streamout,
        rules::congestion,
        rules::unconstrained,
        rules::setup,
        rules::drc,
        warnings::summary,
    ]
    .iter()
    .flat_map(|rule| rule(&context))
    .collect();
    for (i, diagnostic) in diagnostics.iter_mut().enumerate() {
        diagnostic.id = format!("{}-{}", diagnostic.rule_id, i + 1);
    }
    AnalyzeDiagnosticsResponse { diagnostics }
}

#[cfg(test)]
mod tests;
