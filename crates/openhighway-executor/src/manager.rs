use chrono::Utc;
use openhighway_core::{
    AppEvent, CancelLvsResponse, CancelSimResponse, CleanWorkResponse, CoreError, DeepScanRequest,
    DeepScanResponse, DesignDomain, DiagnosticSeverity, DoctorReport, ExecutionTargetConfig,
    ExtractOdbDefRequest, ExtractOdbDefResponse, LvsResult, MonteCarloRecord, MonteCarloRequest,
    PreflightIssue, PreflightRequest, PreflightResponse, ProjectManifest, Result, RtlLintRequest,
    RtlLintResponse, RtlSimRequest, RtlSimResult, RunLvsRequest, RunRecord,
    SchematicPreviewRequest, SchematicPreviewResponse, SweepRecord, SweepRequest,
};
use openhighway_runtime::{DockerImageFamily, ExecutionRuntime, build_runtime};
use openhighway_workspace::{Workspace, append_run, clean_work_dir, load_runs, set_lvs_errors};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::ExecutableBackend;
use crate::analog::AnalogJobs;
use crate::deep_scan::{DeepScan, native_slang};
use crate::doctor;
use crate::events::{EventHub, EventStream};
use crate::lint::Lint;
use crate::live_log::LiveLog;
use crate::lvs::{self, Lvs};
use crate::monte_carlo::{ActiveMonteCarlo, MonteCarlo, saved_monte_carlo};
use crate::odb::Extraction;
use crate::rtl_sim::{self, Simulation};
use crate::run::{Run, blocking, plan_waves};
use crate::schematic::Preview;
use crate::sweep::{ActiveSweep, ActiveSweeps, Sweep, saved_sweeps};

/// Project directory that relative source paths refer to: `OPENHIGHWAY_WORKSPACE` if set,
/// otherwise the current directory.
pub fn default_workspace_root() -> std::io::Result<PathBuf> {
    match std::env::var_os("OPENHIGHWAY_WORKSPACE") {
        Some(dir) => Ok(dir.into()),
        None => std::env::current_dir(),
    }
}

struct ActiveRun {
    project_id: String,
    cancel: CancellationToken,
}

/// How long a request to cancel a simulation, LVS or Monte Carlo analysis waits for its end.
const CANCEL_WAIT: Duration = Duration::from_secs(15);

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
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    sweeps: ActiveSweeps,
    monte_carlo: ActiveMonteCarlo,
    simulating: ActiveJobs,
    /// Projects with a database that is being read.
    extracting: Projects,
    /// Projects with a layout that is being compared to its netlist.
    comparing: ActiveJobs,
    /// Projects with an analog layout that is being worked on.
    pub(crate) analog: AnalogJobs,
    /// OpenROAD needs much memory, so databases are read one after the other.
    extraction: tokio::sync::Mutex<()>,
    /// Projects whose results are being deleted.
    pub(crate) cleaning: Projects,
    /// Cancelled on shutdown.
    pub(crate) stopping: CancellationToken,
    tasks: TaskTracker,
}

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
        Self {
            workspace_root: RwLock::new(workspace_root),
            backends: backends.into_iter().map(|b| (b.info().id, b)).collect(),
            hub: Arc::new(EventHub::new()),
            active: Arc::default(),
            sweeps: ActiveSweeps::default(),
            monte_carlo: ActiveMonteCarlo::default(),
            simulating: ActiveJobs::default(),
            extracting: Projects::default(),
            comparing: ActiveJobs::default(),
            analog: AnalogJobs::default(),
            extraction: tokio::sync::Mutex::default(),
            cleaning: Projects::default(),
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
        let root = self.workspace_root.write();
        *root.unwrap_or_else(PoisonError::into_inner) = workspace_root;
    }

    /// Checks whether an execution target is ready for a backend, or for any if none is given.
    /// Problems are part of the report. Takes as long as the target needs to answer.
    pub async fn run_doctor(
        &self,
        target: &ExecutionTargetConfig,
        backend_id: Option<&str>,
    ) -> Result<DoctorReport> {
        let backends: Vec<&dyn ExecutableBackend> = match backend_id {
            Some(id) => vec![&**self.backend(id)?],
            None => self.backends().collect(),
        };
        Ok(doctor::examine(target, self.workspace_root(), &backends).await)
    }

    /// All backends, ordered by id.
    pub fn backends(&self) -> impl Iterator<Item = &dyn ExecutableBackend> {
        self.backends.values().map(|b| &**b)
    }

    pub fn backend(&self, id: &str) -> Result<&Arc<dyn ExecutableBackend>> {
        self.backends
            .get(id)
            .ok_or_else(|| CoreError::NotFound(format!("backend '{id}'")))
    }

    /// Like [`openhighway_rtl::preflight`], which only knows the settings of digital projects. For
    /// others, the backend checks them.
    pub fn preflight(
        &self,
        workspace: &Workspace,
        request: &PreflightRequest,
    ) -> Result<PreflightResponse> {
        let mut response = openhighway_rtl::preflight(workspace, request)?;
        let project = &request.project;
        if !matches!(project.domain, DesignDomain::Digital)
            && let Ok(backend) = self.backend(&project.backend_id)
            && let Err(e) = backend
                .generate_config(project)
                .and_then(|_| backend.check_files(project, workspace))
        {
            let detail = match e {
                CoreError::Config(detail) => detail,
                e => e.to_string(),
            };
            response.ready = false;
            response.issues.push(PreflightIssue {
                severity: DiagnosticSeverity::Error,
                code: "invalid_config".into(),
                title: "Setting is not valid".into(),
                detail,
                quick_fix: None,
            });
        }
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
        let backend = self.backend(&project.backend_id)?;
        // Surface configuration mistakes to the caller instead of a run that fails at once.
        backend.generate_config(&project)?;
        let workspace_root = self.workspace_root();
        backend.check_files(&project, &Workspace::open(&workspace_root)?)?;
        let graph = backend.build_flow_graph(&project)?;
        let waves = plan_waves(&graph, target_node_id.as_deref())?;

        let run_id = new_id("run");
        let cancel = CancellationToken::new();
        {
            let mut active = lock(&self.active);
            // Runs of one project share its work directory and would corrupt each other.
            if let Some((id, _)) = active.iter().find(|(_, r)| r.project_id == project.id) {
                return Err(CoreError::Conflict(format!(
                    "project '{}' already has an active run ('{id}')",
                    project.id
                )));
            }
            self.require_not_cleaning(&project.id)?;
            if self.tasks.is_closed() {
                return Err(CoreError::Runtime("shutting down".into()));
            }
            active.insert(
                run_id.clone(),
                ActiveRun {
                    project_id: project.id.clone(),
                    cancel: cancel.clone(),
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

    /// Requests cancellation. The run ends with `RunFinished` once its processes are stopped.
    pub fn cancel_run(&self, run_id: &str) -> Result<()> {
        match lock(&self.active).get(run_id) {
            Some(run) => {
                run.cancel.cancel();
                Ok(())
            }
            None => Err(CoreError::NotFound(format!("active run '{run_id}'"))),
        }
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
        backend.check_files(&request.project, &Workspace::open(&workspace_root)?)?;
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

    /// Simulates a testbench with Icarus Verilog or Verilator and waits for the result. Failures of
    /// the tools are part of it, and so is a cancellation. Its output is published while it runs,
    /// as the log of a run with the id `sim-<project id>`. Dropping the future stops the simulation.
    pub async fn run_rtl_sim(&self, request: RtlSimRequest) -> Result<RtlSimResult> {
        let root = self.workspace_root();
        let simulation = Simulation::new(request, root.clone())?;
        let project_id = simulation.request().project.id.clone();
        let cancel = self.stopping.child_token();
        let _simulating = {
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
        let mut log = LiveLog::create("sim", hub, &project_id, root).await;
        let result = simulation
            .run(&cancel, rtl_sim::timeout(), &mut log)
            .await?;
        if self.stopping.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        Ok(result)
    }

    /// Stops the simulation of a project, and waits until the next one can be started. Tells
    /// whether there was one. Its result says that it was cancelled.
    pub async fn cancel_rtl_sim(&self, project_id: &str) -> CancelSimResponse {
        CancelSimResponse {
            cancelled: cancel_job(&self.simulating, project_id).await,
        }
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
    pub async fn run_lvs(&self, request: RunLvsRequest) -> Result<LvsResult> {
        let root = self.workspace_root();
        let project_id = request.project.id.clone();
        let images = match self.backend(&request.project.backend_id) {
            Ok(backend) => backend.docker_images(),
            Err(_) => DockerImageFamily::EDA,
        };
        let Some(comparison) = Lvs::new(request, root.clone())? else {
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

        let mut result = comparison.run(images, &cancel, &mut log).await?;
        if let Some(run_id) = latest.filter(|_| comparison.is_of_latest_run()) {
            let errors = result.error_count;
            let saved = blocking(move || set_lvs_errors(&root, &project_id, &run_id, errors));
            if let Err(e) = saved.await {
                result.detail += &format!(" The result could not be added to the run history: {e}");
            }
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

    /// Deletes the results of a project, by default except for its history of runs, sweeps and Monte
    /// Carlo analyses. Fails with `Conflict` while something runs, and nothing can start before it is
    /// done.
    pub async fn clean_project(
        &self,
        project_id: String,
        keep_history: bool,
    ) -> Result<CleanWorkResponse> {
        let claim = {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            let monte_carlo = lock(&self.monte_carlo);
            let simulating = lock(&self.simulating);
            let extracting = lock(&self.extracting);
            let comparing = lock(&self.comparing);
            let analog = self.analog.all().map(|(what, jobs)| (what, lock(jobs)));
            let mut analog = analog.iter();
            let running = if active.values().any(|r| r.project_id == project_id) {
                Some("run")
            } else if sweeps.values().any(|s| s.record.project_id == project_id) {
                Some("sweep")
            } else if monte_carlo.values().any(|r| r.project_id == project_id) {
                Some("Monte Carlo analysis")
            } else if simulating.contains_key(&project_id) {
                Some("simulation")
            } else if extracting.contains(&project_id) {
                Some("extraction of a layout")
            } else if comparing.contains_key(&project_id) {
                Some("LVS")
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
            Claim {
                projects: Arc::clone(&self.cleaning),
                project_id,
            }
        };
        let root = self.workspace_root();
        // Goes on if the client disconnects, and so does the claim.
        blocking(move || clean_work_dir(&root, &claim.project_id, keep_history)).await
    }

    /// Cancels everything that runs, refuses new requests, and waits until every process has been
    /// stopped.
    pub async fn shutdown(&self) {
        {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            let monte_carlo = lock(&self.monte_carlo);
            self.tasks.close();
            self.stopping.cancel();
            active.values().for_each(|run| run.cancel.cancel());
            sweeps.values().for_each(|sweep| sweep.cancel.cancel());
            monte_carlo.values().for_each(|run| run.cancel.cancel());
        }
        self.tasks.wait().await;
        // They belong to whoever asked for them, but their containers would outlive the application.
        let jobs = [&self.simulating, &self.comparing];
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
    }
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
