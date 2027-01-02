use chrono::Utc;
use openhighway_core::{
    AppEvent, AutoTuneRecord, AutoTuneRequest, CancelLvsResponse, CancelSimResponse,
    CleanWorkResponse, CoreError, DeepScanRequest, DeepScanResponse, DesignDomain,
    DiagnosticSeverity, DoctorReport, ExecutionTargetConfig, ExtractOdbDefRequest,
    ExtractOdbDefResponse, FlowGraph, FlowResumeOptions, LecRequest, LecResult, LogSeverity,
    LvsResult, MixedSignalCosimRequest, MixedSignalCosimResult, MonteCarloRecord,
    MonteCarloRequest, PreflightIssue, PreflightRequest, PreflightResponse, ProjectManifest,
    RegressionRecord, RegressionRequest, Result, RtlLintRequest, RtlLintResponse, RtlSimRequest,
    RtlSimResult, RunLvsRequest, RunRecord, SchematicPreviewRequest, SchematicPreviewResponse,
    SlurmCancelRequest, SlurmCancelResponse, SlurmClusterStatus, SlurmStatusRequest, SweepRecord,
    SweepRequest, TapeoutExportRequest, TapeoutExportResponse, TrrReportRequest, TrrReportResponse,
};
use openhighway_rtl::{is_simulated_circuit, refuse_filelists};
use openhighway_runtime::{DockerImageFamily, ExecutionRuntime, WarmContainers, build_runtime};
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{
    Exclusive, ProjectLock, Workspace, WorkspaceWatcher, append_run, clean_work_dir, load_runs,
    lock_project, require_unlocked, save_cosim_result, save_lvs_result, set_lvs_errors,
    sources_fingerprint,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::ExecutableBackend;
use crate::analog::AnalogJobs;
use crate::artifacts::add_existing;
use crate::auto_tune::{ActiveAutoTunes, AutoTune, saved_auto_tunes};
use crate::cosim::{self, Cosim};
use crate::deep_scan::{DeepScan, native_slang};
use crate::doctor::{self, Place};
use crate::events::{EventHub, EventStream};
use crate::lec::Lec;
use crate::lint::Lint;
use crate::live_log::LiveLog;
use crate::lvs::{self, Lvs};
use crate::monte_carlo::{ActiveMonteCarlo, MonteCarlo, saved_monte_carlo};
use crate::odb::Extraction;
use crate::regression::{ActiveRegressions, Regression, saved_regressions};
use crate::resume::{Resume, find_node};
use crate::rtl_sim::{self, Simulation};
use crate::run::{Run, blocking, plan_waves};
use crate::schematic::Preview;
use crate::scratch::ScratchDirectory;
use crate::script_file::remove_stale_scripts;
use crate::slurm;
use crate::sweep::{ActiveSweep, ActiveSweeps, Sweep, saved_sweeps};
use crate::tapeout::Tapeout;
use crate::trr::Trr;

/// Project directory that relative source paths refer to: `OPENHIGHWAY_WORKSPACE` if set,
/// otherwise the current directory.
pub fn default_workspace_root() -> std::io::Result<PathBuf> {
    match std::env::var_os("OPENHIGHWAY_WORKSPACE") {
        Some(dir) => Ok(dir.into()),
        None => std::env::current_dir(),
    }
}

pub(crate) struct ActiveRun {
    project_id: String,
    cancel: CancellationToken,
    /// Other windows are processes of their own, and know nothing of this one.
    _lock: ProjectLock,
}

fn require_no_run(active: &HashMap<String, ActiveRun>, project_id: &str) -> Result<()> {
    let run = active.iter().find(|(_, run)| run.project_id == project_id);
    match run {
        Some((id, _)) => Err(CoreError::Conflict(format!(
            "project '{project_id}' already has an active run ('{id}')"
        ))),
        None => Ok(()),
    }
}

/// Fails if the flow of a project would read a list of files as code. Circuits are simulated without the RTL of a
/// project.
fn require_no_filelists(project: &ProjectManifest, workspace: &Workspace) -> Result<()> {
    match is_simulated_circuit(project) {
        true => Ok(()),
        false => refuse_filelists(workspace, project, &project.source_files),
    }
}

/// How long a request to cancel a simulation, LVS, LEC, regression or Monte Carlo analysis waits for its
/// end.
const CANCEL_WAIT: Duration = Duration::from_secs(15);

/// How long the checks before a run wait for the execution target. Commands of a busy cluster can stay in
/// the queue for longer, which is no reason against a run.
const TARGET_WAIT: Duration = Duration::from_secs(45);

/// Simulations or comparisons in progress, by project.
pub(crate) type ActiveJobs = Arc<Mutex<HashMap<String, ActiveJob>>>;

#[derive(Clone)]
pub(crate) struct ActiveJob {
    cancel: CancellationToken,
    /// Cancelled as soon as the next one may start.
    ended: CancellationToken,
}

/// Starts, tracks and cancels flow runs.
pub struct RunManager {
    workspace_root: RwLock<PathBuf>,
    backends: BTreeMap<String, Arc<dyn ExecutableBackend>>,
    pub(crate) hub: Arc<EventHub>,
    /// None if nobody asked for it.
    pub(crate) watcher: Mutex<Option<WorkspaceWatcher>>,
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    sweeps: ActiveSweeps,
    monte_carlo: ActiveMonteCarlo,
    regressions: ActiveRegressions,
    auto_tunes: ActiveAutoTunes,
    simulating: ActiveJobs,
    /// Projects with a database that is being read.
    extracting: Projects,
    /// Projects with a layout that is being compared to its netlist.
    comparing: ActiveJobs,
    /// Projects with a netlist that is being compared to the RTL.
    proving: ActiveJobs,
    /// Projects with a design whose power is being analyzed.
    pub(crate) powering: ActiveJobs,
    /// Projects with a layout that is being packed.
    packing: ActiveJobs,
    /// Projects with RTL that is being simulated together with a circuit.
    cosimulating: ActiveJobs,
    /// Projects with an analog layout that is being worked on.
    pub(crate) analog: AnalogJobs,
    /// OpenROAD needs much memory, so databases are read one after the other.
    extraction: tokio::sync::Mutex<()>,
    /// Projects whose results are being deleted.
    pub(crate) cleaning: Projects,
    /// Kept between commands, which each create a runtime of their own.
    containers: Arc<WarmContainers>,
    /// Cancelled on shutdown.
    pub(crate) stopping: CancellationToken,
    tasks: TaskTracker,
}

type RunsLock<'a> = MutexGuard<'a, HashMap<String, ActiveRun>>;
pub(crate) type Projects = Arc<Mutex<HashSet<String>>>;

/// Releases a project when its simulation or comparison ends, even if nobody waits for it any more.
pub(crate) struct JobClaim {
    jobs: ActiveJobs,
    project_id: String,
}

impl JobClaim {
    /// Adds a job. The caller holds the lock and has checked that the project has none.
    pub(crate) fn new(
        jobs: &ActiveJobs,
        active: &mut HashMap<String, ActiveJob>,
        project_id: &str,
        cancel: &CancellationToken,
    ) -> Self {
        let job = ActiveJob {
            cancel: cancel.clone(),
            ended: CancellationToken::new(),
        };
        active.insert(project_id.into(), job);
        Self {
            jobs: Arc::clone(jobs),
            project_id: project_id.into(),
        }
    }
}

impl Drop for JobClaim {
    fn drop(&mut self) {
        if let Some(job) = lock(&self.jobs).remove(&self.project_id) {
            job.ended.cancel();
        }
    }
}

/// Stops the job of a project, and waits until the next one can be started. Tells whether there
/// was one.
pub(crate) async fn cancel_job(jobs: &ActiveJobs, project_id: &str) -> bool {
    let job = lock(jobs).get(project_id).cloned();
    if let Some(job) = &job {
        job.cancel.cancel();
        // Processes that do not react are stopped in the end, too.
        let _ = tokio::time::timeout(CANCEL_WAIT, job.ended.cancelled()).await;
    }
    job.is_some()
}

/// Waits for the end of the job of a project if it is being stopped already.
async fn wait_for_cancelled(jobs: &ActiveJobs, project_id: &str) {
    let job = lock(jobs).get(project_id).cloned();
    if let Some(job) = job.filter(|job| job.cancel.is_cancelled()) {
        let _ = tokio::time::timeout(CANCEL_WAIT, job.ended.cancelled()).await;
    }
}

/// Releases a project when its extraction or cleanup ends, even if nobody waits for it any more.
struct Claim {
    projects: Projects,
    project_id: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&self.projects).remove(&self.project_id);
    }
}

impl RunManager {
    /// `workspace_root` is the project directory that relative source paths refer to.
    pub fn new(
        workspace_root: PathBuf,
        backends: impl IntoIterator<Item = Arc<dyn ExecutableBackend>>,
    ) -> Self {
        remove_stale_scripts(&workspace_root);
        Self {
            workspace_root: RwLock::new(workspace_root),
            backends: backends.into_iter().map(|b| (b.info().id, b)).collect(),
            hub: Arc::new(EventHub::new()),
            watcher: Mutex::default(),
            active: Arc::default(),
            sweeps: ActiveSweeps::default(),
            monte_carlo: ActiveMonteCarlo::default(),
            regressions: ActiveRegressions::default(),
            auto_tunes: ActiveAutoTunes::default(),
            simulating: ActiveJobs::default(),
            extracting: Projects::default(),
            comparing: ActiveJobs::default(),
            proving: ActiveJobs::default(),
            powering: ActiveJobs::default(),
            packing: ActiveJobs::default(),
            cosimulating: ActiveJobs::default(),
            analog: AnalogJobs::default(),
            extraction: tokio::sync::Mutex::default(),
            cleaning: Projects::default(),
            containers: WarmContainers::shared(),
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }
    }

    pub(crate) fn workspace_root(&self) -> PathBuf {
        let root = self.workspace_root.read();
        root.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the project directory for future runs. Active ones keep theirs.
    pub fn set_workspace_root(&self, workspace_root: PathBuf) {
        remove_stale_scripts(&workspace_root);
        {
            let root = self.workspace_root.write();
            *root.unwrap_or_else(PoisonError::into_inner) = workspace_root;
        }
        self.follow_workspace();
    }

    /// Checks whether an execution target is ready for a backend, or for any if none is given.
    /// Problems are part of the report. Takes as long as the target needs to answer.
    ///
    /// Without an open project, this leaves the workspace alone, and uses a temporary directory instead.
    pub async fn run_doctor(
        &self,
        target: &ExecutionTargetConfig,
        backend_id: Option<&str>,
        is_project_open: bool,
    ) -> Result<DoctorReport> {
        let backends: Vec<&dyn ExecutableBackend> = match backend_id {
            Some(id) => vec![&**self.backend(id)?],
            None => self.backends().collect(),
        };
        let place = match is_project_open {
            true => Place::Workspace(self.workspace_root()),
            false => Place::Scratch(blocking(ScratchDirectory::create).await?),
        };
        Ok(doctor::examine(target, place, &backends, None).await)
    }

    /// All backends, ordered by id.
    pub fn backends(&self) -> impl Iterator<Item = &dyn ExecutableBackend> {
        self.backends.values().map(|b| &**b)
    }

    pub(crate) fn all_backends(&self) -> BTreeMap<String, Arc<dyn ExecutableBackend>> {
        self.backends.clone()
    }

    pub fn backend(&self, id: &str) -> Result<&Arc<dyn ExecutableBackend>> {
        self.backends
            .get(id)
            .ok_or_else(|| CoreError::NotFound(format!("backend '{id}'")))
    }

    /// The stages of the flow of a project, with the files that earlier runs have left of them.
    pub async fn plan_flow(&self, project: ProjectManifest) -> Result<FlowGraph> {
        let backend = self.backend(&project.backend_id)?;
        let mut graph = backend.build_flow_graph(&project)?;
        // A run replaces them, and tells about its own at its end.
        if require_no_run(&lock(&self.active), &project.id).is_err() {
            return Ok(graph);
        }
        let (root, patterns) = (self.workspace_root(), backend.artifacts(&project));
        blocking(move || {
            // The plan does not depend on them.
            let _ = add_existing(&root, &project, &patterns, &mut graph);
            Ok(graph)
        })
        .await
    }

    /// Finds out whether a run of a project could begin: checks its files and settings, and whether the
    /// execution target has the tools, as [`Self::run_doctor`] does. Dropping the future stops it.
    pub async fn preflight(
        &self,
        workspace: Workspace,
        request: PreflightRequest,
    ) -> Result<PreflightResponse> {
        let backend = self.backend(&request.project.backend_id).cloned().ok();
        let target = request.project.target.clone();
        let location = backend
            .as_ref()
            .and_then(|backend| backend.tool_location(&request.project));
        let checked = {
            let backend = backend.clone();
            blocking(move || check_project(&workspace, &request, backend.as_deref()))
        };
        let Some(backend) = &backend else {
            return checked.await;
        };
        let backends = [&**backend];
        let examined = doctor::examine(
            &target,
            Place::Workspace(self.workspace_root()),
            &backends,
            location.as_deref(),
        );
        let examined = tokio::time::timeout(TARGET_WAIT, examined);
        let (response, report) = tokio::join!(checked, examined);
        let mut response = response?;
        let issues = match report {
            Ok(report) => doctor::issues(report, &target, &**backend),
            Err(_) => vec![doctor::no_answer(TARGET_WAIT)],
        };
        let is_error = |issue: &PreflightIssue| issue.severity == DiagnosticSeverity::Error;
        response.ready &= !issues.iter().any(is_error);
        response.issues.extend(issues);
        Ok(response)
    }

    /// Opens an event stream covering all runs, including those already in progress.
    pub fn subscribe(&self) -> EventStream {
        self.hub.subscribe()
    }

    /// Validates the request, then starts the run in the background and returns its id.
    ///
    /// With `target_node_id`, only that node and its transitive dependencies are executed.
    /// Must be called from within a Tokio runtime.
    pub fn start_run(
        &self,
        project: ProjectManifest,
        target_node_id: Option<String>,
    ) -> Result<String> {
        self.resume_run(project, target_node_id, FlowResumeOptions::default())
    }

    /// Like [`Self::start_run`], but starts at a node in the middle of the flow if the options have one. Those
    /// before it are not executed again: their results have to be there, or the request fails with `Config`.
    pub fn resume_run(
        &self,
        project: ProjectManifest,
        target_node_id: Option<String>,
        options: FlowResumeOptions,
    ) -> Result<String> {
        let backend = self.backend(&project.backend_id)?;
        let workspace_root = self.workspace_root();
        let workspace = Workspace::open(&workspace_root)?;
        // Surface configuration mistakes to the caller instead of a run that fails at once.
        require_no_filelists(&project, &workspace)?;
        backend.generate_config(&project)?;
        backend.check_files(&project, &workspace)?;
        let graph = backend.build_flow_graph(&project)?;
        let resume = Resume::new(options, &graph, &workspace)?;
        let target_node_id = target_node_id.map(|id| match find_node(&graph, &id) {
            Some(node) => node.id.clone(),
            None => id,
        });
        let mut waves = plan_waves(&graph, target_node_id.as_deref())?;
        if let Some(resume) = &resume {
            resume.skip_earlier(&graph, &mut waves)?;
        }
        // Otherwise, the results may be those of a run that is still changing them.
        require_no_run(&lock(&self.active), &project.id)?;
        require_unlocked(&workspace_root, &project.id, Exclusive::Run)?;
        let is_remote = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
        let made = match &resume {
            Some(resume) if !is_remote => Some(backend.check_resume(&project, &workspace, resume)?),
            _ => None,
        };

        let run_id = new_id("run");
        let cancel = CancellationToken::new();
        {
            let mut active = lock(&self.active);
            // Runs of one project share its work directory and would corrupt each other.
            require_no_run(&active, &project.id)?;
            self.require_not_cleaning(&project.id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            let lock = lock_project(&workspace_root, &project.id, Exclusive::Run)?;
            active.insert(
                run_id.clone(),
                ActiveRun {
                    project_id: project.id.clone(),
                    cancel: cancel.clone(),
                    _lock: lock,
                },
            );
        }

        let runtime: Arc<dyn ExecutionRuntime> = Arc::from(build_runtime(
            &project.target,
            workspace_root.clone(),
            backend.docker_images(),
        ));
        let run = Run {
            run_id: run_id.clone(),
            project: Arc::new(project),
            backend: Arc::clone(backend),
            runtime,
            workspace_root: workspace_root.clone(),
            hub: Arc::clone(&self.hub),
            cancel,
            graph,
            waves,
            target_node_id,
            resume: resume.map(Arc::new),
            results_made: made,
            saves_outputs: true,
        };

        let active = Arc::clone(&self.active);
        let hub = Arc::clone(&self.hub);
        self.tasks.spawn(async move {
            let run_id = run.run_id.clone();
            let record = run.execute().await;
            // Save and release the project first, so a client may open it or start the next run on
            // `RunFinished`.
            if let Err(e) = save_record(workspace_root, record.clone()).await {
                hub.publish(AppEvent::Error {
                    message: format!("run '{run_id}' could not be added to the run history: {e}"),
                });
            }
            lock(&active).remove(&run_id);
            hub.publish(AppEvent::RunFinished { record });
        });
        Ok(run_id)
    }

    /// Requests cancellation. The run ends with `RunFinished` once its processes are stopped. Tells whether there
    /// was something to cancel: a run may end by itself just before that.
    pub fn cancel_run(&self, run_id: &str) -> bool {
        let active = lock(&self.active);
        let run = active.get(run_id);
        if let Some(run) = run {
            run.cancel.cancel();
        }
        run.is_some()
    }

    /// Validates the request, then runs one flow per combination of values in the background and
    /// returns the id of the sweep. `SweepUpdated` events tell about its progress.
    ///
    /// Must be called from within a Tokio runtime.
    pub fn run_sweep(&self, request: SweepRequest) -> Result<String> {
        let backend = self.backend(&request.project.backend_id)?;
        let workspace_root = self.workspace_root();
        let runtime: Arc<dyn ExecutionRuntime> = Arc::from(build_runtime(
            &request.project.target,
            workspace_root.clone(),
            backend.docker_images(),
        ));
        let workspace = Workspace::open(&workspace_root)?;
        require_no_filelists(&request.project, &workspace)?;
        backend.check_files(&request.project, &workspace)?;
        let sweep = Sweep::new(request, Arc::clone(backend), workspace_root)?;
        let sweep_id = sweep.record.sweep_id.clone();
        {
            let mut active = lock(&self.sweeps);
            let project_id = &sweep.record.project_id;
            if let Some((id, _)) = active
                .iter()
                .find(|(_, s)| s.record.project_id == *project_id)
            {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has an active sweep ('{id}')"
                )));
            }
            self.require_not_cleaning(project_id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            active.insert(
                sweep_id.clone(),
                ActiveSweep {
                    record: sweep.record.clone(),
                    cancel: sweep.cancel.clone(),
                },
            );
        }
        let (active, hub) = (Arc::clone(&self.sweeps), Arc::clone(&self.hub));
        self.tasks.spawn(sweep.execute(runtime, active, hub));
        Ok(sweep_id)
    }

    /// Requests cancellation. The last `SweepUpdated` follows once all processes are stopped.
    pub fn cancel_sweep(&self, sweep_id: &str) -> Result<()> {
        match lock(&self.sweeps).get(sweep_id) {
            Some(sweep) => {
                sweep.cancel.cancel();
                Ok(())
            }
            None => Err(CoreError::NotFound(format!("active sweep '{sweep_id}'"))),
        }
    }

    /// Sweeps of a project including active ones, the latest one last.
    pub async fn list_sweeps(&self, project_id: String) -> Result<Vec<SweepRecord>> {
        let root = self.workspace_root();
        // Before reading the file: a sweep is saved before it is removed here.
        let active: Vec<SweepRecord> = {
            let active = lock(&self.sweeps);
            let records = active.values().map(|sweep| &sweep.record);
            let own = records.filter(|record| record.project_id == project_id);
            own.cloned().collect()
        };
        blocking(move || saved_sweeps(&root, &project_id, active)).await
    }

    /// Validates the request, then simulates the circuit with random variations in the background.
    /// `MonteCarloUpdated` events tell about its progress. Returns the record as it is at the start.
    ///
    /// Must be called from within a Tokio runtime.
    pub fn start_monte_carlo(&self, request: MonteCarloRequest) -> Result<MonteCarloRecord> {
        let backend = self.backend(&request.project.backend_id)?;
        let workspace_root = self.workspace_root();
        let runtime: Arc<dyn ExecutionRuntime> = Arc::from(build_runtime(
            &request.project.target,
            workspace_root.clone(),
            backend.docker_images(),
        ));
        let hub = Arc::clone(&self.hub);
        let workspace = Workspace::open(&workspace_root)?;
        let project = request.project.clone();
        let run = MonteCarlo::new(request, Arc::clone(backend), runtime, workspace_root, hub)?;
        backend.check_files(&project, &workspace)?;
        let record = run.record().clone();
        {
            let mut active = lock(&self.monte_carlo);
            let project_id = &record.project_id;
            if let Some(id) = active
                .iter()
                .find_map(|(id, r)| (r.project_id == *project_id).then_some(id))
            {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has an active Monte Carlo analysis ('{id}')"
                )));
            }
            self.require_not_cleaning(project_id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            active.insert(record.mc_id.clone(), run.handle());
        }
        self.tasks.spawn(run.execute(Arc::clone(&self.monte_carlo)));
        Ok(record)
    }

    /// Stops a Monte Carlo analysis, and waits until all processes are stopped and the next one can be
    /// started. Returns the final record, also if it has just ended by itself.
    pub async fn cancel_monte_carlo(&self, mc_id: &str) -> Result<MonteCarloRecord> {
        let run = lock(&self.monte_carlo).get(mc_id).cloned();
        let Some(run) = run else {
            let finished = self.hub.finished_monte_carlo(mc_id);
            return finished
                .ok_or_else(|| CoreError::NotFound(format!("active Monte Carlo '{mc_id}'")));
        };
        run.cancel.cancel();
        // Processes that do not react are stopped in the end, too.
        let _ = tokio::time::timeout(CANCEL_WAIT, run.ended.cancelled()).await;
        let record = lock(&run.record).clone();
        Ok(record)
    }

    /// Monte Carlo analyses of a project including an active one, the latest one last.
    pub async fn list_monte_carlo_runs(&self, project_id: String) -> Result<Vec<MonteCarloRecord>> {
        let root = self.workspace_root();
        // Before reading the file: one is saved before it is removed here.
        let active: Vec<MonteCarloRecord> = {
            let active = lock(&self.monte_carlo);
            let own = active.values().filter(|run| run.project_id == project_id);
            own.map(|run| lock(&run.record).clone()).collect()
        };
        blocking(move || saved_monte_carlo(&root, &project_id, active)).await
    }

    /// Validates the request, then runs many testbenches in the background. `RegressionUpdated` events
    /// tell about its progress. Its output is published as the log of a run with the id
    /// `regression-<project id>`. Returns the record as it is at the start.
    pub async fn start_rtl_regression(
        &self,
        request: RegressionRequest,
    ) -> Result<RegressionRecord> {
        let project_id = request.project.id.clone();
        // Before all files are read, and again in the end.
        self.require_no_regression(&lock(&self.regressions), &project_id)?;
        let (root, hub) = (self.workspace_root(), Arc::clone(&self.hub));
        let regression = blocking(move || Regression::new(request, root, hub)).await?;
        let record = regression.record().clone();
        {
            let mut active = lock(&self.regressions);
            self.require_no_regression(&active, &project_id)?;
            self.require_not_cleaning(&project_id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            active.insert(record.reg_id.clone(), regression.handle());
        }
        let active = Arc::clone(&self.regressions);
        self.tasks.spawn(regression.execute(active));
        Ok(record)
    }

    fn require_no_regression(
        &self,
        active: &BTreeMap<String, crate::regression::Handle>,
        project_id: &str,
    ) -> Result<()> {
        let mut active = active.iter();
        match active.find(|(_, regression)| regression.project_id == project_id) {
            Some((id, _)) => Err(CoreError::Conflict(format!(
                "project '{project_id}' already has an active regression ('{id}')"
            ))),
            None => Ok(()),
        }
    }

    /// Stops a regression, and waits until all simulations are stopped and the next one can be started.
    /// Returns the final record, also if it has just ended by itself.
    pub async fn cancel_rtl_regression(&self, reg_id: &str) -> Result<RegressionRecord> {
        let regression = lock(&self.regressions).get(reg_id).cloned();
        let Some(regression) = regression else {
            let finished = self.hub.finished_regression(reg_id);
            return finished
                .ok_or_else(|| CoreError::NotFound(format!("active regression '{reg_id}'")));
        };
        regression.cancel.cancel();
        // Processes that do not react are stopped in the end, too.
        let _ = tokio::time::timeout(CANCEL_WAIT, regression.ended.cancelled()).await;
        let record = lock(&regression.record).clone();
        Ok(record)
    }

    /// Regressions of a project including an active one, the latest one last.
    pub async fn list_rtl_regressions(&self, project_id: String) -> Result<Vec<RegressionRecord>> {
        let root = self.workspace_root();
        // Before reading the file: one is saved before it is removed here.
        let active: Vec<RegressionRecord> = {
            let active = lock(&self.regressions);
            let own = active.values().filter(|r| r.project_id == project_id);
            own.map(|r| lock(&r.record).clone()).collect()
        };
        blocking(move || saved_regressions(&root, &project_id, active)).await
    }

    /// Validates the request, then runs the flow in the background with settings that depend on the
    /// results so far. `AutoTuneUpdated` events tell about its progress. Returns the record as it is at
    /// the start.
    pub async fn start_auto_tune(&self, request: AutoTuneRequest) -> Result<AutoTuneRecord> {
        let project_id = request.project.id.clone();
        let backend = Arc::clone(self.backend(&request.project.backend_id)?);
        // Before the project is examined, and again in the end.
        self.require_no_auto_tune(&lock(&self.auto_tunes), &project_id)?;
        let (root, hub) = (self.workspace_root(), Arc::clone(&self.hub));
        let tune = blocking(move || {
            let images = backend.docker_images();
            let runtime = build_runtime(&request.project.target, root.clone(), images);
            let workspace = Workspace::open(&root)?;
            require_no_filelists(&request.project, &workspace)?;
            backend.check_files(&request.project, &workspace)?;
            AutoTune::new(request, backend, Arc::from(runtime), root, hub)
        })
        .await?;
        let record = tune.record().clone();
        {
            let mut active = lock(&self.auto_tunes);
            self.require_no_auto_tune(&active, &project_id)?;
            self.require_not_cleaning(&project_id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            active.insert(record.tune_id.clone(), tune.handle());
        }
        self.tasks.spawn(tune.execute(Arc::clone(&self.auto_tunes)));
        Ok(record)
    }

    fn require_no_auto_tune(
        &self,
        active: &BTreeMap<String, crate::auto_tune::Handle>,
        project_id: &str,
    ) -> Result<()> {
        let mut active = active.iter();
        match active.find(|(_, tune)| tune.project_id == project_id) {
            Some((id, _)) => Err(CoreError::Conflict(format!(
                "project '{project_id}' already has an active auto-tuner ('{id}')"
            ))),
            None => Ok(()),
        }
    }

    /// Stops an auto-tuner, and waits until its trial is stopped and the next one can be started. Returns
    /// the final record, also if it has just ended by itself.
    pub async fn cancel_auto_tune(&self, tune_id: &str) -> Result<AutoTuneRecord> {
        let tune = lock(&self.auto_tunes).get(tune_id).cloned();
        let Some(tune) = tune else {
            let finished = self.hub.finished_auto_tune(tune_id);
            return finished
                .ok_or_else(|| CoreError::NotFound(format!("active auto-tuner '{tune_id}'")));
        };
        tune.cancel.cancel();
        // Processes that do not react are stopped in the end, too.
        let _ = tokio::time::timeout(CANCEL_WAIT, tune.ended.cancelled()).await;
        let record = lock(&tune.record).clone();
        Ok(record)
    }

    /// Runs of the auto-tuner of a project including an active one, the latest one last.
    pub async fn list_auto_tunes(&self, project_id: String) -> Result<Vec<AutoTuneRecord>> {
        let root = self.workspace_root();
        // Before reading the file: one is saved before it is removed here.
        let active: Vec<AutoTuneRecord> = {
            let active = lock(&self.auto_tunes);
            let own = active.values().filter(|tune| tune.project_id == project_id);
            own.map(|tune| lock(&tune.record).clone()).collect()
        };
        blocking(move || saved_auto_tunes(&root, &project_id, active)).await
    }

    /// Simulates a testbench with Icarus Verilog or Verilator and waits for the result. Failures of
    /// the tools are part of it, and so is a cancellation. Its output is published while it runs,
    /// as the log of a run with the id `sim-<project id>`. Dropping the future stops the simulation.
    pub async fn run_rtl_sim(&self, request: RtlSimRequest) -> Result<RtlSimResult> {
        let root = self.workspace_root();
        let checked = root.clone();
        let simulation = blocking(move || Simulation::new(request, checked)).await?;
        let project_id = simulation.request().project.id.clone();
        let cancel = self.stopping.child_token();
        wait_for_cancelled(&self.simulating, &project_id).await;
        let simulating = {
            let mut simulating = lock(&self.simulating);
            self.require_not_cleaning(&project_id)?;
            // Simulations of one project share a directory.
            if simulating.contains_key(&project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has a running simulation"
                )));
            }
            JobClaim::new(&self.simulating, &mut simulating, &project_id, &cancel)
        };
        let hub = Arc::clone(&self.hub);
        // If nobody waits for it any more, it is stopped in an orderly way, so that no container and
        // no incomplete waveform is left.
        let _stop = cancel.clone().drop_guard();
        let task = tokio::spawn(async move {
            let _simulating = simulating;
            let mut log = LiveLog::create("sim", hub, &project_id, root).await;
            simulation.run(&cancel, rtl_sim::timeout(), &mut log).await
        });
        let outcome = task
            .await
            .map_err(|e| CoreError::Runtime(format!("internal error: {e}")))??;
        if self.stopping.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        Ok(outcome.result)
    }

    /// Stops the simulation of a project, and waits until the next one can be started. Tells
    /// whether there was one. Its result says that it was cancelled.
    pub async fn cancel_rtl_sim(&self, project_id: &str) -> CancelSimResponse {
        CancelSimResponse {
            cancelled: cancel_job(&self.simulating, project_id).await,
        }
    }

    /// Simulates RTL together with a circuit: Verilator compiles the RTL into a library that ngspice
    /// loads. Failures of the tools are part of the result. Its progress is published while it runs, as the
    /// log of a run with the id `cosim-<project id>`. Fails with `Cancelled` if it is cancelled. Dropping
    /// the future stops it.
    pub async fn run_mixed_signal_cosim(
        &self,
        request: MixedSignalCosimRequest,
    ) -> Result<MixedSignalCosimResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = self.backend(&request.project.backend_id).cloned().ok();
        // Whatever the project is made with, this one knows the devices of the PDK.
        let simulator = self.backends.get("spice").cloned();
        let cancel = self.stopping.child_token();
        let (_cosimulating, _lock) = {
            let mut cosimulating = lock(&self.cosimulating);
            self.require_not_cleaning(&project_id)?;
            if cosimulating.contains_key(&project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has a running co-simulation"
                )));
            }
            let lock = lock_project(&root, &project_id, Exclusive::Cosimulation)?;
            let jobs = &self.cosimulating;
            (
                JobClaim::new(jobs, &mut cosimulating, &project_id, &cancel),
                lock,
            )
        };
        let own_root = root.clone();
        let cosim = blocking(move || {
            let rtl = backend.and_then(|backend| backend.rtl_options(&request.project).ok());
            Cosim::new(request, rtl, simulator.as_deref(), own_root)
        })
        .await?;
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create(cosim::NODE, hub, &project_id, root.clone()).await;
        let result = cosim.run(&cancel, &mut log).await;
        // Whatever happens after it was cancelled is the consequence of that.
        let result = match cancel.is_cancelled() {
            true => Err(CoreError::Cancelled),
            false => result,
        };
        if let Ok(result) = &result {
            log.keep(&root, &project_id, result, save_cosim_result)
                .await;
        }
        let (severity, text) = match &result {
            Ok(result) => match &result.error {
                None => {
                    let seconds = result.duration_ms as f64 / 1e3;
                    let text = format!("Co-simulation finished after {seconds:.1} s");
                    (LogSeverity::Info, text)
                }
                Some(error) => (LogSeverity::Error, error.clone()),
            },
            Err(CoreError::Cancelled) => {
                (LogSeverity::Warning, "Co-simulation was cancelled".into())
            }
            Err(e) => (LogSeverity::Error, e.to_string()),
        };
        log.end(severity, text).await;
        result
    }

    /// Stops the co-simulation of a project, and waits until the next one can be started. Tells whether
    /// there was one. The pending [`Self::run_mixed_signal_cosim`] fails with `Cancelled`.
    pub async fn cancel_mixed_signal_cosim(&self, project_id: &str) -> CancelLvsResponse {
        CancelLvsResponse {
            cancelled: cancel_job(&self.cosimulating, project_id).await,
        }
    }

    /// Partitions and jobs of the Slurm cluster of a target. Not having one is no failure. Dropping the
    /// future stops it.
    pub async fn slurm_status(&self, request: SlurmStatusRequest) -> SlurmClusterStatus {
        slurm::status(
            &request,
            self.workspace_root(),
            &self.stopping.child_token(),
        )
        .await
    }

    /// Cancels a Slurm job. Fails only if this is not the ID of a job.
    pub async fn cancel_slurm_job(
        &self,
        request: SlurmCancelRequest,
    ) -> Result<SlurmCancelResponse> {
        slurm::cancel(
            &request,
            self.workspace_root(),
            &self.stopping.child_token(),
        )
        .await
    }

    /// Checks the RTL of a project, or some files, with a linter. Dropping the future stops it.
    pub async fn lint_rtl(&self, request: RtlLintRequest) -> Result<RtlLintResponse> {
        let root = self.workspace_root();
        let lint = blocking(move || Lint::new(request, root)).await?;
        lint.run(&self.stopping.child_token()).await
    }

    /// Finds the exact pins, parameters, modules and clocks of a project with the compiler slang, or
    /// estimates them if there is none. Results are kept until the design changes. Dropping the
    /// future stops it.
    pub async fn deep_scan_rtl(&self, request: DeepScanRequest) -> Result<DeepScanResponse> {
        let root = self.workspace_root();
        let prepare = move || {
            let native = native_slang(&request.project.target);
            Ok((DeepScan::new(request, root)?, native))
        };
        let (scan, native) = blocking(prepare).await?;
        scan.run(native, &self.stopping.child_token()).await
    }

    /// Compares the final layout of a project to its netlist with Magic and Netgen. Mismatches are
    /// the result, and their number is added to the latest run. Its progress is published while it
    /// runs, as the log of a run with the id `lvs-<project id>`. Fails with `Cancelled` if it is
    /// cancelled. Dropping the future stops it.
    ///
    /// The result is kept for `load_lvs_result`, unless the request names the layout or the netlist: then
    /// it is only returned, and what is known about the latest run stays as it is.
    pub async fn run_lvs(&self, request: RunLvsRequest) -> Result<LvsResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = self.backend(&request.project.backend_id).ok();
        let images = backend.map_or(DockerImageFamily::EDA, |backend| backend.docker_images());
        let rtl = backend.and_then(|backend| backend.rtl_options(&request.project).ok());
        let top_cell = rtl.and_then(|rtl| rtl.top_module);
        let project = request.project.clone();
        let Some(comparison) = Lvs::new(request, top_cell, root.clone())? else {
            return Ok(lvs::unsupported());
        };
        let cancel = self.stopping.child_token();
        let _comparing = {
            // Its results would be replaced meanwhile.
            let active = lock(&self.active);
            if active.values().any(|run| run.project_id == project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' has an active run; wait for its end before LVS"
                )));
            }
            let mut comparing = lock(&self.comparing);
            self.require_not_cleaning(&project_id)?;
            if comparing.contains_key(&project_id) {
                return Err(CoreError::Conflict(format!(
                    "LVS of project '{project_id}' is already running"
                )));
            }
            JobClaim::new(&self.comparing, &mut comparing, &project_id, &cancel)
        };
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create("lvs", hub, &project_id, root.clone()).await;
        // The next one may end before the comparison does.
        let history = (root.clone(), project_id.clone());
        let latest = blocking(move || load_runs(&history.0, &history.1)).await;
        let latest = latest.ok().and_then(|mut runs| Some(runs.pop()?.run_id));
        // Before the comparison, so that a change in the meantime is noticed.
        let directory = root.clone();
        let fingerprint = blocking(move || sources_fingerprint(&directory, &project)).await;

        let mut result = comparison.run(images, &cancel, &mut log).await?;
        // Files that someone chose may be of any run, or of none.
        result.run_id = latest.filter(|_| comparison.is_of_latest_run());
        result.sources_fingerprint = fingerprint.ok();
        if let Some(run_id) = result.run_id.clone() {
            let errors = result.error_count;
            let history = (root.clone(), project_id.clone());
            let saved = blocking(move || set_lvs_errors(&history.0, &history.1, &run_id, errors));
            if let Err(e) = saved.await {
                result.detail += &format!(" The result could not be added to the run history: {e}");
            }
        }
        if comparison.is_of_latest_run() {
            log.keep(&root, &project_id, &result, save_lvs_result).await;
        }
        Ok(result)
    }

    /// Stops the LVS of a project, and waits until the next one can be started. Tells whether there
    /// was one. The pending [`Self::run_lvs`] fails with `Cancelled`.
    pub async fn cancel_lvs(&self, project_id: &str) -> CancelLvsResponse {
        CancelLvsResponse {
            cancelled: cancel_job(&self.comparing, project_id).await,
        }
    }

    /// Proves with EQY or Yosys that a netlist of a project does the same as its RTL. Mismatches are the
    /// result. Its progress is published while it runs, as the log of a run with the id
    /// `lec-<project id>`. Fails with `Cancelled` if it is cancelled. Dropping the future stops it.
    pub async fn run_formal_lec(&self, request: LecRequest) -> Result<LecResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = self.backend(&request.project.backend_id)?;
        let rtl = backend.rtl_options(&request.project)?;
        let images = backend.docker_images();
        let cancel = self.stopping.child_token();
        let _proving = {
            // The netlist would be replaced meanwhile.
            let active = lock(&self.active);
            if active.values().any(|run| run.project_id == project_id) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' has an active run; wait for its end before LEC"
                )));
            }
            let mut proving = lock(&self.proving);
            self.require_not_cleaning(&project_id)?;
            if proving.contains_key(&project_id) {
                return Err(CoreError::Conflict(format!(
                    "LEC of project '{project_id}' is already running"
                )));
            }
            JobClaim::new(&self.proving, &mut proving, &project_id, &cancel)
        };
        let directory = root.clone();
        let comparison = blocking(move || Lec::new(request, rtl, directory)).await?;
        let hub = Arc::clone(&self.hub);
        let mut log = LiveLog::create("lec", hub, &project_id, root).await;
        comparison.run(images, &cancel, &mut log).await
    }

    /// Stops the LEC of a project, and waits until the next one can be started. Tells whether there
    /// was one. The pending [`Self::run_formal_lec`] fails with `Cancelled`.
    pub async fn cancel_formal_lec(&self, project_id: &str) -> CancelLvsResponse {
        CancelLvsResponse {
            cancelled: cancel_job(&self.proving, project_id).await,
        }
    }

    /// Packs the final layout of a project into a .zip file, with everything that tells how good it is.
    /// Fails with `Config` if there is none. Dropping the future stops it.
    pub async fn export_tapeout_package(
        &self,
        request: TapeoutExportRequest,
    ) -> Result<TapeoutExportResponse> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = Arc::clone(self.backend(&request.project.backend_id)?);
        let images = backend.docker_images();
        let cancel = self.stopping.child_token();
        let packing = self.claim_results(&project_id, &cancel)?;
        let tapeout = blocking(move || {
            // What an older run has made can be packed even if the settings are wrong by now.
            let rtl = backend.rtl_options(&request.project).ok();
            let config = backend.generate_config(&request.project);
            let config = config.map(|config| config.files).unwrap_or_default();
            Tapeout::new(request, rtl, config, root)
        });
        tapeout.await?.run(images, cancel, packing).await
    }

    /// Writes a report with everything that is known about a design into one HTML file. Works at any
    /// time, but only a final layout can be ready for tapeout. `layouts` keeps what was read for the
    /// picture of the layout.
    pub async fn generate_trr_report(
        &self,
        request: TrrReportRequest,
        layouts: Arc<LayoutStore>,
    ) -> Result<TrrReportResponse> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let backend = Arc::clone(self.backend(&request.project.backend_id)?);
        let cancel = self.stopping.child_token();
        let claim = self.claim_results(&project_id, &cancel)?;
        blocking(move || {
            let _claim = claim;
            let rtl = backend.rtl_options(&request.project).ok();
            let config = backend.generate_config(&request.project);
            let config = config.map(|config| config.files).unwrap_or_default();
            Trr::new(request, rtl, config, root, layouts)?.write()
        })
        .await
    }

    /// Whether a run of a project replaces its results at the moment. The caller keeps the lock.
    pub(crate) fn require_no_run(&self, project_id: &str) -> Result<RunsLock<'_>> {
        let active = lock(&self.active);
        if active.values().any(|run| run.project_id == project_id) {
            return Err(CoreError::Conflict(format!(
                "project '{project_id}' has an active run; wait for its end"
            )));
        }
        require_unlocked(&self.workspace_root(), project_id, Exclusive::Run)?;
        Ok(active)
    }

    /// Keeps the results of a project as they are while they are read.
    pub(crate) fn claim_results(
        &self,
        project_id: &str,
        cancel: &CancellationToken,
    ) -> Result<JobClaim> {
        // A run would replace the files meanwhile.
        let _active = self.require_no_run(project_id)?;
        let mut packing = lock(&self.packing);
        self.require_not_cleaning(project_id)?;
        if packing.contains_key(project_id) {
            return Err(CoreError::Conflict(format!(
                "project '{project_id}' is already being exported"
            )));
        }
        Ok(JobClaim::new(
            &self.packing,
            &mut packing,
            project_id,
            cancel,
        ))
    }

    /// Makes a DEF of an OpenROAD database, unless there is one that is up to date. Dropping the
    /// future stops OpenROAD.
    pub async fn extract_odb_def(
        &self,
        request: ExtractOdbDefRequest,
    ) -> Result<ExtractOdbDefResponse> {
        let project = &request.project;
        let project_id = project.id.clone();
        let images = match self.backend(&project.backend_id) {
            Ok(backend) => backend.docker_images(),
            Err(_) => DockerImageFamily::EDA,
        };
        let extraction = Extraction::new(request.clone(), self.workspace_root())?;
        if let Some(def_path) = extraction.existing() {
            return Ok(ExtractOdbDefResponse { def_path });
        }
        let _turn = self.extraction.lock().await;
        let _extracting = {
            let mut extracting = lock(&self.extracting);
            self.require_not_cleaning(&project_id)?;
            extracting.insert(project_id.clone());
            Claim {
                projects: Arc::clone(&self.extracting),
                project_id,
            }
        };
        // Whoever had the turn before may have wanted the same.
        let extraction = Extraction::new(request, self.workspace_root())?;
        let def_path = match extraction.existing() {
            Some(def_path) => def_path,
            None => extraction.run(images, self.stopping.child_token()).await?,
        };
        Ok(ExtractOdbDefResponse { def_path })
    }

    /// Draws a schematic with Xschem, unless there is a drawing that is up to date. The SVG has nothing
    /// in it that a browser could execute or load. Dropping the future stops it.
    pub async fn render_schematic_preview(
        &self,
        request: SchematicPreviewRequest,
    ) -> Result<SchematicPreviewResponse> {
        self.require_not_cleaning(&request.project.id)?;
        let root = self.workspace_root();
        let preview = blocking(move || Preview::new(request, root)).await?;
        preview.run(&self.stopping.child_token()).await
    }

    /// Must be called with the lock of what is about to start, which [`Self::clean_project`] also
    /// takes.
    pub(crate) fn require_not_cleaning(&self, project_id: &str) -> Result<()> {
        if lock(&self.cleaning).contains(project_id) {
            return Err(CoreError::Conflict(format!(
                "the results of project '{project_id}' are being deleted"
            )));
        }
        Ok(())
    }

    /// Deletes the results of a project, by default except for its history of runs, sweeps, Monte Carlo
    /// analyses, regressions and auto-tuners. Fails with `Conflict` while something runs, and nothing can start before it
    /// is done.
    pub async fn clean_project(
        &self,
        project_id: String,
        keep_history: bool,
    ) -> Result<CleanWorkResponse> {
        let root = self.workspace_root();
        let (claim, locks) = {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            let monte_carlo = lock(&self.monte_carlo);
            let regressions = lock(&self.regressions);
            let auto_tunes = lock(&self.auto_tunes);
            let simulating = lock(&self.simulating);
            let extracting = lock(&self.extracting);
            let comparing = lock(&self.comparing);
            let proving = lock(&self.proving);
            let powering = lock(&self.powering);
            let packing = lock(&self.packing);
            let cosimulating = lock(&self.cosimulating);
            let analog = self.analog.all().map(|(what, jobs)| (what, lock(jobs)));
            let mut analog = analog.iter();
            let running = if active.values().any(|r| r.project_id == project_id) {
                Some("run")
            } else if sweeps.values().any(|s| s.record.project_id == project_id) {
                Some("sweep")
            } else if monte_carlo.values().any(|r| r.project_id == project_id) {
                Some("Monte Carlo analysis")
            } else if regressions.values().any(|r| r.project_id == project_id) {
                Some("regression")
            } else if auto_tunes.values().any(|t| t.project_id == project_id) {
                Some("auto-tuner")
            } else if simulating.contains_key(&project_id) {
                Some("simulation")
            } else if extracting.contains(&project_id) {
                Some("extraction of a layout")
            } else if comparing.contains_key(&project_id) {
                Some("LVS")
            } else if proving.contains_key(&project_id) {
                Some("LEC")
            } else if powering.contains_key(&project_id) {
                Some("power analysis")
            } else if packing.contains_key(&project_id) {
                Some("export")
            } else if cosimulating.contains_key(&project_id) {
                Some("co-simulation")
            } else {
                let job = analog.find(|(_, jobs)| jobs.contains_key(&project_id));
                job.map(|(what, _)| *what)
            };
            if let Some(running) = running {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' has an active {running}; stop it before cleaning"
                )));
            }
            if !lock(&self.cleaning).insert(project_id.clone()) {
                return Err(CoreError::Conflict(format!(
                    "the results of project '{project_id}' are already being deleted"
                )));
            }
            let claim = Claim {
                projects: Arc::clone(&self.cleaning),
                project_id,
            };
            // Something may run in another window.
            let locks = Exclusive::ALL.map(|what| lock_project(&root, &claim.project_id, what));
            (claim, locks.into_iter().collect::<Result<Vec<_>>>()?)
        };
        // Goes on if the client disconnects, and so does the claim.
        blocking(move || {
            remove_stale_scripts(&root);
            let cleaned = clean_work_dir(&root, &claim.project_id, keep_history);
            drop(locks);
            cleaned
        })
        .await
    }

    /// Cancels everything that runs, refuses new requests, and waits until every process has been
    /// stopped and no container is left.
    pub async fn shutdown(&self) {
        {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            let monte_carlo = lock(&self.monte_carlo);
            let regressions = lock(&self.regressions);
            let auto_tunes = lock(&self.auto_tunes);
            self.tasks.close();
            self.stopping.cancel();
            active.values().for_each(|run| run.cancel.cancel());
            sweeps.values().for_each(|sweep| sweep.cancel.cancel());
            monte_carlo.values().for_each(|run| run.cancel.cancel());
            regressions.values().for_each(|run| run.cancel.cancel());
            auto_tunes.values().for_each(|tune| tune.cancel.cancel());
        }
        self.stop_watching();
        self.tasks.wait().await;
        // They belong to whoever asked for them, but their containers would outlive the application.
        let jobs = [
            &self.simulating,
            &self.comparing,
            &self.proving,
            &self.powering,
            &self.packing,
            &self.cosimulating,
        ];
        let analog = self.analog.all().map(|(_, jobs)| jobs);
        let ended: Vec<CancellationToken> = jobs
            .into_iter()
            .chain(analog)
            .flat_map(|jobs| {
                lock(jobs)
                    .values()
                    .map(|job| job.ended.clone())
                    .collect::<Vec<_>>()
            })
            .collect();
        let all_ended = async {
            for job in &ended {
                job.cancelled().await;
            }
        };
        let _ = tokio::time::timeout(CANCEL_WAIT, all_ended).await;
        self.containers.shutdown().await;
    }
}

/// Like [`openhighway_rtl::preflight`], which only knows the settings of digital projects. For others, the
/// backend checks them.
fn check_project(
    workspace: &Workspace,
    request: &PreflightRequest,
    backend: Option<&dyn ExecutableBackend>,
) -> Result<PreflightResponse> {
    let mut response = openhighway_rtl::preflight(workspace, request)?;
    let project = &request.project;
    let is_digital = project.domain == DesignDomain::Digital && !is_simulated_circuit(project);
    let Some(backend) = backend.filter(|_| !is_digital) else {
        return Ok(response);
    };
    let checked = backend
        .generate_config(project)
        .and_then(|_| backend.check_files(project, workspace));
    let issues = match checked {
        Ok(()) => backend.find_mistakes(project, workspace),
        Err(e) => vec![PreflightIssue {
            severity: DiagnosticSeverity::Error,
            code: "invalid_config".into(),
            title: "Setting is not valid".into(),
            detail: match e {
                CoreError::Config(detail) => detail,
                e => e.to_string(),
            },
            quick_fix: None,
        }],
    };
    let is_error = |issue: &PreflightIssue| issue.severity == DiagnosticSeverity::Error;
    response.ready &= !issues.iter().any(is_error);
    response.issues.extend(issues);
    Ok(response)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

async fn save_record(workspace_root: PathBuf, record: RunRecord) -> Result<()> {
    blocking(move || append_run(&workspace_root, &record)).await
}

/// An id that is unique among all applications that were started at different times.
pub(crate) fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "{prefix}-{}-{}",
        Utc::now().format("%Y%m%dT%H%M%S%3f"),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}
