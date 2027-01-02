//! The power of a design while it does what a simulation did, compared with an estimate without one, and the
//! voltage drop that this power causes. OpenSTA and OpenROAD do the work.

mod activity;
mod missing;
mod output;

use openhighway_core::{
    ActivityFormat, CoreError, DynamicPowerCancelResponse, DynamicPowerRequest, DynamicPowerResult,
    LogLine, LogSeverity, ProjectManifest, Result,
};
use openhighway_runtime::build_runtime;
use openhighway_workspace::{
    Workspace, dynamic_power_fingerprint_for, load_dynamic_power, load_runs, save_dynamic_power,
    sources_fingerprint, work_dir,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::live_log::{LiveLog, all_lines, with_details};
use crate::manager::{JobClaim, cancel_job, lock};
use crate::run::{LOG_BUFFER, blocking, guarded};
use crate::{ExecContext, ExecutableBackend, PowerDesign, RtlOptions, RunManager};
use activity::{Activity, Window};
pub use missing::{earlier_result_warning, incomplete_design};
use missing::{missing_result, unreadable_result};
pub(crate) use output::is_low_coverage;
use output::{Facts, Output};

/// Name of the log.
const NODE: &str = "dynamic_power";
/// In the run directory of the project.
const DIR: &str = "power";
const SCRIPT: &str = "dynamic_power.tcl";
const REPORT: &str = "dynamic_power.rpt";
const ANALYZE: &str = include_str!("power.tcl");
/// The grid of a large chip takes long.
const TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// A checked request.
pub(crate) struct DynamicPower {
    project: ProjectManifest,
    workspace_root: PathBuf,
    /// Relative to the workspace.
    activity_path: String,
    format: ActivityFormat,
    scope: String,
    /// Scopes that the user can choose from.
    scopes: String,
    /// The part of the simulation that counts. None for all of it.
    window: Option<Window>,
    solve: bool,
    supply: Option<String>,
    /// Of everything that decides the result, with the content of the activity file.
    fingerprint: Option<String>,
    warnings: Vec<String>,
}

/// A word of a Tcl script, whatever is in it.
fn word(text: &str) -> String {
    let mut word = String::new();
    for c in text.chars() {
        let is_plain = c.is_ascii_alphanumeric() || "_./:-".contains(c) || !c.is_ascii();
        if !is_plain {
            word.push('\\');
        }
        word.push(if c.is_ascii_control() { ' ' } else { c });
    }
    match word.is_empty() {
        true => "{}".into(),
        false => word,
    }
}

fn given(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// The format of a file, by its name if the request does not tell it.
fn format_of(request: &DynamicPowerRequest, path: &str) -> Result<ActivityFormat> {
    if let Some(format) = request.format {
        return Ok(format);
    }
    let path = path.to_ascii_lowercase();
    if path.ends_with(".vcd") {
        Ok(ActivityFormat::Vcd)
    } else if path.ends_with(".saif") {
        Ok(ActivityFormat::Saif)
    } else {
        Err(CoreError::Config(
            "the activity file must be a .vcd or .saif file. Let the simulation write one of them, or choose the format".into(),
        ))
    }
}

/// Whether the last run was with other sources or settings than those of now.
fn is_outdated(workspace_root: &Path, project: &ProjectManifest, now: Option<&String>) -> bool {
    let runs = load_runs(workspace_root, &project.id).unwrap_or_default();
    let mut runs = runs.iter().rev();
    let last = runs.find(|run| run.backend_id == project.backend_id && run.pdk == project.pdk);
    let before = last.and_then(|run| run.sources_fingerprint.as_ref());
    before.zip(now).is_some_and(|(before, now)| before != now)
}

impl DynamicPower {
    /// Reads the activity file, so it blocks.
    pub(crate) fn new(
        request: DynamicPowerRequest,
        rtl: RtlOptions,
        workspace_root: PathBuf,
    ) -> Result<Self> {
        let project = &request.project;
        let path = request.activity_path.trim();
        if path.is_empty() {
            return Err(CoreError::Config("an activity file is required".into()));
        }
        let workspace = Workspace::open(&workspace_root)?;
        let activity_path = workspace.relative_path(path)?;
        let file = workspace.locate(&activity_path)?;
        if !file.is_file() {
            return Err(CoreError::Config(format!(
                "'{activity_path}' is not a file"
            )));
        }
        let format = format_of(&request, &activity_path)?;
        let window = request.time_window_ns;
        if let Some([start, end]) = window
            && !(start >= 0.0 && start < end && end.is_finite())
        {
            return Err(CoreError::Config(format!(
                "the time window must start at 0 ns or later and end after its start, not {start} to {end} ns"
            )));
        }

        // Before anything is read, so that later changes make the result outdated.
        let fingerprint =
            dynamic_power_fingerprint_for(&workspace_root, project, Some(&activity_path));
        let fingerprint = fingerprint.ok().flatten();

        let mut warnings = Vec::new();
        let files = rtl.files.iter().filter_map(|file| {
            let text = workspace.read_lossy(file).ok()?;
            Some((file.clone(), text))
        });
        let files: Vec<(String, String)> = files.collect();
        // With a padring around the design, the simulation may have either of them.
        let own = project.top_module.trim();
        let outer = rtl.top_module.as_deref().unwrap_or(own);
        let ports = |module: &str| {
            let ports = openhighway_rtl::module_ports(&files, module);
            ports.into_iter().map(|port| port.name).collect::<Vec<_>>()
        };
        let mut activity = Activity::read(&file, format, &ports(outer))?;
        if own != outer && activity.find(outer).is_none_or(|f| f.warning.is_some()) {
            activity = Activity::read(&file, format, &ports(own))?;
        }
        let scope = match given(&request.scope) {
            Some(scope) => activity.given(scope),
            None => {
                let found = activity.find(outer).ok_or_else(|| {
                    CoreError::Config(format!(
                        "'{activity_path}' has no scopes, so there is nothing about the design in it"
                    ))
                })?;
                warnings.extend(found.warning);
                found.path
            }
        };
        let window = match (window, format) {
            (Some(ns), ActivityFormat::Vcd) => Some(activity.window(ns)?),
            (Some(_), ActivityFormat::Saif) => {
                warnings.push("The time window was ignored: a SAIF file only has the sum of the whole simulation. Use a VCD file for a part of it".into());
                None
            }
            (None, _) => None,
        };
        let sources = sources_fingerprint(&workspace_root, project).ok();
        if is_outdated(&workspace_root, project, sources.as_ref()) {
            warnings.push("The sources or settings have changed since the last run, so this is the power of the earlier design. Run the flow again for the current one".into());
        }
        Ok(Self {
            fingerprint,
            scopes: activity.examples(),
            supply: given(&request.supply_net).map(String::from),
            solve: request.run_dynamic_ir_drop,
            project: request.project,
            workspace_root,
            activity_path,
            format,
            scope,
            window,
            warnings,
        })
    }

    fn dir(&self) -> String {
        format!("{}/{DIR}", work_dir(&self.project.id))
    }

    /// The script that loads a design and analyzes it.
    fn script(&self, design: &PowerDesign) -> String {
        let format = match self.format {
            ActivityFormat::Vcd => "vcd",
            ActivityFormat::Saif => "saif",
        };
        let window = match &self.window {
            Some(window) => format!("{} {}", window.ticks[0], window.ticks[1]),
            None => String::new(),
        };
        let solve = u8::from(self.solve && design.is_routed);
        let (dir, activity) = (word(&self.dir()), word(&self.activity_path));
        let (scope, supply) = (
            word(&self.scope),
            word(self.supply.as_deref().unwrap_or("")),
        );
        format!(
            "# Generated by OpenHIGHWAY\n\
             namespace eval openhighway {{\n\
             \x20 variable dir {dir}\n\
             \x20 variable format {format}\n\
             \x20 variable activity {activity}\n\
             \x20 variable scope {scope}\n\
             \x20 variable window {{{window}}}\n\
             \x20 variable solve {solve}\n\
             \x20 variable supply {supply}\n\
             \x20 variable voltages {{}}\n\
             \x20 variable supply_voltage {{}}\n\
             }}\n\
             {}\n\
             {ANALYZE}",
            design.load.trim_end()
        )
    }

    pub(crate) async fn run(
        self,
        backend: Arc<dyn ExecutableBackend>,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<DynamicPowerResult> {
        let start = Instant::now();
        let own = Arc::new(self);
        let analysis = Arc::clone(&own).analyze(backend, cancel, log);
        // Dropping the work stops its processes.
        let output = tokio::time::timeout(TIMEOUT, analysis).await;
        let output = output.unwrap_or_else(|_| {
            Err(CoreError::Runtime(format!(
                "the power analysis was not ready after {} minutes",
                TIMEOUT.as_secs() / 60
            )))
        })?;
        let result = Arc::clone(&own);
        let mut result = blocking(move || output.result(&result)).await?;
        result.duration_ms = start.elapsed().as_millis() as u64;
        Ok(result)
    }

    /// Runs the tools, and brings what they wrote into the workspace.
    async fn analyze(
        self: Arc<Self>,
        backend: Arc<dyn ExecutableBackend>,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<Output> {
        let root = self.workspace_root.clone();
        let runtime = build_runtime(&self.project.target, root.clone(), backend.docker_images());
        let (log_tx, log_rx) = mpsc::channel::<LogLine>(LOG_BUFFER);
        let ctx = ExecContext {
            run_id: NODE.into(),
            project: Arc::new(self.project.clone()),
            runtime: runtime.into(),
            cancel: cancel.clone(),
            workspace_root: root,
            node_id: None,
            resume: None,
            log_tx,
        };
        let analysis = guarded(cancel, async move {
            let status = ctx.runtime.health_check().await?;
            ctx.log(LogSeverity::Info, status).await;
            let inputs = [self.activity_path.clone()];
            ctx.runtime.sync_inputs(&inputs).await?;
            let dir = self.dir();
            let script = format!("{dir}/{SCRIPT}");
            let design = backend.power_design(&ctx, &script).await?;
            let text = self.script(&design);
            ctx.runtime.write_text_file(&script, &text).await?;
            let status = format!(
                "Analyzing the result of '{}' with scope '{}' of {}",
                design.stage, self.scope, self.activity_path
            );
            ctx.log(LogSeverity::Info, status).await;
            let output = ctx
                .exec("sh", design.command.clone(), BTreeMap::new())
                .await?;
            if output.exit_code != 0 {
                return Err(self.failed(format!(
                    "the power analysis failed with exit code {}",
                    output.exit_code
                )));
            }
            self.collect(&ctx, design, &dir).await
        });
        let (output, (lines, error)) = tokio::join!(analysis, all_lines(log_rx, log));
        // Tcl ends with a line that only has the number of the error.
        let is_reason = |line: &&String| line.starts_with("[ERROR ") || line.starts_with("cannot ");
        let reason = lines.iter().rfind(is_reason).cloned().or(error);
        let mut output = output.map_err(|error| {
            let error = match (error, unreadable_result(&lines)) {
                (CoreError::Backend { backend, .. }, Some(file)) => CoreError::Backend {
                    backend,
                    message: format!(
                        "{}. Run the flow again up to its last stage before the power analysis",
                        missing_result(file)
                    ),
                },
                (error, _) => error,
            };
            with_details(error, reason)
        })?;
        output.log = lines;
        Ok(output)
    }

    fn failed(&self, message: String) -> CoreError {
        CoreError::Backend {
            backend: self.project.backend_id.clone(),
            message,
        }
    }

    async fn collect(&self, ctx: &ExecContext, design: PowerDesign, dir: &str) -> Result<Output> {
        let read = async |name: &str| ctx.runtime.read_text_file(&format!("{dir}/{name}")).await;
        let facts = Facts::parse(&read("facts.txt").await?);
        if let Some(message) = &facts.unread {
            return Err(self.failed(format!("the activity file could not be read: {message}")));
        }
        if !facts.is_complete {
            return Err(self.failed("the power analysis was interrupted".into()));
        }
        for (_, _, file) in &facts.solved {
            ctx.fetch_artifact(file).await?;
        }
        Ok(Output {
            before: read("static.rpt").await?,
            after: read("dynamic.rpt").await?,
            annotation: read("annotation.rpt").await.unwrap_or_default(),
            facts,
            design,
            log: vec![],
        })
    }
}

impl RunManager {
    /// Compares the power of the latest design of a project with and without the switching activity of a
    /// simulation, and solves its power grid if that is wanted. The result is kept for
    /// [`Self::dynamic_power`]. Its progress is published while it runs, as the log of a run with the id
    /// `dynamic-power-<project id>`. Fails with `Cancelled` if it is cancelled. Dropping the future stops it.
    pub async fn run_dynamic_power(
        &self,
        request: DynamicPowerRequest,
    ) -> Result<DynamicPowerResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = Arc::clone(self.backend(&request.project.backend_id)?);
        let rtl = backend.rtl_options(&request.project)?;
        let cancel = self.stopping.child_token();
        let _claim = self.claim_power(&project_id, &cancel)?;
        let directory = root.clone();
        let analysis = blocking(move || DynamicPower::new(request, rtl, directory)).await?;
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create(NODE, hub, &project_id, root.clone()).await;
        let result = analysis.run(backend, &cancel, &mut log).await;
        if let Ok(result) = &result
            && !cancel.is_cancelled()
        {
            log.keep(&root, &project_id, result, save_dynamic_power)
                .await;
            let warnings = result.warnings.iter().cloned();
            let warnings = warnings.map(|text| (LogSeverity::Warning, text));
            log.add(warnings.collect()).await;
        }
        let summary = |result: &DynamicPowerResult| {
            let mw = |power: Option<f64>| power.map_or("?".into(), |mw| format!("{mw:.4}"));
            let before = result.static_power.as_ref().and_then(|p| p.total_mw);
            let text = format!(
                "The power is {} mW with the activity, and {} mW without it, after {:.1} s",
                mw(result.dynamic_power.total_mw),
                mw(before),
                result.duration_ms as f64 / 1e3
            );
            (LogSeverity::Info, text)
        };
        log.finish(&cancel, "Power analysis", result, summary).await
    }

    fn claim_power(&self, project_id: &str, cancel: &CancellationToken) -> Result<JobClaim> {
        // A run would replace the design meanwhile.
        let _active = self.require_no_run(project_id)?;
        let mut powering = lock(&self.powering);
        self.require_not_cleaning(project_id)?;
        if powering.contains_key(project_id) {
            return Err(CoreError::Conflict(format!(
                "the power of project '{project_id}' is already being analyzed"
            )));
        }
        Ok(JobClaim::new(
            &self.powering,
            &mut powering,
            project_id,
            cancel,
        ))
    }

    /// The last power analysis of a project. None if there was none yet.
    pub async fn dynamic_power(&self, project_id: String) -> Result<Option<DynamicPowerResult>> {
        let root = self.workspace_root();
        blocking(move || load_dynamic_power(&root, &project_id)).await
    }

    /// Stops all power analyses, and waits until the next ones can be started. Tells whether there was one.
    /// The pending [`Self::run_dynamic_power`] fails with `Cancelled`.
    pub async fn cancel_dynamic_power(&self) -> DynamicPowerCancelResponse {
        let projects: Vec<String> = lock(&self.powering).keys().cloned().collect();
        let mut cancelled = false;
        for project_id in projects {
            cancelled |= cancel_job(&self.powering, &project_id).await;
        }
        DynamicPowerCancelResponse { cancelled }
    }
}
