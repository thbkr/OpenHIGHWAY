//! RTL and gate-level simulation: compiles a testbench with Icarus Verilog or Verilator unless that
//! was done before, runs it, and finds the waveform it wrote.
//!
//! Each simulation runs in a new directory with links to everything in the workspace. `$readmemh` finds
//! the same files as in the flows, which run in the workspace root, but files that a testbench writes
//! never collide with those of other projects. They are moved to `sim/` of the work directory in the
//! end, unless the simulation is cancelled. What is compiled is kept in `sim-cache/` of the work directory, by a hash of everything
//! it was made from.

use openhighway_core::{
    CoreError, ExecutionTargetConfig, LogLine, LogSeverity, Result, RtlSimRequest, RtlSimResult,
    RtlSimulator, SimBuildProfile, SimMode,
};
use openhighway_rtl::lexer::{is_identifier, tokens, without_comments};
use openhighway_rtl::{gate_level_sources, refuse_filelists, testbench_top};
use openhighway_runtime::agent_protocol::check_relative_path;
use openhighway_runtime::{ExecRequest, ExecutionRuntime, build_runtime};
use openhighway_workspace::{
    Workspace, include_dirs, is_plain_path, is_systemverilog, is_verilog, is_verilog_header,
    work_dir,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{OwnedMutexGuard, mpsc};
use tokio_util::sync::CancellationToken;

use crate::install::{ICARUS_VERILOG, VERILATOR};
use crate::live_log::{LiveLog, Output};
use crate::manager::lock;
use crate::netlist_age;
use crate::pdk;
use crate::run::blocking;
use crate::script::{self, IMAGES};
use crate::script_file;
use crate::testbench_output::is_reported_error;

/// Testbenches without `$finish` never end by themselves.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
/// How much longer the target may take to stop a simulation and to find its waveform.
const GRACE: Duration = Duration::from_secs(60);
/// Same limit for every file that a simulation writes, in blocks of 512 bytes: 2 GiB.
const MAX_FILE_BLOCKS: u32 = 4 * 1024 * 1024;
/// Pause between two batches of output, which limits the rate of events.
const LOG_INTERVAL: Duration = Duration::from_millis(50);
/// Must be changed whenever other things are built from the same sources.
const CACHE_VERSION: &str = "5";

const SCRIPT: &str = include_str!("rtl_sim.sh");
// Its exit codes. Those of the simulation itself are passed on.
const COMPILE_FAILED: i32 = 90;
const FILE_MISSING: i32 = 92;
const NO_SIMULATOR: i32 = 93;
const NO_NETLIST: i32 = 94;
const NO_MODELS: i32 = 95;
/// Only Verilator could be used, and the models of the cells do not work in it.
const NEEDS_SPECIFY: i32 = 96;
/// Exit code of a shell whose command was stopped by `SIGXFSZ`.
const FILE_TOO_LARGE: i32 = 128 + 25;

/// `OPENHIGHWAY_SIM_TIMEOUT` in seconds, for testbenches that take longer than usual.
pub(crate) fn timeout() -> Duration {
    let configured = std::env::var("OPENHIGHWAY_SIM_TIMEOUT").ok();
    let seconds = configured.and_then(|s| s.trim().parse().ok());
    seconds.map_or(DEFAULT_TIMEOUT, Duration::from_secs)
}

/// A checked request.
pub(crate) struct Simulation {
    request: RtlSimRequest,
    workspace_root: PathBuf,
    /// Everything that is needed, including headers, the testbench last.
    files: Vec<String>,
    /// Set if it is part of a regression.
    test: Option<Test>,
}

/// A simulation that is part of a regression. Others may run at the same time, so it runs in a
/// directory of its own.
pub(crate) struct Test {
    /// From 1.
    pub(crate) index: u32,
    /// Where its results are kept, relative to the workspace.
    pub(crate) dir: String,
    pub(crate) coverage: bool,
    pub(crate) max_parallel: usize,
    pub(crate) builds: Arc<Builds>,
}

/// Tests that differ only in their plusargs use the same program, which only one of them builds.
#[derive(Default)]
pub(crate) struct Builds(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl Builds {
    /// Waits until nobody else builds the same program.
    async fn claim(&self, key: &str) -> OwnedMutexGuard<()> {
        let lock = Arc::clone(lock(&self.0).entry(key.into()).or_default());
        lock.lock_owned().await
    }
}

/// How a simulation has ended.
pub(crate) struct Outcome {
    pub(crate) result: RtlSimResult,
    /// The first message of `$error` or `$fatal`. Icarus Verilog goes on after an error, and ends
    /// without a failure.
    pub(crate) reported: Option<String>,
    /// A value in the output that has unknown bits.
    unknown: Option<String>,
    /// File with the coverage of a test.
    pub(crate) coverage: Option<String>,
}

/// What a simulation has printed, apart from its output.
#[derive(Default)]
struct Report {
    /// Whether the script was started. Containers and login scripts print something before.
    stdout_began: bool,
    stderr_began: bool,
    /// The last line before that.
    before: Option<String>,
    simulator: Option<String>,
    cached: bool,
    /// Whether the exit code is that of the simulation.
    running: bool,
    timed_out: bool,
    missing: Option<String>,
    /// The netlist that was chosen, and its age in seconds.
    netlist: Option<(String, Option<u64>)>,
    /// A cell of the netlist, if there are no models.
    cell: Option<String>,
    waveform: Option<String>,
    coverage: Option<String>,
    /// The first message of a compiler that is an error.
    error: Option<String>,
    /// The first message of `$error` or `$fatal`.
    reported: Option<String>,
    /// The first value of the simulation that has unknown bits.
    unknown: Option<String>,
    /// Given back as soon as the program is built.
    build: Option<OwnedMutexGuard<()>>,
}

/// Nothing that separates arguments or that a shell replaces.
fn is_plusarg(argument: &str) -> bool {
    argument.len() > 1
        && argument.starts_with('+')
        && !argument
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "$;\\'\"`*?[](){}|&<>!#~^".contains(c))
}

/// Everything that a simulation is about to use as RTL, where no filelists are allowed.
fn rtl_files(request: &RtlSimRequest) -> Vec<String> {
    let own = match request.sim_mode {
        // Also if others were chosen instead: the desktop app and regressions use what `inspect_testbenches`
        // recommends, which never has the lists, so nothing would tell that their files are left out.
        SimMode::Rtl => &request.project.source_files[..],
        // The netlist stands in for them.
        SimMode::PostSynth | SimMode::PostPnr => &[],
    };
    let files = own
        .iter()
        .chain(request.source_files_override.iter().flatten())
        .chain(&request.extra_sources)
        .chain([&request.testbench_file]);
    files.cloned().collect()
}

impl Simulation {
    /// Reads what is in filelists to explain why they cannot be used, so it blocks.
    pub(crate) fn new(request: RtlSimRequest, workspace_root: PathBuf) -> Result<Self> {
        let testbench = &request.testbench_file;
        let given = || std::iter::once(testbench).chain(&request.extra_sources);
        let workspace = Workspace::open(&workspace_root)?;
        // The files of the project itself may be anywhere, e.g. in a PDK.
        for file in given() {
            workspace.relative_path(file)?;
        }
        refuse_filelists(&workspace, &request.project, &rtl_files(&request))?;
        if !is_verilog(testbench) {
            return Err(CoreError::Config(format!(
                "'{testbench}' is not a Verilog or SystemVerilog file"
            )));
        }
        if let Some(top) = request.top_module.as_deref().map(str::trim)
            && !top.is_empty()
            && !is_identifier(top)
        {
            return Err(CoreError::Config(format!("invalid top module '{top}'")));
        }
        if let Some(wrong) = request.plusargs.iter().find(|arg| !is_plusarg(arg)) {
            return Err(CoreError::Config(format!(
                "invalid plusarg '{wrong}': it must start with '+', and have no spaces and special characters"
            )));
        }
        // Constraints and other files of the flow are of no use here.
        let design = match &request.source_files_override {
            // Also if there are none, for testbenches that need nothing else.
            Some(files) => files,
            None => &request.project.source_files,
        };
        let design = design
            .iter()
            .filter(|f| is_verilog(f) || is_verilog_header(f));
        let mut files: Vec<String> = Vec::new();
        for file in design.chain(&request.extra_sources) {
            if !is_plain_path(file) || file.is_empty() {
                return Err(CoreError::Config(format!(
                    "'{file}' cannot be used: the tools do not support spaces and special characters in paths"
                )));
            }
            if file != testbench && !files.contains(file) {
                files.push(file.clone());
            }
        }
        if !is_plain_path(testbench) {
            return Err(CoreError::Config(format!("invalid path '{testbench}'")));
        }
        files.push(testbench.clone());

        for file in given() {
            match workspace.locate(file) {
                // The project may live on the server only. It is searched there later.
                Err(CoreError::NotFound(_))
                    if matches!(
                        request.project.target,
                        ExecutionTargetConfig::SshRemote { .. }
                    ) => {}
                located => drop(located?),
            }
        }
        Ok(Self {
            files,
            request,
            workspace_root,
            test: None,
        })
    }

    /// Makes it a part of a regression.
    pub(crate) fn as_test(self, test: Test) -> Self {
        Self {
            test: Some(test),
            ..self
        }
    }

    /// Only the RTL has lines to cover.
    fn collects_coverage(&self) -> bool {
        self.request.sim_mode == SimMode::Rtl && self.test.as_ref().is_some_and(|t| t.coverage)
    }

    pub(crate) fn request(&self) -> &RtlSimRequest {
        &self.request
    }

    /// Runs the simulation. Everything that goes wrong on the target is part of the result, and so
    /// is a cancellation.
    pub(crate) async fn run(
        &self,
        cancel: &CancellationToken,
        timeout: Duration,
        log: &mut LiveLog,
    ) -> Result<Outcome> {
        let start = Instant::now();
        let result = RtlSimResult {
            succeeded: false,
            simulator_used: match self.request.simulator {
                RtlSimulator::Verilator => "verilator",
                _ => "iverilog",
            }
            .into(),
            duration_ms: 0,
            waveform_path: None,
            stdout: String::new(),
            stderr: String::new(),
            error: None,
            cache_hit: false,
            sim_mode_used: self.request.sim_mode,
            stale_netlist: false,
            warnings: Vec::new(),
        };
        let mut outcome = Outcome {
            result,
            reported: None,
            unknown: None,
            coverage: None,
        };
        let attempt = self.attempt(cancel, timeout, &mut outcome, log).await;
        let result = &mut outcome.result;
        match attempt {
            Ok(()) => result.succeeded = true,
            Err(CoreError::Cancelled) => {
                self.remove_partial_results().await;
                result.error = Some("the simulation was cancelled".into());
            }
            // Mistakes in the request, as opposed to problems of the target.
            Err(e @ (CoreError::Config(_) | CoreError::NotFound(_))) => {
                log.end(LogSeverity::Error, e.to_string()).await;
                return Err(e);
            }
            Err(e) => {
                result.error = Some(e.to_string().replace("runtime execution error: ", ""));
            }
        }
        if !cancel.is_cancelled()
            && let Some(line) = &outcome.reported
        {
            // The simulator itself may be satisfied.
            result.succeeded = false;
            result.error = Some(match &result.error {
                None => format!("the testbench reported an error: {line}"),
                Some(error) => format!("{error}: {line}"),
            });
        }
        // Verilator has no unknown values.
        if !cancel.is_cancelled()
            && result.sim_mode_used != SimMode::Rtl
            && let (Some(error), Some(value)) = (&mut result.error, &outcome.unknown)
        {
            *error = format!("{}. {}", error.trim_end_matches('.'), unknown_hint(value));
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        match &result.error {
            None => {
                let text = format!("simulation finished after {} ms", result.duration_ms);
                log.end(LogSeverity::Info, text).await;
            }
            Some(error) => log.end(LogSeverity::Error, error.clone()).await,
        }
        Ok(outcome)
    }

    /// The waveform of a simulation that was stopped is incomplete. Its script removes it as well,
    /// unless it was killed.
    async fn remove_partial_results(&self) {
        let is_remote = matches!(
            self.request.project.target,
            ExecutionTargetConfig::SshRemote { .. }
        );
        if self.test.is_none() && !is_remote {
            let dir = format!("{}/sim/run", work_dir(&self.request.project.id));
            let _ = tokio::fs::remove_dir_all(self.workspace_root.join(dir)).await;
        }
    }

    async fn attempt(
        &self,
        cancel: &CancellationToken,
        timeout: Duration,
        outcome: &mut Outcome,
        log: &mut LiveLog,
    ) -> Result<()> {
        let mut first_problem = None;
        for target in script::targets(&self.request.project.target) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), IMAGES);
            match self
                .simulate(&*runtime, cancel, timeout, outcome, log)
                .await?
            {
                Ok(()) => return Ok(()),
                Err(problem) => drop(first_problem.get_or_insert(problem)),
            }
        }
        Err(first_problem.unwrap_or(CoreError::Cancelled))
    }

    /// The inner error is a problem that another target may not have.
    async fn simulate(
        &self,
        runtime: &dyn ExecutionRuntime,
        cancel: &CancellationToken,
        timeout: Duration,
        outcome: &mut Outcome,
        log: &mut LiveLog,
    ) -> Result<Result<()>> {
        let testbench = self.testbench(runtime).await?;
        let plan = self.plan(&testbench)?;
        if let Err(e) = runtime.sync_inputs(&plan.files).await {
            return match e {
                CoreError::Cancelled | CoreError::NotFound(_) => Err(e),
                e => Ok(Err(e)),
            };
        }

        // Unknown to testbenches, which may print anything.
        let mark = format!("openhighway-{}:", crate::manager::new_id("mark"));
        let mut env = plan.env;
        env.insert("SIM_MARK".into(), mark.clone());
        env.insert("SIM_TIMEOUT".into(), timeout.as_secs().max(1).to_string());
        let stop = cancel.child_token();
        let request = ExecRequest {
            program: "sh".into(),
            args: ["-c", SCRIPT, "openhighway-sim"]
                .into_iter()
                .map(String::from)
                .chain(plan.dump_dirs)
                .chain(plan.sources)
                .collect(),
            cwd: ".".into(),
            env,
            node_id: None,
            plain_output: true,
            cancel: stop.clone(),
        };

        let mut report = Report::default();
        if let Some(test) = &self.test {
            tokio::select! {
                build = test.builds.claim(&plan.build) => report.build = Some(build),
                _ = cancel.cancelled() => return Err(CoreError::Cancelled),
            }
        }
        let (tx, rx) = mpsc::channel::<LogLine>(4096);
        let finished = {
            let run = async {
                let record = record(rx, &mark, &mut report, &mut outcome.result, log);
                tokio::join!(script_file::exec(runtime, request, tx), record).0
            };
            tokio::pin!(run);
            // The script limits the simulation itself. This is for compilers that hang.
            tokio::select! {
                finished = &mut run => Some(finished),
                _ = tokio::time::sleep(timeout * 2 + GRACE) => {
                    stop.cancel();
                    match run.await {
                        Err(CoreError::Cancelled) if !cancel.is_cancelled() => None,
                        finished => Some(finished),
                    }
                }
            }
        };
        report.build = None;
        if let Some(simulator) = report.simulator.take() {
            outcome.result.simulator_used = simulator;
        }
        outcome.result.cache_hit = report.cached;
        outcome.reported = report.reported.take();
        outcome.unknown = report.unknown.take();
        // Also if it has failed, since that may be the reason.
        let checked = match report.netlist.take() {
            Some((netlist, age)) => self.stale_netlist(netlist, age).await,
            None => Ok(None),
        };
        outcome.result.stale_netlist = matches!(checked, Ok(Some(_)));
        let warning = checked.unwrap_or_else(|e| {
            Some(format!(
                "It is not known whether the netlist was made from the current RTL: {e}"
            ))
        });
        outcome.result.warnings = warning.into_iter().collect();
        let warnings = outcome.result.warnings.iter();
        let warnings = warnings.map(|text| (LogSeverity::Warning, text.clone()));
        log.add(warnings.collect()).await;
        let code = match finished {
            Some(Ok(output)) => output.exit_code,
            Some(Err(CoreError::Cancelled)) => return Err(CoreError::Cancelled),
            // For example, there is no such image.
            Some(Err(e)) => return Ok(Err(e)),
            None => {
                return Err(CoreError::Runtime(format!(
                    "the simulation was stopped because compiling and running it took longer than {} seconds",
                    (timeout * 2 + GRACE).as_secs()
                )));
            }
        };

        let files = [
            (report.waveform.take(), &mut outcome.result.waveform_path),
            (report.coverage.take(), &mut outcome.coverage),
        ];
        for (path, kept) in files {
            let Some(path) = path else { continue };
            let path = path.trim_start_matches("./").to_string();
            check_relative_path(&path)?;
            let local = self.workspace_root.join(&path);
            runtime.fetch_artifact_to_local(&path, &local).await?;
            *kept = Some(path);
        }
        if !report.stdout_began {
            let before = report.before.map(|line| format!(": {line}"));
            return Ok(Err(CoreError::Runtime(format!(
                "the simulation could not be started (exit code {code}){}",
                before.unwrap_or_default()
            ))));
        }
        if report.timed_out {
            return Err(CoreError::Runtime(format!(
                "the simulation was stopped after {} seconds. Does the testbench call $finish?",
                timeout.as_secs()
            )));
        }
        let problem = match code {
            0 => return Ok(Ok(())),
            FILE_TOO_LARGE => {
                "the simulation was stopped because it wrote more than 2 GiB into a file. Does the testbench call $finish?".into()
            }
            code if report.running => format!("the simulation failed with exit code {code}"),
            FILE_MISSING => {
                let file = report.missing.unwrap_or_default();
                return Err(CoreError::NotFound(format!("source file '{file}'")));
            }
            NO_SIMULATOR => {
                return Ok(Err(self.no_simulator()));
            }
            NO_NETLIST => self.no_netlist(),
            NO_MODELS => {
                let pdk = &self.request.project.pdk;
                return Ok(Err(no_models(pdk, report.cell.as_deref())));
            }
            NEEDS_SPECIFY => return Ok(Err(self.needs_specify(report.cell.as_deref()))),
            COMPILE_FAILED => {
                let message = report.error.unwrap_or_default();
                let hint = if self.request.sim_mode != SimMode::Rtl
                    && message.to_ascii_lowercase().contains("parameter")
                {
                    " (parameters are fixed in a netlist, so the testbench must not set them)"
                } else {
                    ""
                };
                match message.as_str() {
                    "" => "the sources cannot be compiled".into(),
                    message => format!("the sources cannot be compiled: {message}{hint}"),
                }
            }
            code => format!("the simulation could not be started (exit code {code})"),
        };
        Err(CoreError::Runtime(problem))
    }

    /// The warning about a netlist that is older than the RTL.
    async fn stale_netlist(&self, netlist: String, age: Option<u64>) -> Result<Option<String>> {
        let RtlSimRequest {
            project,
            testbench_file,
            extra_sources,
            ..
        } = self.request.clone();
        let root = self.workspace_root.clone();
        blocking(move || {
            let is_remote = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
            let local = root.join(&netlist).metadata().and_then(|m| m.modified());
            let made = match local {
                Ok(time) if !is_remote => Some(time),
                // The clock of the server may show another time.
                _ => age.and_then(|age| SystemTime::now().checked_sub(Duration::from_secs(age))),
            };
            let Some(made) = made else {
                return Ok(None);
            };
            let others: Vec<&String> = extra_sources.iter().chain([&testbench_file]).collect();
            netlist_age::warning(&root, &project, &netlist, made, &others)
        })
        .await
    }

    fn no_simulator(&self) -> CoreError {
        let (wanted, tool, install) = match self.request.simulator {
            RtlSimulator::Iverilog => ("Icarus Verilog was", ICARUS_VERILOG, "Install it"),
            RtlSimulator::Verilator => ("Verilator was", VERILATOR, "Install it"),
            RtlSimulator::Auto => (
                "Icarus Verilog and Verilator were",
                ICARUS_VERILOG,
                "Install one of them",
            ),
        };
        let advice = tool.advice(&self.request.project.target, install);
        CoreError::Runtime(format!(
            "{wanted} not found on the execution target. {advice}."
        ))
    }

    fn needs_specify(&self, cell: Option<&str>) -> CoreError {
        let cell = cell.unwrap_or("the flip-flops");
        let advice = match self.request.simulator {
            RtlSimulator::Auto => ICARUS_VERILOG.advice(
                &self.request.project.target,
                "Install Icarus Verilog on the execution target",
            ),
            _ => "Choose Icarus Verilog (`iverilog`) for this simulation".into(),
        };
        CoreError::Runtime(format!(
            "Verilator cannot simulate netlists of '{}': the model of {cell} takes its clock and data from a `specify` block, which Verilator ignores, so that no register would ever change. {advice}.",
            self.request.project.pdk.trim()
        ))
    }

    fn no_netlist(&self) -> String {
        let top = &self.request.project.top_module;
        match self.request.sim_mode {
            SimMode::PostPnr => format!(
                "there is no netlist of '{top}' after place and route yet. Run the flow to its last step first, so that it writes 6_final.v"
            ),
            _ => format!(
                "there is no synthesized netlist of '{top}' yet. Run the flow at least up to synthesis first, so that it writes 1_2_yosys.v"
            ),
        }
    }

    /// The testbench as it is in the workspace, or on the server if it is only there.
    async fn testbench(&self, runtime: &dyn ExecutionRuntime) -> Result<String> {
        let path = &self.request.testbench_file;
        match std::fs::read(self.workspace_root.join(path)) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(_) => runtime.read_text_file(path).await,
        }
    }

    /// What the script needs to know.
    fn plan(&self, testbench: &str) -> Result<Plan> {
        let request = &self.request;
        let project = &request.project;
        let code = without_comments(testbench);
        let top = match request.top_module.as_deref().map(str::trim) {
            Some(top) if !top.is_empty() => top.to_string(),
            _ => testbench_top(&code).ok_or_else(|| {
                CoreError::Config(format!(
                    "'{}' has no module to simulate",
                    request.testbench_file
                ))
            })?,
        };
        // None if a file is on the server only. The script compares files as well.
        let contents: Vec<Option<Vec<u8>>> = self
            .files
            .iter()
            .map(|file| std::fs::read(self.workspace_root.join(file)).ok())
            .collect();
        let is_gate_level = request.sim_mode != SimMode::Rtl;
        let files = if is_gate_level {
            self.gate_level_files(&contents)?
        } else {
            self.files.clone()
        };
        let mut includes: Vec<String> = Vec::new();
        let rtl = self.files.iter();
        let rtl = rtl.filter(|file| is_verilog_header(file) || is_verilog(file));
        let parents = rtl.map(|file| file.rsplit_once('/').map_or(".", |(parent, _)| parent));
        let around = include_dirs(&self.files);
        for dir in parents.chain(around.iter().map(String::as_str)) {
            let option = format!("-I{dir}");
            if !includes.contains(&option) {
                includes.push(option);
            }
        }

        let simulators = match request.simulator {
            // The only one that collects it.
            RtlSimulator::Auto if self.collects_coverage() => "verilator5 iverilog verilator",
            // The models of some PDKs behave differently in Verilator.
            RtlSimulator::Auto if is_gate_level => "iverilog verilator5",
            // Icarus Verilog knows only a part of SystemVerilog.
            RtlSimulator::Auto
                if self.files.iter().any(|f| is_systemverilog(f)) || uses_systemverilog(&code) =>
            {
                "verilator5 iverilog verilator"
            }
            // Compiles in an instant, unlike Verilator.
            RtlSimulator::Auto => "iverilog verilator",
            RtlSimulator::Iverilog => "iverilog",
            RtlSimulator::Verilator => "verilator",
        };
        let mode = match request.sim_mode {
            SimMode::Rtl => "rtl",
            SimMode::PostSynth => "post_synth",
            SimMode::PostPnr => "post_pnr",
        };
        let profile = match request.build_profile {
            SimBuildProfile::FastDebug => "fast_debug",
            SimBuildProfile::FastRun => "fast_run",
        };
        let format = if writes_fst(&code) { "fst" } else { "vcd" };
        let pdk = project.pdk.trim();

        // Not the plusargs, which are only for running it.
        let key = |simulator: &str| -> Result<String> {
            let mut hasher = Sha256::new();
            let mut add = |part: &[u8]| {
                hasher.update((part.len() as u64).to_le_bytes());
                hasher.update(part);
            };
            let target = serde_json::to_string(&project.target)?;
            let design = if is_gate_level {
                [project.top_module.as_str(), pdk]
            } else {
                ["", ""]
            };
            let settings = [
                CACHE_VERSION,
                simulator,
                mode,
                profile,
                &top,
                format,
                &target,
                if self.collects_coverage() {
                    "coverage"
                } else {
                    ""
                },
            ];
            settings
                .iter()
                .chain(&design)
                .for_each(|part| add(part.as_bytes()));
            for (file, content) in self.files.iter().zip(&contents) {
                if files.contains(file) {
                    add(file.as_bytes());
                    add(content.as_deref().unwrap_or(b"unknown"));
                }
            }
            Ok(format!("{:x}", hasher.finalize()))
        };
        let (sources, headers): (Vec<String>, Vec<String>) =
            files.iter().cloned().partition(|f| is_verilog(f));
        let dump_dirs: Vec<String> = dump_dirs(&code).into_iter().map(String::from).collect();
        let plusargs = request.plusargs.join(" ");
        let build = key("verilator")?;
        let flag = |value: bool| if value { "1" } else { "0" };
        let env = [
            ("SIM_TOOLS", script::tool_root(&project.target)),
            ("SIM_WORK", &work_dir(&project.id)),
            ("SIM_SIMULATORS", simulators),
            (
                "SIM_FALLBACK",
                flag(
                    request.simulator == RtlSimulator::Auto
                        && (is_gate_level || self.collects_coverage()),
                ),
            ),
            ("SIM_KEY_IVERILOG", &key("iverilog")?),
            ("SIM_KEY_VERILATOR", &build),
            ("SIM_CLEAN", flag(request.clean_build)),
            ("SIM_MODE", mode),
            ("SIM_PROFILE", profile),
            ("SIM_TOP", &top),
            ("SIM_DESIGN", project.top_module.trim()),
            ("SIM_PDK", pdk::foundry_name(pdk).unwrap_or(pdk)),
            ("SIM_PLATFORM", pdk),
            ("SIM_HEADERS", &headers.join(" ")),
            ("SIM_INCLUDES", &includes.join(" ")),
            ("SIM_FORMAT", format),
            ("SIM_PLUSARGS", &plusargs),
            ("SIM_FILE_LIMIT", &MAX_FILE_BLOCKS.to_string()),
            ("SIM_DIRS", &dump_dirs.len().to_string()),
        ];
        let env = env.map(|(name, value)| (name.to_string(), value.to_string()));
        let mut env = BTreeMap::from(env);
        if let Some(test) = &self.test {
            let own = [
                ("SIM_TEST", test.index.to_string()),
                ("SIM_RESULTS", test.dir.clone()),
                ("SIM_COVERAGE", flag(self.collects_coverage()).into()),
                ("SIM_PARALLEL", test.max_parallel.to_string()),
            ];
            env.extend(own.map(|(name, value)| (name.to_string(), value)));
        }
        Ok(Plan {
            env,
            build,
            files,
            sources,
            dump_dirs,
        })
    }

    /// What is compiled in addition to the netlist: no design, but everything the testbench needs.
    fn gate_level_files(&self, contents: &[Option<Vec<u8>>]) -> Result<Vec<String>> {
        let top = self.request.project.top_module.trim();
        if !is_identifier(top) {
            return Err(CoreError::Config(format!(
                "the netlist cannot be found, because '{top}' is not a valid top module of the design"
            )));
        }
        let given = |file: &String| {
            *file == self.request.testbench_file || self.request.extra_sources.contains(file)
        };
        let files: Option<Vec<(String, String)>> = self
            .files
            .iter()
            .zip(contents)
            .map(|(file, content)| {
                let text = String::from_utf8_lossy(content.as_ref()?).into_owned();
                Some((file.clone(), text))
            })
            .collect();
        let Some(files) = files else {
            // Files that are on the server only can be told apart by their names at most.
            let is_package = |file: &String| {
                let stem = file
                    .rsplit_once('.')
                    .map_or(file.as_str(), |(stem, _)| stem);
                is_verilog_header(file) || stem.to_ascii_lowercase().ends_with("_pkg")
            };
            let kept = self.files.iter().filter(|f| given(f) || is_package(f));
            return Ok(kept.cloned().collect());
        };
        let kept: Vec<String> = self.files.iter().filter(|f| given(f)).cloned().collect();
        gate_level_sources(&files, &kept, top).ok_or_else(|| {
            CoreError::Runtime(format!(
                "'{}' does not use the module '{top}', but only the netlist of that one can be simulated. Choose a testbench of '{top}', or simulate the RTL",
                self.request.testbench_file
            ))
        })
    }
}

/// Input of the script.
struct Plan {
    env: BTreeMap<String, String>,
    /// The same for everything that is compiled in the same way.
    build: String,
    /// All files that are needed.
    files: Vec<String>,
    /// Those to compile.
    sources: Vec<String>,
    dump_dirs: Vec<String>,
}

fn no_models(pdk: &str, cell: Option<&str>) -> CoreError {
    let pdk = pdk.trim();
    let name = pdk.to_ascii_lowercase();
    let is_in_image = match pdk::foundry_name(pdk) {
        // The library sky130_fd_sc_hs is not there.
        Some("sky130A") => name != "sky130hs",
        Some("sky130B") => false,
        Some(_) => true,
        None => name == "asap7",
    };
    let advice = if is_in_image {
        "Install the PDK there and set PDK_ROOT, or use the Docker image hpretl/iic-osic-tools, which has those of sky130hd, gf180, ihp-sg13g2 and asap7.".to_string()
    } else {
        let library = match name.as_str() {
            "nangate45" => "Nangate45".to_string(),
            _ => format!("'{pdk}'"),
        };
        format!(
            "Neither of the Docker images openroad/orfs and hpretl/iic-osic-tools has gate-level models of {library}. Simulate the RTL instead, or use an execution target with an installation of ORFS whose directory flow/platforms/{pdk}/verilog has the models of the vendor."
        )
    };
    let cell = cell.map(|cell| format!(" such as {cell}"));
    CoreError::Runtime(format!(
        "no Verilog models of the standard cells{} were found on the execution target (searched: PDK_ROOT, /foss/pdks, ORFS platforms). {advice}",
        cell.unwrap_or_default()
    ))
}

impl Report {
    /// Takes a line that the script marked.
    fn add(&mut self, mark: &str, is_stdout: bool) {
        let (name, value) = mark.split_once(':').unwrap_or((mark, ""));
        match name {
            "begin" if is_stdout => self.stdout_began = true,
            "begin" => self.stderr_began = true,
            "simulator" => self.simulator = Some(value.into()),
            "cached" => self.cached = true,
            "running" => {
                self.running = true;
                self.build = None;
            }
            "timeout" => self.timed_out = true,
            "missing" => drop(self.missing.get_or_insert(value.into())),
            "netlist" => {
                let (age, path) = value.split_once(':').unwrap_or(("", value));
                self.netlist = Some((path.trim_start_matches("./").into(), age.parse().ok()));
            }
            "cell" => self.cell = Some(value.into()).filter(|cell: &String| !cell.is_empty()),
            "waveform" => self.waveform = Some(value.into()),
            "coverage" => self.coverage = Some(value.into()),
            _ => {}
        }
    }
}

/// Sorts what the script prints into the report, the output that is returned, and the log.
async fn record(
    mut rx: mpsc::Receiver<LogLine>,
    mark: &str,
    report: &mut Report,
    result: &mut RtlSimResult,
    log: &mut LiveLog,
) {
    let (mut stdout, mut stderr) = (Output::default(), Output::default());
    let mut batch = Vec::new();
    while rx.recv_many(&mut batch, 4096).await > 0 {
        let mut lines = Vec::new();
        for line in batch.drain(..) {
            let is_stdout = line.severity != LogSeverity::Stderr;
            // The last line of a simulation may have no end.
            let (text, marked) = match line.text.split_once(mark) {
                Some((text, marked)) => (text, Some(marked)),
                None => (line.text.as_str(), None),
            };
            let began = if is_stdout {
                report.stdout_began
            } else {
                report.stderr_began
            };
            if !began {
                if !text.trim().is_empty() {
                    report.before = Some(text.trim().into());
                }
            } else if marked.is_none() || !text.is_empty() {
                let output = if is_stdout { &mut stdout } else { &mut stderr };
                output.add(text);
                if report.error.is_none() && text.to_ascii_lowercase().contains("error") {
                    report.error = Some(text.trim().into());
                }
                if report.running && report.reported.is_none() && is_reported_error(text) {
                    report.reported = Some(text.trim().into());
                }
                if report.running && report.unknown.is_none() {
                    report.unknown = unknown_value(text).map(String::from);
                }
                lines.push((line.severity, text.to_string()));
            }
            if let Some(marked) = marked {
                report.add(marked, is_stdout);
                let note = match marked.split_once(':') {
                    Some(("simulator", simulator)) => simulator.to_string(),
                    Some(("cached", _)) => {
                        "nothing has changed, so it is not compiled again".into()
                    }
                    _ => continue,
                };
                lines.push((LogSeverity::Info, note));
            }
        }
        // Whoever cancels it gets what there is.
        log.add(lines).await;
        tokio::time::sleep(LOG_INTERVAL).await;
    }
    (result.stdout, result.stderr) = (stdout.text(), stderr.text());
}

/// A value in the output of a testbench that has unknown bits, such as `X045e3da`, `4'b1x0x` or `xx`.
/// Short ones may be names as well, so that something in front of them has to tell that they are not.
fn unknown_value(line: &str) -> Option<&str> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut rest = line;
    loop {
        let start = rest.find(is_part)?;
        let word = &rest[start..];
        let end = word.find(|c| !is_part(c)).unwrap_or(word.len());
        let (word, after) = word.split_at(end);
        let before = line[..line.len() - after.len() - end].trim_end();
        rest = after;
        // `4'b1x0x` ends here with `b1x0x`.
        let based = before.ends_with('\'').then(|| word.get(1..)).flatten();
        let digits = based.unwrap_or(word);
        let is_digit = |c: char| c.is_ascii_hexdigit() || "xXzZ_".contains(c);
        if !digits.contains(['x', 'X']) || !digits.chars().all(is_digit) {
            continue;
        }
        let is_hexadecimal = digits
            .strip_prefix("0x")
            .or(digits.strip_prefix("0X"))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_hexdigit()));
        let is_word = !digits.contains(|c: char| c.is_ascii_digit())
            && digits.contains(|c: char| c.is_ascii_hexdigit());
        // Such as `16x8`, but not the binary `01x0`.
        let is_size = digits.split_once('x').is_some_and(|(a, b)| {
            [a, b].iter().all(|n| n.parse::<u32>().is_ok())
                && digits.contains(['2', '3', '4', '5', '6', '7', '8', '9'])
        });
        let is_name = after.trim_start().starts_with(['=', ':', '[', '(', '.']);
        if based.is_none() && (is_hexadecimal || is_word || is_size || is_name) {
            continue;
        }
        let introduced = ["got", "is", "was", "read", "value", "actual"];
        let last = before.rsplit(|c| !is_part(c)).next().unwrap_or_default();
        let is_introduced = before.ends_with(['=', ':', ',', '(', '<', '>'])
            || introduced.contains(&last.to_ascii_lowercase().as_str());
        if based.is_some() || digits.len() >= 4 || is_introduced {
            return Some(word);
        }
    }
}

fn unknown_hint(value: &str) -> String {
    format!(
        "The output has unknown bits ('{value}'), which may not be an error of the design: in the simulation of a netlist, registers without a reset, such as those of a memory, are X until they are written, and every comparison with X fails, while a chip has some value there. Look for the first X in the waveform, simulate the RTL for comparison, and let the testbench write each register or address before it is read, or give it a reset"
    )
}

/// Whether the file given to `$dumpfile` is an FST file.
fn writes_fst(code: &str) -> bool {
    let calls = code.split("$dumpfile").skip(1);
    let names = calls.filter_map(|call| call.split('"').nth(1));
    names.into_iter().any(|name| name.ends_with(".fst"))
}

/// Directories of the files given to `$dumpfile`. The simulators do not create them. Paths outside
/// of the workspace are left alone, and so are those that are put together at run time.
fn dump_dirs(code: &str) -> Vec<&str> {
    let mut dirs = Vec::new();
    for call in code.split("$dumpfile").skip(1) {
        let path = call.trim_start().strip_prefix('(').map(str::trim_start);
        let path = path.and_then(|call| call.strip_prefix('"')?.split_once('"'));
        let Some((path, rest)) = path else { continue };
        let Some((dir, _)) = path.rsplit_once('/') else {
            continue;
        };
        if rest.trim_start().starts_with(')')
            && !path.starts_with('/')
            && !path.contains(['\\', ':', '\n'])
            && !dir.split('/').any(|part| part == "..")
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    dirs
}

/// Whether a testbench has packages or concurrent assertions, whatever its file is called.
fn uses_systemverilog(code: &str) -> bool {
    let tokens = tokens(code);
    let is_assertion = |pair: &[&str]| pair == ["assert", "property"];
    tokens.iter().any(|t| ["package", "import"].contains(t)) || tokens.windows(2).any(is_assertion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_testbench_module() {
        let top = |code: &str| testbench_top(&without_comments(code));
        let simple = "// module fake;\n`timescale 1ns/1ps\nmodule tb; dut u_dut(); endmodule";
        assert_eq!(top(simple).as_deref(), Some("tb"));
        let several = "module dut(input a); endmodule : dut\n\
            module model #(parameter W = 8) (input [W-1:0] x); endmodule\n\
            /* module other; endmodule */\n\
            module automatic counter_test(); dut d(1'b0); model #(4) m(4'd0); initial $dumpvars(0, counter_test); endmodule";
        assert_eq!(top(several).as_deref(), Some("counter_test"));
        assert_eq!(
            top("module a; endmodule module b_tb; endmodule module c; endmodule").as_deref(),
            Some("b_tb")
        );
        assert_eq!(top("package p; endpackage"), None);
        assert_eq!(top("module"), None);
    }

    #[test]
    fn sources_can_be_replaced_for_a_simulation() {
        let root = std::env::temp_dir().join(format!("openhighway-sim-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for file in ["tb.v", "helper.v"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let files = |sources: Option<&[&str]>| {
            let request = serde_json::json!({
                "project": {
                    "id": "p", "name": "p", "domain": "digital", "pdk": "x", "backend_id": "orfs",
                    "top_module": "a", "source_files": ["stub.v", "a.v", "a.sdc"], "macros": [],
                    "target": {"kind": "local"}, "config": {},
                    "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
                },
                "testbench_file": "tb.v",
                "simulator": "auto",
                "extra_sources": ["helper.v"],
                "source_files_override": sources,
            });
            let request = serde_json::from_value(request).unwrap();
            Simulation::new(request, root.clone()).unwrap().files
        };
        assert_eq!(files(None), ["stub.v", "a.v", "helper.v", "tb.v"]);
        let chosen = ["p_pkg.sv", "a.v", "helper.v", "tb.v", "a.v"];
        assert_eq!(
            files(Some(&chosen)),
            ["p_pkg.sv", "a.v", "helper.v", "tb.v"]
        );
        // The testbench needs nothing else.
        assert_eq!(files(Some(&[])), ["helper.v", "tb.v"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn plusargs_are_plain() {
        for valid in ["+DUMP_VCD", "+N_CYCLES=1000", "+f=a/b-1.hex", "+t=1:2,3%"] {
            assert!(is_plusarg(valid), "{valid}");
        }
        for wrong in [
            "", "+", "DUMP", "-v", " +A", "+A B", "+A\n", "+A;id", "+A=$(id)", "+A=`id`", "+A|id",
            "+A&", "+A>x", "+A=*", "+A='x'", "+A=\"x\"", "+A\\", "+[a]", "+A\0",
        ] {
            assert!(!is_plusarg(wrong), "{wrong}");
        }
    }

    #[test]
    fn finds_directories_of_dumps() {
        let code = without_comments(
            "// $dumpfile(\"no/a.vcd\");\n\
             initial $dumpfile(\"results/xcelium/a.vcd\");\n\
             initial $dumpfile (\n  // where it goes\n  \"my waves/b.vcd\"\n);\n\
             initial $dumpfile(\"results/xcelium/c.fst\");\n\
             initial $dumpfile(\"plain.vcd\");\n\
             initial $dumpfile(\"/tmp/x/d.vcd\");\n\
             initial $dumpfile(\"../x/e.vcd\");\n\
             initial $dumpfile(\"a/../../x/f.vcd\");\n\
             initial $dumpfile({\"x/\", name});\n\
             initial $dumpfile(name); initial $dumpfile(\"unfinished/",
        );
        assert_eq!(dump_dirs(&code), ["results/xcelium", "my waves"]);
    }

    #[test]
    fn recognizes_systemverilog() {
        let uses = |code: &str| uses_systemverilog(&without_comments(code));
        assert!(uses("package p; endpackage"));
        assert!(uses("module tb; import p::*; endmodule"));
        assert!(uses("a: assert\n property (@(posedge clk) a |-> b);"));
        assert!(!uses("module tb; /* import p::*; */ // package\nendmodule"));
        assert!(!uses(
            "initial $display(\"import \\\" package\"); reg imported, property;"
        ));
        assert!(!uses("initial assert (property);"));
    }

    #[test]
    fn finds_unknown_values() {
        for (line, value) in [
            ("sum X045e3da, expected 5045e3da", Some("X045e3da")),
            ("ERROR: tb.v:9: data = xx, expected 3f", Some("xx")),
            ("q=x", Some("x")),
            ("got x at 120 ns", Some("x")),
            ("read 4'b1x0x", Some("b1x0x")),
            ("dout:\txxxxxxxx", Some("xxxxxxxx")),
            ("0000x1zz", Some("0000x1zz")),
            ("count was 0x at 5", Some("0x")),
            ("mismatch at 0x10: 0x3f, expected 0xa0", None),
            ("exec fax ax deck", None),
            ("matrix x1 = 5, x2=6, x[3] is 4, x: 5", None),
            ("results/xcelium/tb.vcd", None),
            ("size 4x4, 16x8", None),
            ("got 01x0", Some("01x0")),
            ("got 0 packets, expected 20", None),
            ("", None),
        ] {
            assert_eq!(unknown_value(line), value, "{line}");
        }
    }

    #[test]
    fn images_are_only_recommended_for_what_they_have() {
        let advice = |pdk: &str| no_models(pdk, Some("INV_X1")).to_string();
        for pdk in [
            "sky130hd",
            "sky130A",
            "gf180",
            "gf180mcuD",
            "ihp-sg13g2",
            "asap7",
        ] {
            assert!(
                advice(pdk).contains("or use the Docker image hpretl/iic-osic-tools"),
                "{pdk}"
            );
        }
        for pdk in ["nangate45", "sky130hs", "sky130B", "own"] {
            let text = advice(pdk);
            assert!(text.contains("standard cells such as INV_X1"), "{text}");
            assert!(text.contains("Neither of the Docker images"), "{text}");
            assert!(!text.contains("or use the Docker image"), "{text}");
        }
        assert!(advice("nangate45").contains("gate-level models of Nangate45"));
    }

    #[test]
    fn recognizes_reported_errors() {
        for error in [
            "ERROR: tb/tb_a.sv:12: count is wrong",
            "FATAL: tb/tb_a.sv:12: ",
            "[6000] %Error: tb/tb_a.v:9: Assertion failed in tb_a: wrong",
            "%Error: tb/tb_a.v:9: Verilog $stop",
            // Testbenches print their own, too.
            "ERROR: no reply",
            "ERROR: tb.v: wrong",
            "FAIL: q is 3",
            "[FAIL] adder",
            "*** FAIL ***",
            "TEST FAILED",
            "ASSERTION FAILED",
        ] {
            assert!(is_reported_error(error), "{error}");
        }
        for other in [
            "WARNING: tb.v:12: odd",
            "no ERROR: tb.v:12: at all",
            "%Error: Verilog $stop",
            "PASS",
            "NO ERRORS",
            "0 failures",
            "0 errors",
            "FAIL_COUNT = 0",
        ] {
            assert!(!is_reported_error(other), "{other}");
        }
    }

    #[test]
    fn recognizes_fst_files() {
        assert!(writes_fst("$dumpfile( \"a/b.fst\" );"));
        assert!(!writes_fst("$dumpfile(\"a.vcd\"); x = \"b.fst\";"));
    }
}
