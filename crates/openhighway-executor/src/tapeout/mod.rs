//! Packs a final layout, and everything that tells how good it is, into one .zip file.

use chrono::{DateTime, Local, Utc};
use openhighway_core::{
    CoreError, DesignReport, ExecutionTargetConfig, LecTargetStage, ProjectFileEnvelope,
    ProjectManifest, Result, RunRecord, TapeoutChecklistItem, TapeoutExportRequest,
    TapeoutExportResponse,
};
use openhighway_reports::design_report;
use openhighway_rtl::lexer::is_identifier;
use openhighway_runtime::{DockerImageFamily, build_runtime};
use openhighway_workspace::{
    OUTPUTS_DIR, Workspace, is_verilog_header, load_runs, portable_path, work_dir,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio_util::sync::CancellationToken;

use crate::RtlOptions;
use crate::lec::{rtl_digest, saved_lec};
use crate::manager::JobClaim;
use crate::results::{netlists, newest, newest_on_target};
use crate::run::blocking;
use crate::script::Script;

mod archive;
mod checklist;
mod files;

use archive::{Archive, Category};
use checklist::{Evidence, Proof, is_ready, missing};
use files::{Chosen, Flow, RESOLVED};

const EXTENSION: &str = ".zip";
/// Settings with constraints that someone wrote.
const SDC_SETTINGS: [&str; 3] = ["custom_sdc_file", "PNR_SDC_FILE", "SIGNOFF_SDC_FILE"];
/// Tools print their version soon after they start.
const MAX_HEADER_BYTES: u64 = 256 * 1024;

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
    flow: Option<Flow>,
    /// None if the settings are wrong, so that it is unknown how the sources are read.
    rtl: Option<RtlOptions>,
    /// Files that the backend would generate now.
    config: BTreeMap<String, String>,
    workspace_root: PathBuf,
    /// Relative to the workspace.
    output: String,
}

/// The final layout of a project.
struct Layout {
    flow: Flow,
    /// Relative to the workspace.
    path: String,
    /// A result of an earlier stage that is newer.
    newer: Option<String>,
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
            flow: Flow::of(project, work_dir(&project.id)),
            rtl,
            config,
            workspace_root,
            output,
            request,
        })
    }

    fn top(&self) -> &str {
        self.request.project.top_module.trim()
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
            let layout = layout.or_else(|| self.find());
            let layout = layout.ok_or_else(|| no_layout(self.top()))?;
            self.pack(layout, &cancel)
        })
        .await
    }

    fn find(&self) -> Option<Layout> {
        let root = &self.workspace_root;
        let flow = self.flow.clone()?;
        let path = newest(root, &[flow.layout()])?;
        let flow = flow.with_layout(&path);
        let time = modified(&root.join(&path))?;
        let mut earlier = flow.earlier().into_iter();
        let newer = earlier.find(|file| modified(&root.join(file)).is_some_and(|t| t > time));
        Some(Layout { flow, path, newer })
    }

    /// Gets the results from the server. None if there is no final layout.
    async fn fetch(
        &self,
        images: &'static [DockerImageFamily],
        cancel: &CancellationToken,
    ) -> Result<Option<Layout>> {
        let project = &self.request.project;
        let Some(flow) = self.flow.clone() else {
            return Ok(None);
        };
        let runtime = build_runtime(&project.target, self.workspace_root.clone(), images);
        let Some(path) = newest_on_target(&*runtime, &[flow.layout()], cancel).await? else {
            return Ok(None);
        };
        let flow = flow.with_layout(&path);
        let mut patterns = flow.patterns();
        for stage in [LecTargetStage::PostPnr, LecTargetStage::PostSynth] {
            patterns.extend(netlists(stage, flow.work(), self.top()));
        }
        patterns.extend(
            self.config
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
            let local = self.workspace_root.join(file);
            runtime.fetch_artifact_to_local(file, &local).await?;
        }
        let newer = listed.value("newer").map(String::from);
        Ok(Some(Layout { flow, path, newer }))
    }

    /// Looks at the results, and writes the package.
    fn pack(&self, layout: Layout, cancel: &CancellationToken) -> Result<TapeoutExportResponse> {
        let workspace = Workspace::open(&self.workspace_root)?;
        let mut warnings = vec![];
        let evidence = self.evidence(&layout, &mut warnings);
        let checklist = evidence.checklist();
        let ready_for_tapeout = is_ready(&checklist);
        self.warn(&evidence, &checklist, &mut warnings);
        let files = self.files(&layout, &evidence, &mut warnings);

        let write = |file: &mut File| {
            let mut archive = Archive::new(file, cancel);
            let mut read = Vec::new();
            for (path, Chosen { category, source }) in files {
                let file = workspace.open_file(&source)?;
                read.push((state(&file)?, source));
                archive.add_file(category, path, file)?;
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
                "tool_versions": self.tool_versions(&layout.flow),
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

    /// What is known about the layout.
    fn evidence(&self, layout: &Layout, warnings: &mut Vec<String>) -> Evidence {
        let (root, project) = (&self.workspace_root, &self.request.project);
        let runs = load_runs(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The run history cannot be read: {e}"));
            vec![]
        });
        let run = runs.into_iter().rfind(|run| {
            let document = run.metrics.extra.get("layout_document");
            document.and_then(Value::as_str) == Some(&layout.path)
        });
        let outdated = match (&layout.newer, &run) {
            (Some(newer), _) => Some(format!(
                "The layout is older than '{newer}' of an earlier stage. Run the flow to its last step again."
            )),
            (None, Some(run)) if run.pdk != project.pdk => Some(format!(
                "The layout was made for the PDK '{}' instead of '{}'. Run the flow again.",
                run.pdk, project.pdk
            )),
            _ => None,
        };
        // It is about the last stage that has run.
        let is_final = |report: &DesignReport| {
            let stage = report.stage.as_deref();
            report.backend_id == project.backend_id
                && stage.is_some_and(|stage| ["finish", "signoff"].contains(&stage))
        };
        let report = design_report(root, &project.id).unwrap_or_else(|e| {
            warnings.push(format!("The reports cannot be read: {e}"));
            DesignReport::default()
        });
        let size = root.join(&layout.path).metadata().map_or(0, |m| m.len());
        Evidence {
            layout: (layout.path.clone(), size),
            outdated,
            run,
            report: Some(report).filter(is_final),
            proofs: self.proofs(),
        }
    }

    /// Results of LEC, and whether they are about the netlists and the RTL as they are now.
    fn proofs(&self) -> Vec<Proof> {
        let (root, id) = (&self.workspace_root, &self.request.project.id);
        let rtl = self.rtl.as_ref().and_then(|rtl| rtl_digest(rtl, root));
        let stages = [LecTargetStage::PostPnr, LecTargetStage::PostSynth];
        let proofs = stages.into_iter().filter_map(|stage| {
            let saved = saved_lec(root, id, stage)?;
            let netlist = newest(root, &netlists(stage, &work_dir(id), self.top()));
            let is_current = netlist.is_some_and(|netlist| {
                netlist == saved.result.netlist_path
                    && saved.netlist_sha256.is_some()
                    && saved.netlist_sha256 == sha256(&root.join(netlist))
                    && saved.rtl_sha256.is_some()
                    && saved.rtl_sha256 == rtl
            });
            Some(Proof { saved, is_current })
        });
        proofs.collect()
    }

    /// What does not fail a check, but should be known to whoever hands over the package.
    fn warn(
        &self,
        evidence: &Evidence,
        checklist: &[TapeoutChecklistItem],
        warnings: &mut Vec<String>,
    ) {
        let missing = missing(checklist);
        if !missing.is_empty() {
            warnings.push(format!("Not checked: {}.", missing.join(", ")));
        }
        if evidence.has_no_foundry_drc() {
            warnings.push(
                "Only the router has checked the layout for DRC errors. Check it with the rules of the foundry as well, e.g. with Magic or KLayout."
                    .into(),
            );
        }
        let proof = evidence.proof().filter(|proof| proof.is_current);
        if proof.is_some_and(|p| p.saved.result.target_stage == LecTargetStage::PostSynth) {
            warnings.push(
                "LEC has only compared the netlist after synthesis. Compare the final one as well."
                    .into(),
            );
        }
        let Some(run) = &evidence.run else {
            warnings.push("The run that made the layout is not in the history of the project, so the results of its checks are not known.".into());
            return;
        };
        let started = SystemTime::from(run.started_at);
        let is_newer = |file: &&String| {
            modified(&self.workspace_root.join(file)).is_some_and(|time| time > started)
        };
        let sources = &self.request.project.source_files;
        let changed: Vec<&str> = sources
            .iter()
            .filter(is_newer)
            .map(|f| f.as_str())
            .collect();
        if !changed.is_empty() {
            warnings.push(format!(
                "Sources were changed after the run that made the layout: {}.",
                changed.join(", ")
            ));
        }
        let work = self.workspace_root.join(work_dir(&self.request.project.id));
        let is_other = |(name, now): (&String, &String)| {
            std::fs::read_to_string(work.join(name)).is_ok_and(|text| text != *now)
        };
        if self.config.iter().any(is_other) {
            warnings.push(
                "The settings of the project are not those of the run that made the layout.".into(),
            );
        }
    }

    /// Everything that is copied into the package.
    fn files(&self, layout: &Layout, evidence: &Evidence, warnings: &mut Vec<String>) -> Files {
        let (root, project, request) = (&self.workspace_root, &self.request.project, &self.request);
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
            for proof in evidence.proofs.iter().filter(|proof| proof.is_current) {
                if let Some(report) = &proof.saved.result.report_path {
                    let name = report.rsplit('/').next().unwrap_or_default();
                    let path = format!("reports/lec/{name}");
                    self.choose(&mut files, Category::Report, path, report, warnings);
                }
            }
        }
        if request.include_sources {
            let headers = self.headers();
            let constraints = SDC_SETTINGS
                .iter()
                .filter_map(|key| project.config.get(*key));
            let constraints = constraints.filter_map(Value::as_str).map(str::trim);
            let sources = project.source_files.iter().chain(&headers);
            let sources = sources.map(String::as_str).chain(constraints);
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
            for name in self.config.keys() {
                let file = format!("{}/{name}", layout.flow.work());
                if root.join(&file).is_file() {
                    let path = format!("sources/config/{name}");
                    self.choose(&mut files, Category::Source, path, &file, warnings);
                }
            }
        }
        files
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
        let workspace = Workspace::open(&self.workspace_root);
        match workspace.and_then(|workspace| workspace.open_file(source)) {
            Ok(_) => {
                let source = source.into();
                files.insert(path, Chosen { category, source });
            }
            Err(e) => warnings.push(format!("A file is not in the package: {e}.")),
        }
    }

    /// Files that the sources include. Without them, the sources are of no use.
    fn headers(&self) -> Vec<String> {
        let dirs = self.rtl.iter().flat_map(|rtl| &rtl.include_dirs);
        let mut headers = Vec::new();
        for dir in dirs {
            let entries = self.workspace_root.join(dir).read_dir();
            let paths = entries.into_iter().flatten().flatten();
            let paths = paths.filter_map(|entry| {
                let path = entry.path();
                let relative = path.strip_prefix(&self.workspace_root).ok()?;
                Some(portable_path(relative)).filter(|_| path.is_file())
            });
            headers.extend(paths.filter(|path| is_verilog_header(path)));
        }
        headers.sort();
        headers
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

    /// Versions of the tools that say so in their logs.
    fn tool_versions(&self, flow: &Flow) -> BTreeMap<String, String> {
        let root = &self.workspace_root;
        let mut versions = BTreeMap::new();
        for (pattern, tool) in flow.versions() {
            let logs = flow.find(root, pattern);
            let version = logs.iter().find_map(|log| {
                let start = File::open(root.join(log)).ok()?.take(MAX_HEADER_BYTES);
                version_in(BufReader::new(start), tool)
            });
            versions.extend(version.map(|version| (tool.to_string(), version)));
        }
        let resolved = std::fs::read(root.join(flow.path(RESOLVED)));
        let resolved = resolved
            .ok()
            .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
        let librelane = resolved.as_ref().map(|r| &r["meta"]["librelane_version"]);
        if let Some(version) = librelane.and_then(Value::as_str) {
            versions.insert("LibreLane".into(), version.into());
        }
        versions
    }
}

fn no_layout(top: &str) -> CoreError {
    CoreError::Config(format!(
        "there is no final GDSII layout of '{top}' yet. Run the flow to its last step (Finish or Signoff) first"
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

/// The version in a line such as `Yosys 0.71 (git sha1 ...)` or `Magic 8.3 revision 715`.
fn version_in(log: impl BufRead, tool: &str) -> Option<String> {
    log.split(b'\n')
        .map_while(|line| line.ok())
        .find_map(|line| {
            let line = String::from_utf8_lossy(&line).into_owned();
            let mut words = line
                .split_whitespace()
                .skip_while(|word| *word != tool)
                .skip(1);
            let version = words.next()?;
            if !version.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            Some(match (words.next(), words.next()) {
                (Some("revision"), Some(revision)) => format!("{version}.{revision}"),
                _ => version.into(),
            })
        })
}

fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

/// Changes when somebody writes to the file.
fn state(file: &File) -> Result<(u64, SystemTime)> {
    let metadata = file.metadata()?;
    Ok((metadata.len(), metadata.modified()?))
}

fn sha256(path: &Path) -> Option<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(path).ok()?, &mut hash).ok()?;
    Some(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests;
