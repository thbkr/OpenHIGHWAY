use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::{
    CoreError, FlowBackend, FlowNode, LogLine, LogSeverity, MonteCarloRequest, PreflightIssue,
    ProjectManifest, Result, RunMetrics,
};
use openhighway_runtime::{DockerImageFamily, ExecOutput, ExecRequest, ExecutionRuntime};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, portable_path, rtl_inputs};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::macro_stubs::{MacroModule, macro_modules};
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
    pub command_hint: Option<&'static str>,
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
    /// Runs once before the first node, e.g. to write the generated tool configuration.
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
}

/// Everything a backend needs while preparing a run or running one of its nodes.
pub struct ExecContext {
    pub run_id: String,
    pub project: Arc<ProjectManifest>,
    pub runtime: Arc<dyn ExecutionRuntime>,
    pub cancel: CancellationToken,
    pub(crate) workspace_root: PathBuf,
    pub(crate) node_id: Option<String>,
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
