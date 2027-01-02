//! The report for the review before a tapeout: one HTML file with everything that is known about a
//! design, which any browser can show and print without a network.

use chrono::Local;
use openhighway_core::{
    CdcAuditResponse, CoreError, DesignReport, LayoutSignoffOverlays, MonteCarloRecord,
    ProjectManifest, RegressionRecord, Result, RunRecord, SdcAuditResponse, TapeoutChecklistItem,
    TrrReportRequest, TrrReportResponse,
};
use openhighway_reports::{design_report, layout_overlays};
use openhighway_rtl::lexer::is_identifier;
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{
    OUTPUTS_DIR, Workspace, load_monte_carlo, load_regressions, load_runs, matching_files,
    project_slug, stage_checkpoints,
};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::RtlOptions;
use crate::tapeout::{AnalogEvidence, Checklist, Evidence, Layout, Subject, modified};
pub(crate) use basis::{Basis, inputs_fingerprint};
use page::{Head, Page, escape};
use power::Power;
use snapshot::Snapshot;

mod basis;
mod page;
mod power;
mod sections;
mod snapshot;

const EXTENSION: &str = ".html";
/// Name of the element that tells which project a report is about.
const MARKER: &str = "openhighway-trr";
/// The marker and the [`Basis`] are in front of the styles.
const MARKER_BYTES: u64 = 16 * 1024;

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
    /// None for digital designs.
    analog: Option<&'a AnalogEvidence>,
    /// Of the last stage that has run, which may not be the final one.
    report: DesignReport,
    /// The run that made the layout, or else the last one.
    run: Option<RunRecord>,
    checklist: &'a [TapeoutChecklistItem],
    overlays: Option<LayoutSignoffOverlays>,
    snapshot: Option<Snapshot>,
    /// None for circuits, and if nobody has analyzed it.
    power: Option<Power>,
    cdc: Option<CdcAuditResponse>,
    sdc: Option<SdcAuditResponse>,
    regression: Option<RegressionRecord>,
    monte_carlo: Option<MonteCarloRecord>,
}

/// What there is to say about a design, digital or analog.
struct Judged {
    checklist: Checklist,
    evidence: Evidence,
    analog: Option<AnalogEvidence>,
    /// None if they are not to be shown, or were not possible.
    cdc: Option<CdcAuditResponse>,
    sdc: Option<SdcAuditResponse>,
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
                let project = project_slug(&request.project.id);
                format!("{OUTPUTS_DIR}/{project}/{top}_trr_{time}{EXTENSION}")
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
        let inputs = inputs_fingerprint(root, project)?;
        let layout = self.subject.find();
        let judged = match self.subject.is_analog() {
            true => self.judge_analog(&mut warnings),
            false => self.judge_digital(&workspace, layout.as_ref(), &mut warnings),
        };
        let checklist = judged.checklist.items();
        let ready_for_tapeout = judged.checklist.is_ready();
        let (evidence, analog) = (&judged.evidence, judged.analog.as_ref());

        let analog_layout = analog.and_then(AnalogEvidence::layout);
        let final_layout = match (&layout, analog_layout) {
            (Some(layout), _) => Some(&layout.path),
            (None, checked) => checked.map(|checked| &checked.layout_path),
        };
        let snapshot = match self.request.include_layout_snapshot {
            true => self.snapshot(final_layout, &mut warnings),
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
        let power = match analog {
            Some(_) => None,
            None => Power::load(root, project).unwrap_or_else(|e| {
                unreadable("The dynamic power", e);
                None
            }),
        };
        let judged_run = analog.map_or(&evidence.run, |analog| &analog.run);
        let review = Review {
            subject: &self.subject,
            layout: layout.as_ref(),
            evidence,
            analog,
            report: design_report(root, &project.id).unwrap_or_default(),
            run: judged_run.clone().or_else(|| runs.last().cloned()),
            checklist: &checklist,
            overlays: overlays.ok(),
            snapshot,
            power,
            cdc: judged.cdc,
            sdc: judged.sdc,
            regression: regressions
                .into_iter()
                .rfind(|r| r.completed && !r.cancelled),
            monte_carlo: match analog {
                Some(analog) => analog.monte_carlo.clone(),
                None => monte_carlo
                    .into_iter()
                    .rfind(|r| r.completed && !r.cancelled),
            },
        };
        let mut page = Page::default();
        review.write(&mut page, &warnings);
        let html = page.finish(&Head {
            top: self.subject.top(),
            markers: [
                marker(project),
                Basis::new(inputs, &judged.checklist).element(),
            ],
            is_ready: ready_for_tapeout,
            verdict: judged.checklist.verdict(),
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

    fn judge_digital(
        &self,
        workspace: &Workspace,
        layout: Option<&Layout>,
        warnings: &mut Vec<String>,
    ) -> Judged {
        let assessed = self.subject.assess(workspace, layout, warnings);
        // They count in any case, so that a report never contradicts a package.
        let (cdc, sdc) = (assessed.audits.cdc.ok(), assessed.audits.sdc.ok());
        Judged {
            checklist: assessed.checklist,
            evidence: assessed.evidence,
            analog: None,
            cdc: cdc.filter(|_| self.request.include_cdc_audit),
            sdc: sdc.filter(|_| self.request.include_sdc_audit),
        }
    }

    fn judge_analog(&self, warnings: &mut Vec<String>) -> Judged {
        let (evidence, checklist) = self.subject.assess_analog(warnings);
        Judged {
            checklist,
            evidence: Evidence::default(),
            analog: Some(evidence),
            // Circuits have neither clock domains nor timing constraints, whatever the request says.
            cdc: None,
            sdc: None,
        }
    }

    /// A picture of the final layout, or else of the last stage that has one.
    fn snapshot(&self, layout: Option<&String>, warnings: &mut Vec<String>) -> Option<Snapshot> {
        let root = &self.subject.workspace_root;
        let stages = stage_checkpoints(root, &self.request.project.id).unwrap_or_default();
        let stages = stages.into_iter().rev();
        let others = stages.flat_map(|stage| [stage.gds_path, stage.def_path]);
        let candidates = layout.cloned().into_iter();
        for candidate in candidates.chain(others.flatten()) {
            match snapshot::draw(&self.layouts, &candidate) {
                Ok(snapshot) => return Some(snapshot),
                Err(e) => warnings.push(format!("'{candidate}' cannot be drawn: {e}")),
            }
        }
        None
    }
}

/// The element that tells which project a report is about.
fn marker(project: &ProjectManifest) -> String {
    let ProjectManifest {
        id,
        backend_id,
        pdk,
        top_module,
        ..
    } = project;
    format!(
        "<meta name=\"{MARKER}\" content=\"{}\" data-project=\"{}\" data-backend=\"{}\" data-pdk=\"{}\">",
        escape(top_module.trim()),
        escape(id),
        escape(backend_id),
        escape(pdk.trim())
    )
}

/// The latest report about a project in the outputs of a workspace. Projects may have top modules
/// with the same name, so the name of a file says nothing. It may be outdated, which [`Basis::review`] tells.
pub(crate) fn latest_report(root: &Path, project: &ProjectManifest) -> Option<String> {
    let own = format!("{OUTPUTS_DIR}/{}/*{EXTENSION}", project_slug(&project.id));
    let files = [own, format!("{OUTPUTS_DIR}/*{EXTENSION}")];
    let files = files
        .iter()
        .flat_map(|pattern| matching_files(root, pattern));
    let marker = marker(project);
    let files = files.filter(|file| has_marker(&root.join(file), &marker));
    let files = files.filter_map(|file| Some((modified(&root.join(&file))?, file)));
    Some(files.max()?.1)
}

fn has_marker(path: &Path, marker: &str) -> bool {
    start_of(path).contains(marker)
}

/// The part of a report in front of its styles. Empty if it cannot be read.
fn start_of(path: &Path) -> String {
    let mut start = Vec::new();
    let file = std::fs::File::open(path);
    let read = file.and_then(|file| file.take(MARKER_BYTES).read_to_end(&mut start));
    match read {
        Ok(_) => String::from_utf8_lossy(&start).into_owned(),
        Err(_) => String::new(),
    }
}
