//! The audits of clock domains and constraints, which are a part of the checklist of digital designs.

use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, DiagnosticSeverity, ProjectManifest, Result,
    SdcAuditRequest, SdcAuditResponse,
};
use openhighway_reports::sdc_audit;
use openhighway_rtl::{MISSING_MODULES, cdc_audit};
use openhighway_workspace::Workspace;

use super::readiness::{Check, Status};

pub(crate) struct Audits {
    pub(crate) cdc: Result<CdcAuditResponse>,
    pub(crate) sdc: Result<SdcAuditResponse>,
}

impl Audits {
    pub(crate) fn run(workspace: &Workspace, project: &ProjectManifest) -> Self {
        let (cdc, sdc) = (project.clone(), project.clone());
        Self {
            cdc: cdc_audit(workspace, &CdcAuditRequest { project: cdc }),
            sdc: sdc_audit(workspace, &SdcAuditRequest { project: sdc }),
        }
    }

    /// An audit that is not possible is a missing check.
    pub(crate) fn checks(&self) -> [Check; 2] {
        [
            Check::optional("CDC/RDC Audit", judge(&self.cdc, judge_crossings)),
            Check::optional(
                "SDC Audit",
                judge(&self.sdc, |audit| {
                    let severities = audit.issues.iter().map(|issue| issue.severity);
                    (worst(severities), audit.summary.clone())
                }),
            ),
        ]
    }
}

fn judge<T>(audit: &Result<T>, judge: impl Fn(&T) -> (Status, String)) -> (Status, String) {
    match audit {
        Ok(audit) => judge(audit),
        Err(e) => (Status::Missing, format!("The audit was not possible: {e}")),
    }
}

fn worst(severities: impl Iterator<Item = DiagnosticSeverity>) -> Status {
    let severities: Vec<DiagnosticSeverity> = severities.collect();
    if severities.contains(&DiagnosticSeverity::Error) {
        Status::Fail
    } else if severities.contains(&DiagnosticSeverity::Warning) {
        Status::Warn
    } else {
        Status::Pass
    }
}

fn judge_crossings(audit: &CdcAuditResponse) -> (Status, String) {
    let severities = audit.violations.iter().map(|v| v.severity);
    let is_error = |severity: &DiagnosticSeverity| *severity == DiagnosticSeverity::Error;
    let errors = severities.clone().filter(is_error).count();
    let crossings = audit.matrix.iter().map(|c| u64::from(c.crossing_count));
    let mut detail = format!(
        "Clocks: {}. Signals between them: {}. Errors: {errors}. Warnings: {}.",
        audit.clocks.len(),
        crossings.sum::<u64>(),
        audit.violations.len() - errors
    );
    if audit.passed {
        return (worst(severities), detail);
    }
    // The errors are not all if a part of the design is missing.
    let mut warnings = audit.warnings.iter();
    if let Some(missing) = warnings.find(|warning| warning.starts_with(MISSING_MODULES)) {
        detail += &format!(" {missing}.");
    }
    (Status::Fail, detail)
}
