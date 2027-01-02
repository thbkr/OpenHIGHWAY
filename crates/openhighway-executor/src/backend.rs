use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::{
    CoreError, ExecutionTargetConfig, FlowBackend, FlowNode, LogLine, LogSeverity,
    MonteCarloRequest, PreflightIssue, ProjectManifest, Result, RunMetrics,
};
use openhighway_runtime::{
    Access, DockerImageFamily, ExecOutput, ExecRequest, ExecutionRuntime, explain_in_use,
    files_changed,
};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, portable_path, rtl_inputs};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::artifacts::ArtifactPattern;
use crate::install::Install;
use crate::macro_stubs::{MacroModule, macro_modules};
use crate::resume::Resume;
use crate::run::blocking;
use crate::script::tool_root;
use crate::script_file;

/// Result of a node that ran to completion. Failures are reported as `Err` instead, unless they leave results.
#[derive(Debug, Default)]
pub struct NodeOutcome {
    /// Marks the node `Failed` although it has metrics. It has logged the reason.
    pub failed: bool,
    /// Marks the node `SucceededWithWarnings`, e.g. for remaining DRC or timing violations.
    pub warnings: bool,
    /// Metrics known after this node; merged into the metrics of the run.
    pub metrics: Option<RunMetrics>,
}

/// A tool that a backend needs on the execution target, for the Environment Doctor.
#[derive(Debug, Clone)]
pub struct ToolCheck {
    pub id: &'static str,
    pub label: &'static str,
    /// `sh` commands that print one line about the tool, such as its version, and fail if it is
    /// missing. `$1` is the tool location of the target, which may be empty.
    pub script: String,
    /// Whether nothing works without it.
    pub required: bool,
    /// What to do if it is missing.
    pub hint: &'static str,
    pub command_hint: Option<Install>,
    /// Id of the tool that this one comes with. If that is missing, only that is reported as an error.
    pub part_of: Option<&'static str>,
}

/// How the synthesis of a backend reads the RTL of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RtlOptions {
    /// Relative to the workspace, like the other paths.
    pub files: Vec<String>,
    pub include_dirs: Vec<String>,
    /// `NAME` or `NAME=VALUE`
    pub defines: Vec<String>,
    /// Parameters of the top module.
    pub parameters: Vec<(String, String)>,
    /// Reads SystemVerilog with slang instead of Yosys, with these arguments.
    pub slang: Option<Vec<String>>,
    /// Whether registers lose the values that they have at the start.
    pub drops_initial_values: bool,
    /// The top module of the result if it is not that of the project, such as a chip with a padring.
    pub top_module: Option<String>,
}

impl RtlOptions {
    /// Files that the sources can include, relative to the workspace. Not all of them must be among
    /// the sources of the project.
    pub(crate) fn headers(&self, workspace_root: &Path) -> Vec<String> {
        let mut headers = Vec::new();
        for dir in &self.include_dirs {
            let entries = workspace_root.join(dir).read_dir();
            let paths = entries.into_iter().flatten().flatten();
            let paths = paths.filter_map(|entry| {
                let path = entry.path();
                let relative = path.strip_prefix(workspace_root).ok()?;
                Some(portable_path(relative)).filter(|_| path.is_file())
            });
            headers.extend(paths.filter(|path| is_verilog_header(path)));
        }
        headers.sort();
        headers.dedup();
        headers
    }
}

/// A `FlowBackend` whose flow graph can be executed.
///
/// Implementations must do all command and file work through [`ExecContext::runtime`] (or the
/// `exec` helpers), so the same flow runs locally, in Docker, or on a remote server.
#[async_trait]
pub trait ExecutableBackend: FlowBackend {
    /// Runs once before the first node, e.g. to write the generated tool configuration. If the run starts in
    /// the middle of the flow ([`ExecContext::resume`]), this also makes sure that the results are there that
    /// it starts from, and changes them if it has an ECO.
    async fn prepare(&self, ctx: &ExecContext) -> Result<()>;

    /// Runs one node. Called concurrently for independent nodes.
    async fn run_node(&self, ctx: &ExecContext, node: &FlowNode) -> Result<NodeOutcome>;

    /// Most nodes of this project to run at the same time. Unlimited by default.
    fn max_parallel_nodes(&self, _project: &ProjectManifest) -> Option<usize> {
        None
    }

    /// Checks files of the workspace that `generate_config` cannot look for, before anything starts.
    fn check_files(&self, _project: &ProjectManifest, _workspace: &Workspace) -> Result<()> {
        Ok(())
    }

    /// Checks whether the results are there that a run starts from, before anything starts. Fails with
    /// `Config` if not. Returns when they were made. Only called if the workspace has all results: others are
    /// for [`Self::prepare`] to check.
    fn check_resume(
        &self,
        project: &ProjectManifest,
        _workspace: &Workspace,
        resume: &Resume,
    ) -> Result<SystemTime> {
        Err(CoreError::Config(format!(
            "backend '{}' cannot start from '{}'",
            project.backend_id, resume.from
        )))
    }

    /// Looks for mistakes that do not keep a valid project from running, but that make its results useless.
    fn find_mistakes(
        &self,
        _project: &ProjectManifest,
        _workspace: &Workspace,
    ) -> Vec<PreflightIssue> {
        vec![]
    }

    /// How the synthesis reads the RTL. Fails with `Config` if the backend has none.
    fn rtl_options(&self, project: &ProjectManifest) -> Result<RtlOptions> {
        Err(CoreError::Config(format!(
            "backend '{}' does not synthesize RTL",
            project.backend_id
        )))
    }

    /// Files that [`Self::make_macro_views`] needs besides the final layout, relative to the workspace. `*`
    /// stands for any part of a name. Their names differ even without the directories, because they are kept
    /// together with the layout in the history.
    fn macro_sources(&self, _project: &ProjectManifest) -> Vec<String> {
        vec![]
    }

    /// Files that the stages of the flow leave, besides their layouts.
    fn artifacts(&self, _project: &ProjectManifest) -> Vec<ArtifactPattern> {
        vec![]
    }

    /// Writes what the flow of a chip needs to know of a finished design that becomes a part of it.
    async fn make_macro_views(
        &self,
        ctx: &ExecContext,
        _sources: &MacroSources,
    ) -> Result<MacroViews> {
        Err(CoreError::Config(format!(
            "backend '{}' has no layouts of digital blocks",
            ctx.project.backend_id
        )))
    }

    /// Finds the latest design whose power can be told, and how OpenROAD or OpenSTA loads it. `script` is where
    /// the Tcl script goes that does so, relative to the workspace. Other files may go next to it.
    async fn power_design(&self, ctx: &ExecContext, _script: &str) -> Result<PowerDesign> {
        Err(CoreError::Config(format!(
            "backend '{}' has no digital designs",
            ctx.project.backend_id
        )))
    }

    /// Docker images that have the tools of this backend, preferred first. Selected
    /// automatically if a project does not name an image.
    fn docker_images(&self) -> &'static [DockerImageFamily] {
        DockerImageFamily::EDA
    }

    /// What the Environment Doctor looks for on the execution target.
    fn tool_checks(&self) -> Vec<ToolCheck> {
        vec![]
    }

    /// Where the project says that the tools are on the execution target. Goes before the location that the
    /// target has.
    fn tool_location(&self, _project: &ProjectManifest) -> Option<String> {
        None
    }

    /// Checks a request for a Monte Carlo analysis. Fails with `Config` if it makes no sense, or if
    /// the backend does not simulate circuits.
    fn plan_monte_carlo(&self, request: &MonteCarloRequest) -> Result<MonteCarloPlan> {
        Err(no_monte_carlo(&request.project))
    }

    /// Unit in which [`Self::run_trial`] returns a quantity.
    fn quantity_unit(&self, _project: &ProjectManifest, _name: &str) -> Option<String> {
        None
    }

    /// Writes what all trials of a Monte Carlo analysis have in common to `dir`, which is relative to
    /// the workspace. May return a warning for the user.
    async fn prepare_monte_carlo(
        &self,
        _ctx: &ExecContext,
        request: &MonteCarloRequest,
        _dir: &str,
    ) -> Result<Option<String>> {
        Err(no_monte_carlo(&request.project))
    }

    /// Simulates the circuit once, with random variations that only depend on the seed of the trial.
    /// Called concurrently.
    async fn run_trial(
        &self,
        _ctx: &ExecContext,
        request: &MonteCarloRequest,
        _trial: &Trial,
    ) -> Result<TrialOutcome> {
        Err(no_monte_carlo(&request.project))
    }

    /// How a netlist loads the devices of a PDK of a foundry for a corner such as `tt_25c`. `dir` is the
    /// directory of the PDK, seen from the netlist. None if the backend does not simulate circuits.
    fn device_models(&self, _pdk: &str, _corner: &str, _dir: &str) -> Result<Option<DeviceModels>> {
        Ok(None)
    }
}

fn no_monte_carlo(project: &ProjectManifest) -> CoreError {
    CoreError::Config(format!(
        "backend '{}' has no Monte Carlo analysis",
        project.backend_id
    ))
}

/// The results of a flow that a macro is made of. All paths are relative to the workspace.
#[derive(Debug, Clone, Default)]
pub struct MacroSources {
    /// What there is of [`ExecutableBackend::macro_sources`].
    pub files: Vec<String>,
    /// Where new files go. It may not exist yet.
    pub dir: String,
    /// Whether the timing is wanted.
    pub liberty: bool,
}

impl MacroSources {
    /// The first file whose name ends like this.
    pub fn file(&self, end: &str) -> Option<&str> {
        let mut files = self.files.iter();
        files.find(|file| file.ends_with(end)).map(String::as_str)
    }
}

/// What the flow of a chip knows of a part of it. The files are on the execution target, with paths relative
/// to the workspace, and the design still has the name of its top module in them.
#[derive(Debug, Clone, Default)]
pub struct MacroViews {
    pub lef: String,
    /// Liberty files with the names of their corners. The name is empty if there is only one.
    pub libraries: Vec<(String, String)>,
    /// The gates, whose ports are those of the RTL.
    pub netlist: Option<String>,
    pub top_straps: Option<TopStraps>,
    pub warnings: Vec<String>,
}

/// The highest layer of the power grid. A chip supplies a macro through its own straps on this layer, so
/// the macro must not use it.
#[derive(Debug, Clone)]
pub struct TopStraps {
    pub layer: &'static str,
    /// Settings that keep a design away from the layer.
    pub settings: String,
}

/// The result of a stage of a digital flow, for an analysis of its power.
#[derive(Debug, Clone, Default)]
pub struct PowerDesign {
    /// The node of the flow that made it.
    pub stage: String,
    /// Whether it is a layout with all its wires, and not only a netlist.
    pub is_routed: bool,
    /// Tcl commands that load it with its libraries, constraints and parasitics. They may put the voltages of
    /// supply nets into the dictionary `openhighway::voltages`.
    pub load: String,
    /// Arguments of `sh` that run the script.
    pub command: Vec<String>,
    /// What makes the result less exact.
    pub warnings: Vec<String>,
}

/// The operating condition of a circuit, and the models of its devices.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceModels {
    /// Lines of a netlist that load the models. Empty if none are known for the PDK.
    pub cards: Vec<String>,
    /// Names of the files that they load, without directories.
    pub files: Vec<String>,
    pub temperature_c: f64,
    /// In volts, if the name of the corner tells it: `ss_125c_1v62`
    pub supply_v: Option<f64>,
}

/// What a backend knows about a Monte Carlo analysis before it runs.
#[derive(Debug, Default)]
pub struct MonteCarloPlan {
    /// Trials that run at the same time if the request does not say.
    pub max_parallel: usize,
    /// By name of the quantity.
    pub specs: BTreeMap<String, SpecLimits>,
    /// Something that the user may not expect.
    pub warning: Option<String>,
    /// What to do if all trials have the same results.
    pub no_variation: String,
}

/// Values that a specification allows.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpecLimits {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// One simulation of a Monte Carlo analysis.
#[derive(Debug, Clone)]
pub struct Trial {
    /// Starting at 1.
    pub index: u32,
    /// Between 1 and `i32::MAX`.
    pub seed: u64,
    /// Below the directory for [`ExecutableBackend::prepare_monte_carlo`], and relative to the
    /// workspace.
    pub dir: String,
}

#[derive(Debug, Default)]
pub struct TrialOutcome {
    /// Whether all specifications are met.
    pub passed: bool,
    pub measurements: BTreeMap<String, f64>,
    /// Why it did not pass. Not every reason can be seen in the measurements, such as one that is missing.
    pub failed_specs: Vec<String>,
}

/// Everything a backend needs while preparing a run or running one of its nodes.
pub struct ExecContext {
    pub run_id: String,
    pub project: Arc<ProjectManifest>,
    pub runtime: Arc<dyn ExecutionRuntime>,
    pub cancel: CancellationToken,
    pub(crate) workspace_root: PathBuf,
    pub(crate) node_id: Option<String>,
    /// Set if the run starts in the middle of the flow.
    pub resume: Option<Arc<Resume>>,
    pub(crate) log_tx: mpsc::Sender<LogLine>,
}

impl ExecContext {
    /// Adds a line to the live log of the current node.
    pub async fn log(&self, severity: LogSeverity, text: impl Into<String>) {
        let line = LogLine {
            seq: 0, // Assigned when the line is published.
            timestamp: Utc::now(),
            node_id: self.node_id.clone(),
            severity,
            text: text.into(),
        };
        let _ = self.log_tx.send(line).await;
    }

    /// Path and text of the Verilog sources, as far as they are in the workspace. Others are on the
    /// execution target only.
    pub async fn sources(&self) -> Result<Vec<(String, String)>> {
        let mut files = self.project.source_files.clone();
        files.retain(|file| is_verilog(file) || is_verilog_header(file));
        self.texts(files).await
    }

    /// The headers of the Verilog sources, also those that the project does not list.
    pub async fn headers(&self) -> Result<Vec<String>> {
        let (root, project) = (self.workspace_root.clone(), self.project.clone());
        let mut files = blocking(move || rtl_inputs(&root, &project)).await?;
        files.retain(|file| !is_verilog(file) || !self.project.source_files.contains(file));
        Ok(files)
    }

    /// Path and text of those files that are in the workspace.
    pub async fn texts(&self, files: Vec<String>) -> Result<Vec<(String, String)>> {
        let root = self.workspace_root.clone();
        let read = move || {
            let texts = files.into_iter().filter_map(|file| {
                let bytes = std::fs::read(root.join(&file)).ok()?;
                Some((file, String::from_utf8_lossy(&bytes).into_owned()))
            });
            Ok(texts.collect::<Vec<_>>())
        };
        blocking(read).await
    }

    /// What the hard macros of the project are to its sources, by name.
    pub async fn macro_modules(&self) -> Result<Vec<(String, MacroModule)>> {
        let sources = match self.project.macros.is_empty() {
            true => return Ok(vec![]),
            false => self.sources().await?,
        };
        let (project, root) = (&self.project, &self.workspace_root);
        let tool_root = tool_root(&project.target);
        let runtime = &*self.runtime;
        macro_modules(project, &sources, root, runtime, tool_root, &self.cancel).await
    }

    /// Runs a command in the workspace root, streaming its output to the live log.
    pub async fn exec(
        &self,
        program: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Result<ExecOutput> {
        let req = self.request(program, args, env);
        script_file::exec(&*self.runtime, req, self.log_tx.clone()).await
    }

    /// Like [`Self::exec`], and also returns the line of the output that tells most about a failure: the last
    /// error, or else the last one on stderr. Only that tells whether a tool has failed or could not be
    /// started at all.
    pub async fn exec_with_reason(
        &self,
        program: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Result<(ExecOutput, Option<String>)> {
        let (tx, mut rx) = mpsc::channel::<LogLine>(1024);
        let forward = async {
            let (mut error, mut other) = (None, None);
            while let Some(line) = rx.recv().await {
                let reason = match line.severity {
                    LogSeverity::Error => Some(&mut error),
                    LogSeverity::Stderr => Some(&mut other),
                    _ => None,
                };
                let text = line.text.trim();
                if let Some(reason) = reason.filter(|_| !text.is_empty()) {
                    *reason = Some(text.trim_start_matches("[ERROR]").trim_start().to_string());
                }
                let _ = self.log_tx.send(line).await;
            }
            error.or(other)
        };
        let req = self.request(program, args, env);
        let (output, reason) = tokio::join!(script_file::exec(&*self.runtime, req, tx), forward);
        Ok((output?, reason))
    }

    /// Runs a command and returns its stdout lines instead of logging them.
    pub async fn exec_capture(
        &self,
        program: &str,
        args: Vec<String>,
    ) -> Result<(ExecOutput, Vec<String>)> {
        let (tx, mut rx) = mpsc::channel::<LogLine>(1024);
        let collect = async {
            let mut lines = Vec::new();
            while let Some(line) = rx.recv().await {
                if line.severity != LogSeverity::Stderr {
                    lines.push(line.text);
                }
            }
            lines
        };
        let req = self.request(program, args, BTreeMap::new());
        let (output, lines) = tokio::join!(script_file::exec(&*self.runtime, req, tx), collect);
        Ok((output?, lines))
    }

    /// Makes a result available in the local workspace, under the same relative path. Does
    /// nothing if the flow runs there anyway.
    pub async fn fetch_artifact(&self, relative_path: &str) -> Result<()> {
        let dest = self.workspace_root.join(relative_path);
        tokio::select! {
            result = self.runtime.fetch_artifact_to_local(relative_path, &dest) => result,
            _ = self.cancel.cancelled() => Err(CoreError::Cancelled),
        }
    }

    /// Whether commands run in a copy of the workspace on another computer.
    pub fn is_remote(&self) -> bool {
        matches!(self.project.target, ExecutionTargetConfig::SshRemote { .. })
    }

    /// Deletes results in the local workspace: the directories in `dir` whose names start with `prefix`, and some
    /// files. If the flow runs on a server, these are only the copies that [`Self::fetch_artifact`] has made.
    ///
    /// No command does this, because a container that has just looked at a directory may not see at once what is
    /// written there next. An error does not keep the rest from being deleted.
    pub async fn remove_results(
        &self,
        dir: &str,
        prefix: &'static str,
        files: &'static [&'static str],
    ) -> Result<()> {
        let (root, dir) = (self.workspace_root.clone(), dir.to_string());
        let remove = move || {
            let place = root.join(&dir);
            // There may be none yet.
            let entries = std::fs::read_dir(&place).into_iter().flatten().flatten();
            let is_result = |entry: &std::fs::DirEntry| {
                let name = entry.file_name();
                let is_directory = || entry.file_type().is_ok_and(|kind| kind.is_dir());
                files.iter().any(|file| name == *file)
                    // Links are not followed.
                    || (name.to_string_lossy().starts_with(prefix) && is_directory())
            };
            let (mut is_changed, mut problem) = (false, None);
            for entry in entries.filter(is_result) {
                let path = entry.path();
                let removed = match entry.file_type() {
                    Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
                    _ => std::fs::remove_file(&path),
                };
                is_changed = true;
                if let Err(e) = removed {
                    let name = format!("{dir}/{}", entry.file_name().display());
                    problem.get_or_insert(explain_in_use(&name, Access::Write, e));
                }
            }
            if is_changed {
                files_changed(&root);
            }
            problem.map_or(Ok(()), |e| Err(e.into()))
        };
        blocking(remove).await
    }

    fn request(
        &self,
        program: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> ExecRequest {
        ExecRequest {
            program: program.into(),
            args,
            cwd: ".".into(),
            env,
            node_id: self.node_id.clone(),
            plain_output: false,
            cancel: self.cancel.clone(),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::project;
    use std::path::Path;

    /// A container whose commands would look at the files that are about to change.
    struct NoCommands;

    #[async_trait]
    impl ExecutionRuntime for NoCommands {
        fn kind_name(&self) -> &'static str {
            "docker"
        }
        async fn health_check(&self) -> Result<String> {
            unreachable!()
        }
        async fn exec(&self, req: ExecRequest, _: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
            panic!("a command ran: {req:?}")
        }
        async fn write_text_file(&self, _: &str, _: &str) -> Result<()> {
            unreachable!()
        }
        async fn read_text_file(&self, _: &str) -> Result<String> {
            unreachable!()
        }
        async fn fetch_artifact_to_local(&self, _: &str, _: &Path) -> Result<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn results_are_deleted_without_a_command() {
        let name = format!("openhighway-results-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let run = root.join("run");
        for file in [
            "sim_tt/deck.spice",
            "sim_ss/a/b.raw",
            "mc/sim_tt/deck.spice",
        ] {
            std::fs::create_dir_all(run.join(file).parent().unwrap()).unwrap();
            std::fs::write(run.join(file), "").unwrap();
        }
        for file in ["summary.json", "sim_notes", "testbench.spice"] {
            std::fs::write(run.join(file), "").unwrap();
        }
        std::os::unix::fs::symlink("mc", run.join("sim_link")).unwrap();
        let mut project = project(&[]);
        project.target = ExecutionTargetConfig::Docker {
            image: "auto".into(),
            mounts: vec![],
        };
        let (log_tx, _log) = mpsc::channel(1);
        let ctx = ExecContext {
            run_id: "r".into(),
            project: Arc::new(project),
            runtime: Arc::new(NoCommands),
            cancel: CancellationToken::new(),
            workspace_root: root.clone(),
            node_id: None,
            resume: None,
            log_tx,
        };
        assert!(!ctx.is_remote());
        let remove = || ctx.remove_results("run", "sim_", &["summary.json"]);
        remove().await.unwrap();
        let entries = std::fs::read_dir(&run).unwrap();
        let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        assert_eq!(names, ["mc", "sim_link", "sim_notes", "testbench.spice"]);
        assert!(run.join("mc/sim_tt/deck.spice").is_file());
        // There is nothing left to do, and later not even a directory.
        remove().await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        remove().await.unwrap();
    }
}
