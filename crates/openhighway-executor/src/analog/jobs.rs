//! Work on analog layouts that takes a while, of which a project can only have some at a time.

use openhighway_core::{
    AnalogPexRequest, AnalogPexResult, AnalogVerifyRequest, AnalogVerifyResult, CancelLvsResponse,
    CoreError, LogSeverity, PackageAnalogMacroRequest, PackageAnalogMacroResponse, Result,
};
use openhighway_workspace::save_analog_verify;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use super::package::{self, Package};
use super::pex::{self, Extraction};
use super::verify::{self, Verification};
use crate::RunManager;
use crate::live_log::LiveLog;
use crate::manager::{ActiveJobs, JobClaim, cancel_job, lock};
use crate::run::blocking;

/// Active jobs by kind. Several are locked in the order of the fields.
#[derive(Default)]
pub(crate) struct AnalogJobs {
    pub(crate) verifying: ActiveJobs,
    pub(crate) extracting: ActiveJobs,
    pub(crate) packaging: ActiveJobs,
}

const VERIFICATION: &str = "analog verification";
const EXTRACTION: &str = "extraction of parasitics";
const PACKAGING: &str = "packaging of a macro";

impl AnalogJobs {
    /// With what they are called.
    pub(crate) fn all(&self) -> [(&'static str, &ActiveJobs); 3] {
        [
            (VERIFICATION, &self.verifying),
            (EXTRACTION, &self.extracting),
            (PACKAGING, &self.packaging),
        ]
    }
}

/// Shows how a job ended. Whatever happens after it was cancelled is the consequence of that.
async fn end<T>(
    log: &mut LiveLog,
    cancel: &CancellationToken,
    what: &str,
    result: Result<T>,
    summary: impl Fn(&T) -> (LogSeverity, String),
) -> Result<T> {
    let result = match cancel.is_cancelled() {
        true => Err(CoreError::Cancelled),
        false => result,
    };
    let (severity, text) = match &result {
        Ok(result) => summary(result),
        Err(CoreError::Cancelled) => (LogSeverity::Warning, format!("{what} was cancelled")),
        Err(e) => (LogSeverity::Error, e.to_string()),
    };
    log.end(severity, text).await;
    result
}

fn as_warnings(texts: &[String]) -> Vec<(LogSeverity, String)> {
    let texts = texts.iter().cloned();
    texts.map(|text| (LogSeverity::Warning, text)).collect()
}

fn seconds(milliseconds: u64) -> String {
    format!("{:.1} s", milliseconds as f64 / 1e3)
}

impl RunManager {
    /// Verification and extraction use the same tools, so a project can only have one of both.
    fn claim_layout(
        &self,
        jobs: &ActiveJobs,
        project_id: &str,
        cancel: &CancellationToken,
    ) -> Result<JobClaim> {
        let mut verifying = lock(&self.analog.verifying);
        let mut extracting = lock(&self.analog.extracting);
        self.require_not_cleaning(project_id)?;
        for (what, active) in [(VERIFICATION, &verifying), (EXTRACTION, &extracting)] {
            if active.contains_key(project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has an active {what}"
                )));
            }
        }
        let active = match Arc::ptr_eq(jobs, &self.analog.verifying) {
            true => &mut verifying,
            false => &mut extracting,
        };
        Ok(JobClaim::new(jobs, active, project_id, cancel))
    }

    /// Checks the design rules of an analog layout with Magic, and compares it to the schematic with
    /// Netgen. Violations and mismatches are the result. Its progress is published while it runs, as
    /// the log of a run with the id `analog-verify-<project id>`. Fails with `Cancelled` if it is
    /// cancelled. Dropping the future stops it.
    pub async fn run_analog_verify(
        &self,
        request: AnalogVerifyRequest,
    ) -> Result<AnalogVerifyResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let own_root = root.clone();
        let verification = match blocking(move || Verification::new(request, own_root)).await? {
            Ok(verification) => verification,
            Err(unsupported) => return Ok(unsupported),
        };
        let cancel = self.stopping.child_token();
        let _claim = self.claim_layout(&self.analog.verifying, &project_id, &cancel)?;
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create(verify::NODE, hub, &project_id, root.clone()).await;
        let result = verification.run(&cancel, &mut log).await;
        if let Ok(result) = &result
            && !cancel.is_cancelled()
        {
            log.keep(&root, &project_id, result, save_analog_verify)
                .await;
        }
        let summary = |result: &AnalogVerifyResult| {
            let (severity, outcome) = match result.passed {
                true => (LogSeverity::Info, "passed"),
                false => (LogSeverity::Error, "failed"),
            };
            let time = seconds(result.duration_ms);
            let text = format!("Verification {outcome} after {time}. {}", result.detail);
            (severity, text)
        };
        end(&mut log, &cancel, "Verification", result, summary).await
    }

    /// Stops the verification of a project, and waits until the next one can be started. Tells
    /// whether there was one. The pending [`Self::run_analog_verify`] fails with `Cancelled`.
    pub async fn cancel_analog_verify(&self, project_id: &str) -> CancelLvsResponse {
        CancelLvsResponse {
            cancelled: cancel_job(&self.analog.verifying, project_id).await,
        }
    }

    /// Extracts a netlist with parasitics from an analog layout with Magic. Its ports get the order of
    /// those of the schematic, so that it can take its place. Its progress is published while it runs,
    /// as the log of a run with the id `analog-pex-<project id>`. Fails with `Cancelled` if it is
    /// cancelled. Dropping the future stops it.
    pub async fn extract_analog_pex(&self, request: AnalogPexRequest) -> Result<AnalogPexResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let own_root = root.clone();
        let extraction = match blocking(move || Extraction::new(request, own_root)).await? {
            Ok(extraction) => extraction,
            Err(unsupported) => return Ok(unsupported),
        };
        let cancel = self.stopping.child_token();
        let _claim = self.claim_layout(&self.analog.extracting, &project_id, &cancel)?;
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create(pex::NODE, hub, &project_id, root).await;
        let result = extraction.run(&cancel, &mut log).await;
        if let Ok(result) = &result {
            log.add(as_warnings(&result.warnings)).await;
        }
        let summary = |result: &AnalogPexResult| {
            let text = format!(
                "Extracted {} capacitors and {} resistors after {} to {}",
                result.parasitic_caps,
                result.parasitic_resistors,
                seconds(result.duration_ms),
                result.pex_netlist_path
            );
            (LogSeverity::Info, text)
        };
        end(&mut log, &cancel, "Extraction", result, summary).await
    }

    /// Stops the extraction of a project, and waits until the next one can be started. Tells whether
    /// there was one. The pending [`Self::extract_analog_pex`] fails with `Cancelled`.
    pub async fn cancel_analog_pex(&self, project_id: &str) -> CancelLvsResponse {
        CancelLvsResponse {
            cancelled: cancel_job(&self.analog.extracting, project_id).await,
        }
    }

    /// Makes a hard macro of an analog layout for digital flows: LEF, GDSII, a Verilog stub and a
    /// Liberty file. Its progress is published while it runs, as the log of a run with the id
    /// `analog-package-<project id>`. Dropping the future stops it.
    pub async fn package_analog_macro(
        &self,
        request: PackageAnalogMacroRequest,
    ) -> Result<PackageAnalogMacroResponse> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let own_root = root.clone();
        let package = blocking(move || Package::new(request, own_root)).await?;
        let cancel = self.stopping.child_token();
        let _claim = {
            let mut packaging = lock(&self.analog.packaging);
            self.require_not_cleaning(&project_id)?;
            if packaging.contains_key(&project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has an active {PACKAGING}"
                )));
            }
            JobClaim::new(&self.analog.packaging, &mut packaging, &project_id, &cancel)
        };
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create(package::NODE, hub, &project_id, root).await;
        let result = package.run(&cancel, &mut log).await;
        if let Ok(result) = &result {
            log.add(as_warnings(&result.warnings)).await;
        }
        let summary = |result: &PackageAnalogMacroResponse| {
            let text = format!(
                "Packaged '{}' ({} x {} um, {} pins) after {}",
                result.macro_name,
                result.width_um,
                result.height_um,
                result.pins.len(),
                seconds(result.duration_ms)
            );
            (LogSeverity::Info, text)
        };
        end(&mut log, &cancel, "Packaging", result, summary).await
    }
}
