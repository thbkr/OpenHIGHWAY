//! The report for the review before a tapeout: one HTML file with everything that is known about a
//! design, which any browser can show and print without a network.

use chrono::Local;
use openhighway_core::{
    CdcAuditRequest, CdcAuditResponse, CoreError, DesignDomain, DesignReport, DiagnosticSeverity,
    LayoutSignoffOverlays, MonteCarloRecord, RegressionRecord, Result, RunRecord, SdcAuditRequest,
    SdcAuditResponse, TapeoutChecklistItem, TrrReportRequest, TrrReportResponse,
};
use openhighway_reports::{design_report, layout_overlays, sdc_audit};
use openhighway_rtl::cdc_audit;
use openhighway_rtl::lexer::is_identifier;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{
    OUTPUTS_DIR, Workspace, load_monte_carlo, load_regressions, load_runs, stage_checkpoints,
};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::RtlOptions;
use crate::results::matches;
use crate::tapeout::{Evidence, Layout, Status, Subject, is_ready, modified, name_of};
use page::{Head, Page};
use snapshot::Snapshot;

mod page;
mod sections;
mod snapshot;

const EXTENSION: &str = ".html";
/// Name of the element that tells which design a report is about.
const MARKER: &str = "openhighway-trr";
/// The marker is in front of the styles.
const MARKER_BYTES: u64 = 2048;

/// A checked request.
pub(crate) struct Trr {
    request: TrrReportRequest,
    subject: Subject,
    layouts: Arc<LayoutStore>,
    /// Relative to the workspace.
    output: String,
}

/// Everything that the report tells.
struct Review<'a> {
    subject: &'a Subject,
    layout: Option<&'a Layout>,
    evidence: &'a Evidence,
    /// Of the last stage that has run, which may not be the final one.
    report: DesignReport,
    /// The run that made the layout, or else the last one.
    run: Option<RunRecord>,
    checklist: &'a [TapeoutChecklistItem],
    overlays: Option<LayoutSignoffOverlays>,
    snapshot: Option<Snapshot>,
    cdc: Option<CdcAuditResponse>,
    sdc: Option<SdcAuditResponse>,
    regression: Option<RegressionRecord>,
    monte_carlo: Option<MonteCarloRecord>,
}

impl Trr {
    pub(crate) fn new(
        request: TrrReportRequest,
        rtl: Option<RtlOptions>,
        config: BTreeMap<String, String>,
        workspace_root: PathBuf,
        layouts: Arc<LayoutStore>,
    ) -> Result<Self> {
        let top = request.project.top_module.trim();
        if !is_identifier(top) {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        let given = request.output_path.as_deref().map(str::trim);
        let output = match given.filter(|path| !path.is_empty()) {
            Some(path) => {
                let path = Workspace::open(&workspace_root)?.relative_path(path)?;
                let name = path.rsplit('/').next().unwrap_or_default();
                let is_page = name.to_ascii_lowercase().ends_with(EXTENSION);
                if !is_page || name.len() == EXTENSION.len() {
                    return Err(CoreError::Config(format!(
                        "'{path}' cannot be the report: its name must end with {EXTENSION}"
                    )));
                }
                path
            }
            None => {
                let time = Local::now().format("%Y%m%d_%H%M%S");
                format!("{OUTPUTS_DIR}/{top}_trr_{time}{EXTENSION}")
            }
        };
        let project = request.project.clone();
        Ok(Self {
            subject: Subject::new(project, rtl, config, workspace_root),
            request,
            layouts,
            output,
        })
    }

    /// Looks at all results, and writes the report. Blocking.
    pub(crate) fn write(&self) -> Result<TrrReportResponse> {
        let (root, project) = (&self.subject.workspace_root, &self.request.project);
        let workspace = Workspace::open(root)?;
        let mut warnings = vec![];
        let layout = self.subject.find();
        let evidence = self.subject.evidence(layout.as_ref(), &mut warnings);
        let mut checklist = evidence.checklist();

        // Circuits have neither clock domains nor timing constraints.
        let is_analog = project.domain == DesignDomain::Analog;
        if is_analog && (self.request.include_cdc_audit || self.request.include_sdc_audit) {
            let note = "The audits of clock domains and constraints are for digital designs only.";
            warnings.push(note.into());
        }
        let cdc = (self.request.include_cdc_audit && !is_analog).then(|| {
            let project = project.clone();
            cdc_audit(&workspace, &CdcAuditRequest { project })
        });
        let cdc = cdc.and_then(|audit| {
            add_row(&mut checklist, "CDC/RDC Audit", audit, |audit| {
                judge_crossings(audit)
            })
        });
        let sdc = (self.request.include_sdc_audit && !is_analog).then(|| {
            let project = project.clone();
            sdc_audit(&workspace, &SdcAuditRequest { project })
        });
        let sdc = sdc.and_then(|audit| {
            add_row(&mut checklist, "SDC Audit", audit, |audit| {
                (
                    judge(audit.issues.iter().map(|i| i.severity)),
                    audit.summary.clone(),
                )
            })
        });
        let ready_for_tapeout = is_ready(&checklist);
        self.subject.warn(&evidence, &checklist, &mut warnings);

        let snapshot = match self.request.include_layout_snapshot {
            true => self.snapshot(layout.as_ref(), &mut warnings),
            false => None,
        };
        let mut unreadable = |what: &str, e: CoreError| {
            warnings.push(format!("{what} cannot be read: {e}"));
        };
        let overlays = layout_overlays(root, &project.id, &self.layouts)
            .map_err(|e| unreadable("The violations in the layout", e));
        // Unreadable reports and runs are already among the warnings.
        let runs = load_runs(root, &project.id).unwrap_or_default();
        let regressions = load_regressions(root, &project.id).unwrap_or_else(|e| {
            unreadable("The regressions", e);
            vec![]
        });
        let monte_carlo = load_monte_carlo(root, &project.id).unwrap_or_else(|e| {
            unreadable("The Monte Carlo analyses", e);
            vec![]
        });
        let review = Review {
            subject: &self.subject,
            layout: layout.as_ref(),
            evidence: &evidence,
            report: design_report(root, &project.id).unwrap_or_default(),
            run: evidence.run.clone().or_else(|| runs.last().cloned()),
            checklist: &checklist,
            overlays: overlays.ok(),
            snapshot,
            cdc,
            sdc,
            regression: regressions
                .into_iter()
                .rfind(|r| r.completed && !r.cancelled),
            monte_carlo: monte_carlo
                .into_iter()
                .rfind(|r| r.completed && !r.cancelled),
        };
        let mut page = Page::default();
        review.write(&mut page, &warnings);
        let html = page.finish(&Head {
            top: self.subject.top(),
            is_ready: ready_for_tapeout,
            verdict: verdict(&checklist),
            footer: format!(
                "Generated by OpenHIGHWAY {} on {}.",
                env!("CARGO_PKG_VERSION"),
                Local::now().format("%Y-%m-%d %H:%M (UTC%:z)")
            ),
        });
        let written = workspace.write(&self.output, &html, true)?;
        Ok(TrrReportResponse {
            html_path: written.path,
            size_bytes: html.len() as u64,
            ready_for_tapeout,
            checklist,
            sections_included: page.sections,
            warnings,
        })
    }

    /// A picture of the final layout, or else of the last stage that has one.
    fn snapshot(&self, layout: Option<&Layout>, warnings: &mut Vec<String>) -> Option<Snapshot> {
        let root = &self.subject.workspace_root;
        let stages = stage_checkpoints(root, &self.request.project.id).unwrap_or_default();
        let stages = stages.into_iter().rev();
        let others = stages.flat_map(|stage| [stage.gds_path, stage.def_path]);
        let candidates = layout.map(|layout| layout.path.clone()).into_iter();
        for candidate in candidates.chain(others.flatten()) {
            match snapshot::draw(&self.layouts, &candidate) {
                Ok(snapshot) => return Some(snapshot),
                Err(e) => warnings.push(format!("'{candidate}' cannot be drawn: {e}")),
            }
        }
        None
    }
}

/// Adds the result of an audit to the checklist. An audit that is not possible is a missing check.
fn add_row<T>(
    checklist: &mut Vec<TapeoutChecklistItem>,
    name: &str,
    audit: Result<T>,
    judge: impl Fn(&T) -> (Status, String),
) -> Option<T> {
    let (status, detail) = match &audit {
        Ok(audit) => judge(audit),
        Err(e) => (Status::Missing, format!("The audit was not possible: {e}")),
    };
    checklist.push(TapeoutChecklistItem {
        name: name.into(),
        status: name_of(status).into(),
        detail,
    });
    audit.ok()
}

fn judge(severities: impl Iterator<Item = DiagnosticSeverity>) -> Status {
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
    let status = judge(audit.violations.iter().map(|v| v.severity));
    let is_error = |severity| severity == DiagnosticSeverity::Error;
    let errors = audit
        .violations
        .iter()
        .filter(|v| is_error(v.severity))
        .count();
    let crossings: u64 = audit
        .matrix
        .iter()
        .map(|c| u64::from(c.crossing_count))
        .sum();
    let detail = format!(
        "Clocks: {}. Signals between them: {crossings}. Errors: {errors}. Warnings: {}.",
        audit.clocks.len(),
        audit.violations.len() - errors
    );
    (status, detail)
}

/// What the checklist comes to, in one sentence.
fn verdict(checklist: &[TapeoutChecklistItem]) -> String {
    let with = |status: Status| {
        let items = checklist
            .iter()
            .filter(|item| item.status == name_of(status));
        items.map(|item| item.name.as_str()).collect::<Vec<_>>()
    };
    let (failed, missing) = (with(Status::Fail), with(Status::Missing));
    match (&failed[..], &missing[..]) {
        ([], []) => "Ready for tapeout: every check has passed or has only warnings.".into(),
        ([], _) if !is_ready(checklist) => {
            "Not ready for tapeout: there is no final layout.".into()
        }
        ([], missing) => format!(
            "Ready for tapeout as far as it was checked. Not checked: {}.",
            missing.join(", ")
        ),
        (failed, _) => format!("Not ready for tapeout. Failed: {}.", failed.join(", ")),
    }
}

/// The latest report about a design in the outputs of a workspace.
pub(crate) fn latest_report(root: &Path, top: &str) -> Option<String> {
    let files = matches(root, &format!("{OUTPUTS_DIR}/*{EXTENSION}"));
    let files = files.into_iter().filter(|file| {
        let name = file.rsplit('/').next().unwrap_or_default();
        is_default_name(name, top) || is_about(&root.join(file), top)
    });
    let files = files.filter_map(|file| Some((modified(&root.join(&file))?, file)));
    Some(files.max()?.1)
}

/// `<top>_trr_20261224_183000.html`
fn is_default_name(name: &str, top: &str) -> bool {
    let time = name
        .strip_prefix(top)
        .and_then(|name| name.strip_prefix("_trr_"));
    let time = time.and_then(|name| name.strip_suffix(EXTENSION));
    time.and_then(|time| time.split_once('_'))
        .is_some_and(|(day, time)| {
            let is_number = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
            (day.len(), time.len()) == (8, 6) && is_number(day) && is_number(time)
        })
}

/// Whether a page is a report about a design, whatever its name.
fn is_about(path: &Path, top: &str) -> bool {
    let mut start = Vec::new();
    let file = std::fs::File::open(path);
    let read = file.and_then(|file| file.take(MARKER_BYTES).read_to_end(&mut start));
    let marker = format!("<meta name=\"{MARKER}\" content=\"{}\">", page::escape(top));
    read.is_ok() && String::from_utf8_lossy(&start).contains(&marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_known_by_their_name() {
        assert!(is_default_name("top_trr_20261224_183000.html", "top"));
        for other in [
            "top_trr_20261224_1830.html",
            "top_trr_x_trr_20261224_183000.html",
            "top_2_trr_20261224_183000.html",
            "top_trr_20261224_183000.zip",
        ] {
            assert!(!is_default_name(other, "top"), "{other}");
        }
    }

    #[test]
    fn the_verdict_names_what_is_open() {
        let list = |statuses: [&str; 3]| -> Vec<TapeoutChecklistItem> {
            let names = ["Final GDSII", "DRC Clean", "LVS Clean"];
            let items = names.iter().zip(statuses);
            let items = items.map(|(name, status)| TapeoutChecklistItem {
                name: name.to_string(),
                status: status.into(),
                detail: String::new(),
            });
            items.collect()
        };
        let clean = verdict(&list(["pass", "warn", "pass"]));
        assert!(clean.starts_with("Ready for tapeout: "));
        let partly = verdict(&list(["pass", "missing", "pass"]));
        assert!(partly.ends_with("Not checked: DRC Clean."));
        let failed = verdict(&list(["pass", "fail", "missing"]));
        assert_eq!(failed, "Not ready for tapeout. Failed: DRC Clean.");
        let early = verdict(&list(["missing"; 3]));
        assert_eq!(early, "Not ready for tapeout: there is no final layout.");
    }
}
