//! The audits of clock domains and constraints, which are a part of the checklist of digital designs. They are advisory
//! pre-checks without any of the signoff tools, but a design that fails them is not ready all the same.

use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, DiagnosticSeverity, ProjectManifest, Result,
    SdcAuditRequest, SdcAuditResponse,
};
use openhighway_reports::sdc_audit;
use openhighway_rtl::{cdc_audit, incomplete_reasons};
use openhighway_workspace::Workspace;

use super::readiness::{Check, Status};

const CROSSINGS: &str = "CDC/RDC Audit";
const CONSTRAINTS: &str = "SDC Audit";

/// Whether a check of the checklist is one of these audits.
pub(crate) fn is_advisory(check: &str) -> bool {
    [CROSSINGS, CONSTRAINTS].contains(&check)
}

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
            Check::optional(CROSSINGS, judge(&self.cdc, judge_crossings)),
            Check::optional(
                CONSTRAINTS,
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

/// What an audit has not seen of the design. None if it has seen everything.
pub(crate) fn gaps(audit: &CdcAuditResponse) -> Option<String> {
    let reasons = match incomplete_reasons(audit) {
        reasons if reasons.is_empty() => "Some of the design was not checked".into(),
        reasons => reasons.join(". "),
    };
    audit.incomplete.then(|| format!("{reasons}."))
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
    // What was not seen may have more errors.
    let gaps = gaps(audit);
    if let Some(gaps) = &gaps {
        detail += &format!(" {gaps}");
    }
    match audit.passed && gaps.is_none() {
        true => (worst(severities), detail),
        false => (Status::Fail, detail),
    }
}
