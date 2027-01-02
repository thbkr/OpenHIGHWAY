//! Packs a final layout, and everything that tells how good it is, into one .zip file.

use chrono::{DateTime, Local, Utc};
use openhighway_core::{
    CoreError, ExecutionTargetConfig, LecTargetStage, ProjectFileEnvelope, ProjectManifest, Result,
    RunRecord, TapeoutExportRequest, TapeoutExportResponse,
};
use openhighway_rtl::lexer::is_identifier;
use openhighway_runtime::{DockerImageFamily, build_runtime};
use openhighway_workspace::{OUTPUTS_DIR, Workspace, netlist_patterns};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use tokio_util::sync::CancellationToken;

use crate::RtlOptions;
use crate::manager::JobClaim;
use crate::results::newest_on_target;
use crate::run::blocking;
use crate::script::Script;
use crate::trr::{Basis, inputs_fingerprint};

mod analog;
mod archive;
mod audits;
mod block_checks;
mod checklist;
mod files;
mod mixed_signal;
mod readiness;
mod subject;

pub(crate) use analog::{AnalogEvidence, shown};
use archive::{Archive, Category};
pub(crate) use audits::{gaps, is_advisory};
pub(crate) use checklist::Evidence;
use files::Chosen;
pub(crate) use readiness::{Checklist, Status, name_of};
pub(crate) use subject::{Layout, Subject, modified};

const EXTENSION: &str = ".zip";
/// Where the report of the review is in a package.
const REVIEW: &str = "reports/trr_signoff_report.html";

/// Lists the results on a server.
const LIST: &str = r#"
for file in $EARLIER; do
  if [ "$file" -nt "$LAYOUT" ]; then say "newer:$file"; fi
done
for file in $FILES; do
  if [ -f "$file" ]; then say "file:$file"; fi
done
"#;

/// A checked request.
pub(crate) struct Tapeout {
    request: TapeoutExportRequest,
    subject: Subject,
    /// Relative to the workspace.
    output: String,
}

/// Files of a package by their path in it.
type Files = BTreeMap<String, Chosen>;

impl Tapeout {
    pub(crate) fn new(
        request: TapeoutExportRequest,
        rtl: Option<RtlOptions>,
        config: BTreeMap<String, String>,
        workspace_root: PathBuf,
    ) -> Result<Self> {
        let project = &request.project;
        let top = project.top_module.trim();
        if !is_identifier(top) {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        let given = request.output_path.as_deref().map(str::trim);
        let output = match given.filter(|path| !path.is_empty()) {
            Some(path) => {
                let path = Workspace::open(&workspace_root)?.relative_path(path)?;
                let name = path.rsplit('/').next().unwrap_or_default();
                let is_archive = name.to_ascii_lowercase().ends_with(EXTENSION);
                if !is_archive || name.len() == EXTENSION.len() {
                    return Err(CoreError::Config(format!(
                        "'{path}' cannot be the package: its name must end with {EXTENSION}"
                    )));
                }
                path
            }
            None => {
                let time = Local::now().format("%Y%m%d_%H%M%S");
                format!("{OUTPUTS_DIR}/{top}_tapeout_{time}{EXTENSION}")
            }
        };
        Ok(Self {
            subject: Subject::new(project.clone(), rtl, config, workspace_root),
            output,
            request,
        })
    }

    fn top(&self) -> &str {
        self.subject.top()
    }

    /// Writes the package. Dropping the future stops that soon, and `claim` is released then.
    pub(crate) async fn run(
        self,
        images: &'static [DockerImageFamily],
        cancel: CancellationToken,
        claim: JobClaim,
    ) -> Result<TapeoutExportResponse> {
        let _stop = cancel.clone().drop_guard();
        let layout = match self.request.project.target {
            ExecutionTargetConfig::SshRemote { .. } => self.fetch(images, &cancel).await?,
            _ => None,
        };
        blocking(move || {
            let _claim = claim;
            let layout = layout.or_else(|| self.subject.find());
            let layout = layout.ok_or_else(|| no_layout(self.top()))?;
            self.pack(layout, &cancel)
        })
        .await
    }

    /// Gets the results from the server. None if there is no final layout.
    async fn fetch(
        &self,
        images: &'static [DockerImageFamily],
        cancel: &CancellationToken,
    ) -> Result<Option<Layout>> {
        let project = &self.request.project;
        let Some(flow) = self.subject.flow.clone() else {
            return Ok(None);
        };
        let runtime = build_runtime(&project.target, self.subject.workspace_root.clone(), images);
        let Some(path) = newest_on_target(&*runtime, &flow.layouts(), cancel).await? else {
            return Ok(None);
        };
        let flow = flow.with_layout(&path);
        let mut patterns = flow.patterns();
        for stage in [LecTargetStage::PostPnr, LecTargetStage::PostSynth] {
            patterns.extend(netlist_patterns(project, stage));
        }
        patterns.extend(
            self.subject
                .config
                .keys()
                .map(|name| format!("{}/{name}", flow.work())),
        );
        let list = Script {
            code: LIST,
            args: vec![],
            env: BTreeMap::from([
                ("LAYOUT".into(), path.clone()),
                ("EARLIER".into(), flow.earlier().join(" ")),
                ("FILES".into(), patterns.join(" ")),
            ]),
            timeout: Duration::from_secs(60),
        };
        let listed = list.run(&*runtime, "", cancel).await?;
        if listed.exit_code != 0 {
            return Err(CoreError::Runtime(format!(
                "the results could not be listed (exit code {}): {}",
                listed.exit_code,
                listed.last_line()
            )));
        }
        for file in listed.values("file") {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            let local = self.subject.workspace_root.join(file);
            runtime.fetch_artifact_to_local(file, &local).await?;
        }
        let newer = listed.value("newer").map(String::from);
        Ok(Some(Layout { flow, path, newer }))
    }

    /// Looks at the results, and writes the package.
    fn pack(&self, layout: Layout, cancel: &CancellationToken) -> Result<TapeoutExportResponse> {
        let workspace = Workspace::open(&self.subject.workspace_root)?;
        let mut warnings = vec![];
        let inputs = inputs_fingerprint(&self.subject.workspace_root, &self.request.project)?;
        let assessed = self
            .subject
            .assess(&workspace, Some(&layout), &mut warnings);
        let evidence = assessed.evidence;
        let ready_for_tapeout = assessed.checklist.is_ready();
        let basis = Basis::new(inputs, &assessed.checklist);
        let checklist = assessed.checklist.items();
        let mut files = self.files(&layout, &evidence, &mut warnings);
        let mut texts = vec![];
        if self.request.include_reports {
            self.review(&mut files, &basis, &layout, &mut warnings);
            let checks = self.subject.block_checks(&mut warnings);
            for (path, source) in checks.files {
                self.choose(&mut files, Category::Report, path, &source, &mut warnings);
            }
            texts = checks.texts;
        }

        let write = |file: &mut File| {
            let mut archive = Archive::new(file, cancel);
            let mut read = Vec::new();
            for (path, Chosen { category, source }) in files {
                let file = workspace.open_file(&source)?;
                read.push((state(&file)?, source));
                archive.add_file(category, path, file)?;
            }
            for (path, text) in &texts {
                archive.add_text(Category::Report, path, text)?;
            }
            if self.request.include_reports {
                if let Some(report) = &evidence.report {
                    let text = serde_json::to_string_pretty(report)?;
                    archive.add_text(Category::Report, "reports/design_report.json", &text)?;
                }
                if let Some(run) = &evidence.run {
                    let mut run = run.clone();
                    // They are for the layout viewer, and there may be thousands.
                    run.metrics.extra.remove("overlay_markers");
                    let text = serde_json::to_string_pretty(&run)?;
                    archive.add_text(Category::Report, "reports/run_metrics.json", &text)?;
                }
            }
            if self.request.include_sources {
                let text = serde_json::to_string_pretty(&self.project_file())?;
                let path = format!("sources/{}.ohw", self.top());
                archive.add_text(Category::Source, &path, &text)?;
            }
            let manifest = json!({
                "format": "openhighway-tapeout",
                "format_version": 1,
                "created_at": Utc::now(),
                "generator": format!("OpenHIGHWAY {}", env!("CARGO_PKG_VERSION")),
                "project": self.describe_project(),
                "run": evidence.run.as_ref().map(describe_run),
                "tool_versions": self.subject.tool_versions(&layout.flow),
                "ready_for_tapeout": ready_for_tapeout,
                "checklist": &checklist,
                "warnings": &warnings,
                "files": archive.entries(),
            });
            let text = serde_json::to_string_pretty(&manifest)?;
            archive.add_text(Category::Manifest, "tapeout_manifest.json", &text)?;
            let finished = archive.finish()?;
            // Files of two runs do not belong into the same package.
            for (before, source) in read {
                let now = workspace.open_file(&source).and_then(|file| state(&file));
                if !now.is_ok_and(|now| now == before) {
                    return Err(CoreError::Conflict(format!(
                        "'{source}' has changed while it was packed. Wait until nothing runs, and try again"
                    )));
                }
            }
            Ok(finished)
        };
        let (written, (files, size_bytes, archive_sha256)) =
            workspace.write_with(&self.output, true, write)?;
        Ok(TapeoutExportResponse {
            zip_path: written.path,
            size_bytes,
            archive_sha256,
            ready_for_tapeout,
            checklist,
            files,
            warnings,
        })
    }

    /// Everything that is copied into the package.
    fn files(&self, layout: &Layout, evidence: &Evidence, warnings: &mut Vec<String>) -> Files {
        let (root, project, request) = (
            &self.subject.workspace_root,
            &self.request.project,
            &self.request,
        );
        let mut files = layout.flow.files(root);
        if request.include_netlists && !files.values().any(|f| f.category == Category::Netlist) {
            warnings.push("There is no final netlist.".into());
        }
        files.retain(|_, file| match file.category {
            Category::Netlist | Category::Parasitics => request.include_netlists,
            Category::Report => request.include_reports,
            _ => true,
        });
        for reference in &project.macros {
            let file = reference.lef_path.trim();
            let name = file.rsplit(['/', '\\']).next().unwrap_or_default();
            let mut path = format!("lef/{name}");
            // Files of different macros may have the same name.
            if files.get(&path).is_some_and(|other| other.source != file) {
                path = format!("lef/{}_{name}", reference.name);
            }
            self.choose(&mut files, Category::Lef, path, file, warnings);
        }
        if request.include_reports {
            let lvs = format!("{}/lvs/{}_lvs.rpt", layout.flow.work(), self.top());
            // Of this layout, and not of the one before.
            if modified(&root.join(&lvs)) > modified(&root.join(&layout.path)) {
                let path = format!("reports/lvs/{}_lvs.rpt", self.top());
                self.choose(&mut files, Category::Report, path, &lvs, warnings);
            }
            for proof in evidence.proofs.iter().filter(|proof| proof.is_current()) {
                if let Some(report) = &proof.saved.result.report_path {
                    let name = report.rsplit('/').next().unwrap_or_default();
                    let path = format!("reports/lec/{name}");
                    self.choose(&mut files, Category::Report, path, report, warnings);
                }
            }
        }
        if request.include_sources {
            // Without them, the sources are of no use.
            let headers = self.subject.rtl.as_ref().map(|rtl| rtl.headers(root));
            let headers = headers.iter().flatten();
            let sources = project.source_files.iter().chain(headers);
            let sources = sources
                .map(String::as_str)
                .chain(self.subject.constraints());
            for file in sources.filter(|file| !file.is_empty()) {
                // The path must not lead out of the directory where the package is unpacked.
                let workspace = Workspace::open(root);
                let path = match workspace.and_then(|workspace| workspace.relative_path(file)) {
                    Ok(path) => format!("sources/{path}"),
                    Err(e) => {
                        warnings.push(format!("A source is not in the package: {e}."));
                        continue;
                    }
                };
                self.choose(&mut files, Category::Source, path, file, warnings);
            }
            // Such as the top module of a chip around the design.
            let generated = self.subject.rtl.iter().flat_map(|rtl| &rtl.files);
            let generated = generated.filter(|file| !project.source_files.contains(file));
            let generated = generated.filter_map(|file| {
                let name = file.strip_prefix(layout.flow.work())?;
                name.strip_prefix('/').map(String::from)
            });
            for name in self.subject.config.keys().cloned().chain(generated) {
                let file = format!("{}/{name}", layout.flow.work());
                if root.join(&file).is_file() {
                    let path = format!("sources/config/{name}");
                    self.choose(&mut files, Category::Source, path, &file, warnings);
                }
            }
        }
        files
    }

    /// Adds the latest report of a review, unless it is about something else than this package by now. A verdict that
    /// does not hold any more must not get to whoever only reads the report.
    fn review(
        &self,
        files: &mut Files,
        basis: &Basis,
        layout: &Layout,
        warnings: &mut Vec<String>,
    ) {
        let Some(review) = basis.review(&self.subject, layout) else {
            return;
        };
        let path = review.path;
        match review.outdated {
            Some(reason) => warnings.push(format!(
                "The review report '{path}' is outdated and must be regenerated, so it is not in the package. {reason}"
            )),
            None => self.choose(files, Category::Report, REVIEW.into(), &path, warnings),
        }
    }

    /// Adds a file, or else a warning.
    fn choose(
        &self,
        files: &mut Files,
        category: Category,
        path: String,
        source: &str,
        warnings: &mut Vec<String>,
    ) {
        let workspace = Workspace::open(&self.subject.workspace_root);
        match workspace.and_then(|workspace| workspace.open_file(source)) {
            Ok(_) => {
                let source = source.into();
                files.insert(path, Chosen { category, source });
            }
            Err(e) => warnings.push(format!("A file is not in the package: {e}.")),
        }
    }

    /// The project without names of computers and users, which are of no concern to others.
    fn project_file(&self) -> ProjectFileEnvelope {
        let mut project = self.request.project.clone();
        project.target = match project.target {
            ExecutionTargetConfig::Docker { image, .. } => ExecutionTargetConfig::Docker {
                image,
                mounts: vec![],
            },
            _ => ExecutionTargetConfig::Local { tool_root: None },
        };
        ProjectFileEnvelope::new(project)
    }

    fn describe_project(&self) -> Value {
        let ProjectManifest {
            id,
            name,
            pdk,
            backend_id,
            top_module,
            created_at,
            updated_at,
            ..
        } = &self.request.project;
        json!({
            "id": id,
            "name": name,
            "top_module": top_module,
            "pdk": pdk,
            "backend_id": backend_id,
            "created_at": created_at,
            "updated_at": updated_at,
        })
    }
}

fn no_layout(top: &str) -> CoreError {
    CoreError::Config(format!(
        "there is no final GDSII or OASIS layout of '{top}' yet. Run the flow to its last step (Finish or Signoff) first"
    ))
}

fn describe_run(run: &RunRecord) -> Value {
    let time = |time: Option<DateTime<Utc>>| time.map(|time| time.to_rfc3339());
    json!({
        "run_id": run.run_id,
        "started_at": time(Some(run.started_at)),
        "finished_at": time(run.finished_at),
        "succeeded": run.succeeded,
    })
}

/// Changes when somebody writes to the file.
fn state(file: &File) -> Result<(u64, SystemTime)> {
    let metadata = file.metadata()?;
    Ok((metadata.len(), metadata.modified()?))
}

#[cfg(test)]
mod tests;
