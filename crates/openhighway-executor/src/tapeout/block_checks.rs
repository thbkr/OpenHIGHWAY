//! Checks that no digital flow does: DRC and LVS of the analog macros, and the mixed-signal co-simulation. The
//! package has their reports if there are any, and a summary, which tells what they are about.

use openhighway_core::MixedSignalCosimResult;
use openhighway_workspace::{cosim_fingerprint, load_cosim_result};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

use super::subject::Subject;
use crate::analog::{Saved, analog_signoff, report_of};

const ANALOG_DIR: &str = "reports/analog";
const COSIM_DIR: &str = "reports/cosim";

/// What goes into the package.
#[derive(Default)]
pub(super) struct BlockChecks {
    /// Files, by their paths in the package, with the paths in the workspace.
    pub(super) files: Vec<(String, String)>,
    /// Texts, by their paths in the package.
    pub(super) texts: Vec<(String, String)>,
}

/// Lists the analog results.
struct Reports<'a> {
    workspace_root: &'a Path,
    checks: BlockChecks,
    summary: Vec<Value>,
    /// Reports that belong to a result that is newer.
    taken: HashSet<String>,
}

impl Reports<'_> {
    /// Where the report about a cell is. None if there is none any more.
    fn find(&mut self, report: &str, cell: &str) -> Option<String> {
        let kept = report_of(report, cell);
        if self.workspace_root.join(&kept).is_file() {
            return Some(kept);
        }
        // Earlier versions have only that of the latest cell.
        self.taken.insert(report.into()).then(|| report.into())
    }

    /// Adds the result of a check, the latest one first.
    fn add<T: Serialize>(
        &mut self,
        check: &str,
        saved: &Saved<T>,
        report: Option<&String>,
        is_outdated: bool,
        warnings: &mut Vec<String>,
    ) {
        let about = &saved.about;
        let cell = &about.cell_name;
        if is_outdated {
            warnings.push(format!(
                "The analog {check} of '{cell}' in the package is outdated, because the layout, its circuits or the PDK have changed since then. Verify the layout again."
            ));
        }
        let name = format!("{ANALOG_DIR}/{cell}_{}.rpt", check.to_ascii_lowercase());
        let source = report.and_then(|report| self.find(report, cell));
        let packed = source.map(|source| {
            self.checks.files.push((name.clone(), source));
            name
        });
        self.summary.push(json!({
            "check": check,
            "cell_name": cell,
            "layout_path": about.layout_path,
            "pdk": about.pdk,
            "started_at": about.started_at,
            "outdated": is_outdated,
            "report": packed,
            "result": saved.result,
        }));
    }
}

impl Subject {
    /// Collects the reports. Results that do not hold any more are told in a warning.
    pub(super) fn block_checks(&self, warnings: &mut Vec<String>) -> BlockChecks {
        let mut reports = Reports {
            workspace_root: &self.workspace_root,
            checks: BlockChecks::default(),
            summary: vec![],
            taken: HashSet::new(),
        };
        let signoff = analog_signoff(&self.workspace_root, &self.project.id);
        for saved in signoff.drc.iter().chain(signoff.earlier_drc.iter().rev()) {
            let is_old = self.is_old(&saved.about, false);
            let report = saved.result.report_path.as_ref();
            reports.add("DRC", saved, report, is_old, warnings);
        }
        for saved in signoff.lvs.iter().chain(signoff.earlier_lvs.iter().rev()) {
            let is_old = self.is_old(&saved.about, true);
            let report = saved.result.report_path.as_ref();
            reports.add("LVS", saved, report, is_old, warnings);
        }
        let Reports {
            mut checks,
            summary,
            ..
        } = reports;
        if !summary.is_empty() {
            let path = format!("{ANALOG_DIR}/analog_verification.json");
            checks.texts.push((path, pretty(&summary)));
        }

        match load_cosim_result(&self.workspace_root, &self.project.id) {
            Ok(Some(result)) => self.add_cosim(&result, &mut checks, warnings),
            Ok(None) => {}
            Err(e) => warnings.push(format!("The co-simulation result cannot be read: {e}")),
        }
        checks
    }

    fn add_cosim(
        &self,
        result: &MixedSignalCosimResult,
        checks: &mut BlockChecks,
        warnings: &mut Vec<String>,
    ) {
        if !result.succeeded {
            let reason = result.error.as_deref().unwrap_or("no reason is known");
            warnings.push(format!("The last co-simulation has failed: {reason}"));
        }
        let now = cosim_fingerprint(&self.workspace_root, &self.project);
        let now = now.ok().flatten();
        if now.is_some()
            && result.sources_fingerprint.is_some()
            && now != result.sources_fingerprint
        {
            warnings.push(
                "The co-simulation result in the package is outdated, because its circuit, the RTL or its settings have changed since then. Run the co-simulation again.".into(),
            );
        }
        let path = format!("{COSIM_DIR}/cosim_result.json");
        checks.texts.push((path, pretty(result)));
        for file in [&result.waveform_path, &result.bridge_spice_path] {
            if let Some(file) = file {
                let name = file.rsplit('/').next().unwrap_or(file);
                checks
                    .files
                    .push((format!("{COSIM_DIR}/{name}"), file.clone()));
            }
        }
    }
}

fn pretty(value: &impl Serialize) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
