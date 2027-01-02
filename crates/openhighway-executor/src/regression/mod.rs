//! Regressions: many testbenches of a project, several of them at the same time, and what they cover
//! of the RTL.
//!
//! Each one has a directory `regressions/<id>` with the waveforms and the coverage of its tests. Like
//! a sweep, it is not part of the run history.

mod coverage;

use chrono::Utc;
use openhighway_core::{
    AppEvent, CoreError, CoverageSummary, ExecutionTargetConfig, InspectTestbenchesRequest,
    LogSeverity, ProjectManifest, RegressionRecord, RegressionRequest, RegressionTestItem,
    RegressionTestOutcome, Result, RtlSimRequest, RtlSimulator, SimBuildProfile, SimMode,
    SimProfile,
};
use openhighway_rtl::lexer::{tokens, without_comments};
use openhighway_rtl::{inspect_testbenches, testbench_top};
use openhighway_runtime::build_runtime;
use openhighway_workspace::{
    Workspace, is_verilog, is_verilog_header, load_regressions, regression_dir, save_regression,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::events::EventHub;
use crate::live_log::LiveLog;
use crate::manager::{lock, new_id};
use crate::rtl_sim::{self, Builds, Outcome, Simulation, Test};
use crate::run::blocking;
use crate::script::{self, IMAGES, Script};
use coverage::Coverage;

const DEFAULT_PARALLEL: u32 = 2;
const MAX_PARALLEL: u32 = 16;
/// Waveforms that one regression keeps.
const MAX_WAVEFORM_BYTES: u64 = 4 << 30;
/// Merging takes seconds.
const MERGE_TIMEOUT: Duration = Duration::from_secs(600);
/// Names in a warning.
const MAX_NAMES: usize = 5;

const MERGE: &str = include_str!("coverage.sh");

const PENDING: &str = "pending";
const RUNNING: &str = "running";
const PASSED: &str = "passed";
const FAILED: &str = "failed";
const CANCELLED: &str = "cancelled";

/// Regressions in progress, by id.
pub(crate) type ActiveRegressions = Arc<Mutex<BTreeMap<String, Handle>>>;

/// How others see a regression in progress.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) project_id: String,
    pub(crate) record: Arc<Mutex<RegressionRecord>>,
    pub(crate) cancel: CancellationToken,
    /// Cancelled as soon as the next one may start.
    pub(crate) ended: CancellationToken,
}

/// What a regression does, after everything about the request has been checked.
pub(crate) struct Regression {
    record: RegressionRecord,
    handle: Handle,
    hub: Arc<EventHub>,
    workspace_root: PathBuf,
    target: ExecutionTargetConfig,
    /// None if something is wrong with a test, which its outcome tells then.
    simulations: Vec<Option<Simulation>>,
    max_parallel: usize,
    waveform_bytes: u64,
    /// Files of the design whose coverage counts.
    design: Vec<String>,
    /// What the tests have covered, one file for each.
    covered: BTreeMap<u32, String>,
    /// Tests at the gate level, which have no RTL.
    gate_level: BTreeSet<u32>,
}

/// Turns the settings of a test into a request.
fn request_of_item(project: &ProjectManifest, item: RegressionTestItem) -> RtlSimRequest {
    RtlSimRequest {
        project: project.clone(),
        testbench_file: item.testbench_file,
        top_module: item.top_module,
        simulator: item.simulator,
        extra_sources: item.extra_sources,
        plusargs: item.plusargs,
        source_files_override: item.source_files_override,
        sim_mode: item.sim_mode,
        build_profile: SimBuildProfile::default(),
        clean_build: false,
    }
}

fn request_of_profile(project: &ProjectManifest, profile: &SimProfile) -> RtlSimRequest {
    let build_profile = profile.build_profile;
    let profile = profile.clone();
    let item = RegressionTestItem {
        testbench_file: profile.testbench_file,
        top_module: profile.top_module,
        simulator: profile.simulator,
        sim_mode: profile.sim_mode,
        plusargs: profile.plusargs,
        source_files_override: profile.source_files_override,
        extra_sources: profile.extra_sources,
    };
    RtlSimRequest {
        build_profile,
        ..request_of_item(project, item)
    }
}

/// The testbenches among the simulation files of a project, with the files that they need.
fn detected(project: &ProjectManifest, workspace: &Workspace) -> Result<Vec<RtlSimRequest>> {
    if project.sim_files.is_empty() {
        return Ok(vec![]);
    }
    let item = |testbench_file: &str| RegressionTestItem {
        testbench_file: testbench_file.into(),
        top_module: None,
        simulator: RtlSimulator::Auto,
        sim_mode: SimMode::Rtl,
        plusargs: vec![],
        source_files_override: None,
        extra_sources: vec![],
    };
    let path = |file: &String| workspace.relative_path(file).ok();
    let sim_files: BTreeSet<String> = project.sim_files.iter().filter_map(path).collect();
    let request = InspectTestbenchesRequest {
        project: project.clone(),
        extra_paths: vec![],
    };
    let mut found = inspect_testbenches(workspace, &request)?.testbenches;
    found.retain(|testbench| sim_files.contains(&testbench.path));
    if found.iter().any(|testbench| !testbench.is_legacy) {
        found.retain(|testbench| !testbench.is_legacy);
    }
    let requests = found.into_iter().map(|testbench| RegressionTestItem {
        top_module: testbench.top_module,
        source_files_override: Some(testbench.recommended_sources),
        extra_sources: testbench.recommended_helpers,
        ..item(&testbench.path)
    });
    let mut requests: Vec<RegressionTestItem> = requests.collect();
    if requests.is_empty() && matches!(project.target, ExecutionTargetConfig::SshRemote { .. }) {
        // Files that are on the server only are known by their names at most.
        let is_testbench = |file: &&String| {
            let name = file.rsplit('/').next().unwrap_or(file).to_ascii_lowercase();
            is_verilog(file) && (name.contains("tb") || name.contains("test"))
        };
        let files = project.sim_files.iter().filter(is_testbench);
        requests = files.map(|file| item(file)).collect();
    }
    let requests = requests.into_iter();
    Ok(requests
        .map(|item| request_of_item(project, item))
        .collect())
}

/// The first of many names.
fn listed(names: &[&str]) -> String {
    let shown = names.iter().take(MAX_NAMES).copied().collect::<Vec<_>>();
    match names.len().checked_sub(MAX_NAMES) {
        None | Some(0) => shown.join(", "),
        Some(others) => format!("{} and {others} more", shown.join(", ")),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

impl Regression {
    /// Reads all testbenches, so it must not be called where nothing may block.
    pub(crate) fn new(
        request: RegressionRequest,
        workspace_root: PathBuf,
        hub: Arc<EventHub>,
    ) -> Result<Self> {
        let project = &request.project;
        let workspace = Workspace::open(&workspace_root)?;
        let collects_coverage = request.collect_coverage;
        let requests: Vec<RtlSimRequest> = if !request.tests.is_empty() {
            let tests = request.tests.into_iter();
            tests.map(|item| request_of_item(project, item)).collect()
        } else if !project.sim_profiles.is_empty() {
            let profiles = project.sim_profiles.iter();
            profiles.map(|p| request_of_profile(project, p)).collect()
        } else {
            detected(project, &workspace)?
        };
        if requests.is_empty() {
            return Err(CoreError::Config(format!(
                "project '{}' has no testbenches. Add them to its simulation files, or choose the ones to run",
                project.id
            )));
        }
        let max_parallel = request
            .max_parallel
            .unwrap_or(DEFAULT_PARALLEL)
            .clamp(1, MAX_PARALLEL) as usize;

        let reg_id = new_id("reg");
        let dir = regression_dir(&project.id, &reg_id);
        let builds = Arc::new(Builds::default());
        let (mut simulations, mut results) = (Vec::new(), Vec::new());
        let mut testbenches = BTreeSet::new();
        let mut gate_level = BTreeSet::new();
        for (request, index) in requests.into_iter().zip(1..) {
            let path = request.testbench_file.clone();
            if request.sim_mode != SimMode::Rtl {
                gate_level.insert(index);
            }
            let chosen = request.top_module.as_deref().map(str::trim);
            let chosen = chosen.filter(|top| !top.is_empty()).map(String::from);
            let mut outcome = RegressionTestOutcome {
                index,
                testbench_file: path.clone(),
                top_module: chosen,
                simulator_used: match request.simulator {
                    RtlSimulator::Auto => "auto",
                    RtlSimulator::Iverilog => "iverilog",
                    RtlSimulator::Verilator => "verilator",
                }
                .into(),
                status: PENDING.into(),
                duration_ms: None,
                error: None,
                waveform_path: None,
            };
            let simulation = match Simulation::new(request, workspace_root.clone()) {
                Ok(simulation) => Some(simulation.as_test(Test {
                    index,
                    dir: dir.clone(),
                    coverage: collects_coverage,
                    max_parallel,
                    builds: Arc::clone(&builds),
                })),
                // The others can still run.
                Err(e @ CoreError::NotFound(_)) => {
                    outcome.error = Some(e.to_string());
                    None
                }
                Err(CoreError::Config(e)) => {
                    return Err(CoreError::Config(format!("test {index} ('{path}'): {e}")));
                }
                Err(e) => return Err(e),
            };
            if outcome.top_module.is_none()
                && let Ok(code) = std::fs::read(workspace_root.join(&path))
            {
                let code = without_comments(&String::from_utf8_lossy(&code));
                outcome.top_module = testbench_top(&code);
            }
            testbenches.insert(path);
            simulations.push(simulation);
            results.push(outcome);
        }
        let design = match collects_coverage {
            true => design(project, &workspace, testbenches),
            false => vec![],
        };
        let record = RegressionRecord {
            reg_id,
            project_id: project.id.clone(),
            collect_coverage: collects_coverage,
            total_tests: results.len() as u32,
            completed_tests: 0,
            passed_tests: 0,
            failed_tests: 0,
            started_at: Utc::now(),
            finished_at: None,
            completed: false,
            cancelled: false,
            results,
            coverage: None,
        };
        let handle = Handle {
            project_id: project.id.clone(),
            record: Arc::new(Mutex::new(record.clone())),
            cancel: CancellationToken::new(),
            ended: CancellationToken::new(),
        };
        Ok(Self {
            record,
            handle,
            hub,
            target: project.target.clone(),
            workspace_root,
            simulations,
            max_parallel,
            waveform_bytes: 0,
            design,
            covered: BTreeMap::new(),
            gate_level,
        })
    }

    pub(crate) fn record(&self) -> &RegressionRecord {
        &self.record
    }

    pub(crate) fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Runs all tests. The record of the handle and the saved one are kept up to date, and changes are
    /// published.
    pub(crate) async fn execute(mut self, active: ActiveRegressions) {
        let start = Instant::now();
        self.save().await;
        self.publish();
        let (root, hub) = (self.workspace_root.clone(), Arc::clone(&self.hub));
        let mut log = LiveLog::create("regression", hub, &self.record.project_id, root).await;
        self.run_tests(&log).await;

        self.record.cancelled = self.record.completed_tests < self.record.total_tests;
        if self.record.collect_coverage && !self.record.cancelled {
            self.record.coverage = Some(self.coverage(&mut log).await);
        }
        self.record.completed = true;
        self.record.finished_at = Some(Utc::now());
        let record = &self.record;
        let (severity, outcome) = match (record.cancelled, record.failed_tests) {
            (true, _) => (LogSeverity::Warning, "the regression was cancelled"),
            (_, 0) => (LogSeverity::Info, "the regression passed"),
            _ => (LogSeverity::Error, "the regression failed"),
        };
        let summary = format!(
            "{outcome} after {:.1} s: {} of {} tests passed, {} failed",
            start.elapsed().as_secs_f64(),
            record.passed_tests,
            record.total_tests,
            record.failed_tests,
        );
        log.end(severity, summary).await;

        *lock(&self.handle.record) = self.record.clone();
        self.save().await;
        // Release the project first, so a client may start the next one on the last event.
        lock(&active).remove(&self.record.reg_id);
        self.hub
            .publish(AppEvent::RegressionUpdated { run: self.record });
        self.handle.ended.cancel();
    }

    async fn run_tests(&mut self, log: &LiveLog) {
        let mut waiting = std::mem::take(&mut self.simulations).into_iter().zip(1..);
        let mut running = JoinSet::new();
        loop {
            while running.len() < self.max_parallel && !self.handle.cancel.is_cancelled() {
                let Some((simulation, index)) = waiting.next() else {
                    break;
                };
                let outcome = self.outcome(index);
                let Some(simulation) = simulation else {
                    let error = outcome.error.take().unwrap_or_default();
                    self.finish(index, Err(CoreError::Runtime(error)), 0).await;
                    continue;
                };
                outcome.status = RUNNING.into();
                let name = outcome
                    .top_module
                    .as_ref()
                    .unwrap_or(&outcome.testbench_file);
                let mut log = log.labelled(format!("[{index} {name}] "));
                let cancel = self.handle.cancel.clone();
                self.publish();
                running.spawn(async move {
                    let start = Instant::now();
                    let timeout = rtl_sim::timeout();
                    let ended = simulation.run(&cancel, timeout, &mut log).await;
                    (index, ended, start.elapsed().as_millis() as u64)
                });
            }
            match running.join_next().await {
                Some(Ok((index, ended, duration))) => self.finish(index, ended, duration).await,
                // Its outcome is still that of a running test.
                Some(Err(_)) => {}
                None => break,
            }
        }
        let is_cancelled = self.handle.cancel.is_cancelled();
        for index in 1..=self.record.total_tests {
            let status = self.outcome(index).status.clone();
            if status == RUNNING && !is_cancelled {
                let error = CoreError::Runtime("internal error".into());
                self.finish(index, Err(error), 0).await;
            } else if status == PENDING || status == RUNNING {
                self.outcome(index).status = CANCELLED.into();
            }
        }
    }

    fn outcome(&mut self, index: u32) -> &mut RegressionTestOutcome {
        &mut self.record.results[index as usize - 1]
    }

    /// Records how a test has ended.
    async fn finish(&mut self, index: u32, ended: Result<Outcome>, duration_ms: u64) {
        let is_cancelled = self.handle.cancel.is_cancelled();
        let outcome = self.outcome(index);
        outcome.duration_ms = Some(duration_ms);
        let mut coverage = None;
        let error = match ended {
            Ok(ended) => {
                outcome.simulator_used = ended.result.simulator_used;
                outcome.waveform_path = ended.result.waveform_path;
                coverage = ended.coverage;
                ended.result.error
            }
            Err(e) => Some(e.to_string().replace("runtime execution error: ", "")),
        };
        // Also if it did not get to an end because of that.
        if is_cancelled && error.is_some() {
            outcome.status = CANCELLED.into();
        } else {
            let has_failed = error.is_some();
            outcome.status = if has_failed { FAILED } else { PASSED }.into();
            outcome.error = error;
            self.record.completed_tests += 1;
            self.record.failed_tests += u32::from(has_failed);
            self.record.passed_tests += u32::from(!has_failed);
            if let Some(coverage) = coverage.filter(|_| !has_failed) {
                self.covered.insert(index, coverage);
            }
        }
        self.limit_waveforms(index).await;
        self.publish();
        self.save().await;
    }

    /// Deletes the waveform of a test if the others take much space already.
    async fn limit_waveforms(&mut self, index: u32) {
        let Some(path) = self.outcome(index).waveform_path.clone() else {
            return;
        };
        let file = self.workspace_root.join(path);
        let is_full = self.waveform_bytes > MAX_WAVEFORM_BYTES;
        let size = blocking(move || {
            if is_full {
                std::fs::remove_file(file)?;
                return Ok(0);
            }
            Ok(file.metadata()?.len())
        });
        self.waveform_bytes += size.await.unwrap_or(0);
        if is_full {
            self.outcome(index).waveform_path = None;
        }
    }

    async fn coverage(&self, log: &mut LiveLog) -> CoverageSummary {
        let mut files: Vec<String> = self.covered.values().cloned().collect();
        let mut problem = None;
        if files.len() > 1 {
            let dir = regression_dir(&self.record.project_id, &self.record.reg_id);
            let merged = format!("{dir}/merged.dat");
            match self.merge(&merged, &files).await {
                Ok(()) => files = vec![merged],
                // They can be added up here as well.
                Err(CoreError::Cancelled) => {}
                Err(e) => {
                    let text =
                        format!("the coverage of the tests was not merged into one file: {e}");
                    log.add(vec![(LogSeverity::Warning, text)]).await;
                }
            }
        }
        let (root, design) = (self.workspace_root.clone(), self.design.clone());
        let read = blocking(move || {
            let mut coverage = Coverage::new(&design);
            for file in files {
                coverage.add(&String::from_utf8_lossy(&std::fs::read(root.join(file))?));
            }
            // Packages and headers have nothing to cover.
            let has_modules = |file: &&str| {
                let code = std::fs::read(root.join(file)).unwrap_or_default();
                let code = without_comments(&String::from_utf8_lossy(&code));
                tokens(&code)
                    .iter()
                    .any(|t| ["module", "interface"].contains(t))
            };
            let unused = coverage.unused().filter(has_modules).map(String::from);
            let unused: Vec<String> = unused.collect();
            Ok((unused, coverage))
        });
        let (mut unused, coverage) = read.await.unwrap_or_else(|e| {
            problem = Some(format!("The coverage could not be read: {e}."));
            (vec![], Coverage::new(&[]))
        });
        let mut warnings: Vec<String> = problem.into_iter().collect();
        warnings.extend(self.missing_coverage());
        if self.covered.is_empty() {
            // There are no totals that these files could be missing in.
            unused.clear();
        }
        if !unused.is_empty() {
            let names: Vec<&str> = unused.iter().map(String::as_str).collect();
            let used = coverage.used();
            warnings.push(format!(
                "The totals are those of {used} of the {} RTL files of the design. No test that counts uses the other {} ({}), so the coverage of the whole design is lower.",
                used + names.len(),
                if names.len() == 1 { "one".into() } else { names.len().to_string() },
                listed(&names),
            ));
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        coverage.summary(&unused, warning)
    }

    /// Why the coverage of some tests is missing.
    fn missing_coverage(&self) -> Vec<String> {
        let names = |is_meant: &dyn Fn(&RegressionTestOutcome) -> bool| -> Vec<&str> {
            let missing = self.record.results.iter();
            let missing = missing.filter(|test| !self.covered.contains_key(&test.index));
            let meant = missing.filter(|test| is_meant(test));
            meant.map(|test| test.testbench_file.as_str()).collect()
        };
        let is_gate_level = |test: &RegressionTestOutcome| self.gate_level.contains(&test.index);
        let on_icarus = |test: &RegressionTestOutcome| test.simulator_used == "iverilog";
        let has_passed = |test: &RegressionTestOutcome| test.status == PASSED;
        let groups = [
            (
                names(&|test| !is_gate_level(test) && on_icarus(test)),
                "ran on Icarus Verilog, which does not collect coverage",
            ),
            (
                names(&is_gate_level),
                "simulated a netlist, which has no lines of the RTL",
            ),
            (
                names(&|test| !is_gate_level(test) && !on_icarus(test) && !has_passed(test)),
                "failed, and only those that passed count",
            ),
            (
                names(&|test| !is_gate_level(test) && !on_icarus(test) && has_passed(test)),
                "wrote no coverage; Verilator 5 is needed for that",
            ),
        ];
        let groups = groups.iter().filter(|(names, _)| !names.is_empty());
        let texts = groups.map(|(names, reason)| {
            format!(
                "{} {reason}, so what {} covers is not included ({}).",
                plural(names.len(), "test", "tests"),
                if names.len() == 1 {
                    "it"
                } else {
                    "each of them"
                },
                listed(names)
            )
        });
        texts.collect()
    }

    /// Merges the coverage of all tests on the target, where Verilator is.
    async fn merge(&self, merged: &str, files: &[String]) -> Result<()> {
        let mut problem = CoreError::Cancelled;
        for target in script::targets(&self.target) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), IMAGES);
            let script = Script {
                code: MERGE,
                args: std::iter::once(merged)
                    .chain(files.iter().map(String::as_str))
                    .map(String::from)
                    .collect(),
                env: BTreeMap::new(),
                timeout: MERGE_TIMEOUT,
            };
            let tool_root = script::tool_root(&target);
            let finished = script.run(&*runtime, tool_root, &self.handle.cancel).await;
            problem = match finished {
                Ok(finished) if finished.exit_code == 0 => {
                    let local = self.workspace_root.join(merged);
                    return runtime.fetch_artifact_to_local(merged, &local).await;
                }
                Ok(finished) if finished.exit_code == script::TOOL_MISSING => {
                    CoreError::Runtime("verilator_coverage was not found".into())
                }
                Ok(finished) => CoreError::Runtime(finished.last_line().into()),
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => e,
            };
        }
        Err(problem)
    }

    fn publish(&self) {
        *lock(&self.handle.record) = self.record.clone();
        self.hub.publish(AppEvent::RegressionUpdated {
            run: self.record.clone(),
        });
    }

    async fn save(&self) {
        let (root, record) = (self.workspace_root.clone(), self.record.clone());
        if let Err(e) = blocking(move || save_regression(&root, &record)).await {
            self.hub.publish(AppEvent::Error {
                message: format!(
                    "regression '{}' could not be saved: {e}",
                    self.record.reg_id
                ),
            });
        }
    }
}

/// Files of the design whose coverage counts, relative to the workspace: no testbenches, and nothing
/// that is only for simulations.
fn design(
    project: &ProjectManifest,
    workspace: &Workspace,
    testbenches: BTreeSet<String>,
) -> Vec<String> {
    let path = |file: &String| {
        let path = workspace.relative_path(file);
        path.unwrap_or_else(|_| file.trim_start_matches("./").into())
    };
    let mut others: BTreeSet<String> = testbenches.iter().map(path).collect();
    others.extend(project.sim_files.iter().map(path));
    let request = InspectTestbenchesRequest {
        project: project.clone(),
        extra_paths: vec![],
    };
    if let Ok(found) = inspect_testbenches(workspace, &request) {
        others.extend(
            found
                .testbenches
                .into_iter()
                .map(|testbench| testbench.path),
        );
    }
    let files = project.source_files.iter();
    let files = files.filter(|file| is_verilog(file) || is_verilog_header(file));
    files
        .map(path)
        .filter(|file| !others.contains(file))
        .collect()
}

/// Regressions of a project, the latest one last. `active` must have been read before the saved ones.
pub(crate) fn saved_regressions(
    workspace_root: &Path,
    project_id: &str,
    active: Vec<RegressionRecord>,
) -> Result<Vec<RegressionRecord>> {
    let mut regressions = load_regressions(workspace_root, project_id)?;
    for regression in regressions.iter_mut().filter(|r| !r.completed) {
        // Interrupted by the end of the application.
        regression.completed = true;
        regression.cancelled = true;
        let results = regression.results.iter_mut();
        for test in results.filter(|test| [PENDING, RUNNING].contains(&test.status.as_str())) {
            test.status = CANCELLED.into();
        }
    }
    for current in active {
        regressions.retain(|r| r.reg_id != current.reg_id);
        regressions.push(current);
    }
    regressions.sort_by_key(|r| r.started_at);
    Ok(regressions)
}
