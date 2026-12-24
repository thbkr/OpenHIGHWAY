use chrono::Utc;
use openhighway_core::{
    AppEvent, CleanWorkResponse, CoreError, DoctorReport, ExecutionTargetConfig,
    ExtractOdbDefRequest, ExtractOdbDefResponse, ProjectManifest, Result, RtlSimRequest,
    RtlSimResult, RunRecord, SweepRecord, SweepRequest,
};
use openhighway_runtime::{DockerImageFamily, ExecutionRuntime, build_runtime};
use openhighway_workspace::{RunLog, append_run, clean_work_dir};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::ExecutableBackend;
use crate::doctor;
use crate::events::{EventHub, EventStream};
use crate::odb::Extraction;
use crate::rtl_sim::{self, Simulation};
use crate::run::{Run, plan_waves};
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

/// Starts, tracks and cancels flow runs.
pub struct RunManager {
    workspace_root: RwLock<PathBuf>,
    backends: BTreeMap<String, Arc<dyn ExecutableBackend>>,
    hub: Arc<EventHub>,
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    sweeps: ActiveSweeps,
    /// Projects with a running RTL simulation.
    simulating: Projects,
    /// Projects with a database that is being read.
    extracting: Projects,
    /// OpenROAD needs much memory, so databases are read one after the other.
    extraction: tokio::sync::Mutex<()>,
    /// Projects whose results are being deleted.
    pub(crate) cleaning: Projects,
    /// Cancelled on shutdown.
    stopping: CancellationToken,
    tasks: TaskTracker,
}

pub(crate) type Projects = Arc<Mutex<HashSet<String>>>;

/// Releases a project when its simulation or cleanup ends, even if nobody waits for it any more.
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
            simulating: Projects::default(),
            extracting: Projects::default(),
            extraction: tokio::sync::Mutex::default(),
            cleaning: Projects::default(),
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }
    }

    fn workspace_root(&self) -> PathBuf {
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

        let workspace_root = self.workspace_root();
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
        tokio::task::spawn_blocking(move || saved_sweeps(&root, &project_id, active))
            .await
            .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
    }

    /// Simulates a testbench with Icarus Verilog or Verilator and waits for the result. Failures of
    /// the tools are part of it. Dropping the future stops the simulation.
    pub async fn run_rtl_sim(&self, request: RtlSimRequest) -> Result<RtlSimResult> {
        let project_id = request.project.id.clone();
        let simulation = Simulation::new(request, self.workspace_root())?;
        {
            let mut simulating = lock(&self.simulating);
            self.require_not_cleaning(&project_id)?;
            // Simulations of one project share a directory.
            if !simulating.insert(project_id.clone()) {
                return Err(CoreError::Conflict(format!(
                    "project '{project_id}' already has a running simulation"
                )));
            }
        }
        let _simulating = Claim {
            projects: Arc::clone(&self.simulating),
            project_id,
        };
        let started_at = Utc::now();
        let result = simulation.run(&self.stopping, rtl_sim::timeout()).await?;
        let (root, lines) = (
            self.workspace_root(),
            rtl_sim::log_lines(&result, started_at),
        );
        // Nice to have, so a failure does not matter.
        let saved = tokio::task::spawn_blocking(move || {
            RunLog::create(&root, &new_id("sim"))?.append(&lines)
        });
        let _ = saved.await;
        Ok(result)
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

    /// Must be called with the lock of what is about to start, which [`Self::clean_project`] also
    /// takes.
    fn require_not_cleaning(&self, project_id: &str) -> Result<()> {
        if lock(&self.cleaning).contains(project_id) {
            return Err(CoreError::Conflict(format!(
                "the results of project '{project_id}' are being deleted"
            )));
        }
        Ok(())
    }

    /// Deletes the results of a project, by default except for its run history and sweeps. Fails
    /// with `Conflict` while something runs, and nothing can start before it is done.
    pub async fn clean_project(
        &self,
        project_id: String,
        keep_history: bool,
    ) -> Result<CleanWorkResponse> {
        let claim = {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            let simulating = lock(&self.simulating);
            let extracting = lock(&self.extracting);
            let running = if active.values().any(|r| r.project_id == project_id) {
                Some("run")
            } else if sweeps.values().any(|s| s.record.project_id == project_id) {
                Some("sweep")
            } else if simulating.contains(&project_id) {
                Some("simulation")
            } else if extracting.contains(&project_id) {
                Some("extraction of a layout")
            } else {
                None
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
        tokio::task::spawn_blocking(move || clean_work_dir(&root, &claim.project_id, keep_history))
            .await
            .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
    }

    /// Cancels all runs, sweeps and simulations, refuses new ones, and waits until every process has been stopped.
    pub async fn shutdown(&self) {
        {
            let active = lock(&self.active);
            let sweeps = lock(&self.sweeps);
            self.tasks.close();
            self.stopping.cancel();
            active.values().for_each(|run| run.cancel.cancel());
            sweeps.values().for_each(|sweep| sweep.cancel.cancel());
        }
        self.tasks.wait().await;
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

async fn save_record(workspace_root: PathBuf, record: RunRecord) -> Result<()> {
    tokio::task::spawn_blocking(move || append_run(&workspace_root, &record))
        .await
        .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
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
