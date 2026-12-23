//! Explains why a flow failed or missed its goals, and offers fixes that the UI can apply.
//!
//! [`analyze`] only looks at what it is given: log lines, metrics and project settings. The same
//! input always gives the same answer, in a few milliseconds.

use openhighway_core::{AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse, FlowDiagnostic};

mod fixes;
mod rules;
mod scan;

/// Diagnostics in the order in which they should be solved: problems of the environment first,
/// then those of the sources, then those of the layout.
pub fn analyze(request: &AnalyzeDiagnosticsRequest) -> AnalyzeDiagnosticsResponse {
    let found = scan::scan(&request.logs);
    let context = rules::Context { request, found };
    let mut diagnostics: Vec<FlowDiagnostic> = [
        rules::environment,
        rules::rtl,
        rules::spice,
        rules::congestion,
        rules::setup,
        rules::drc,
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
