use chrono::Utc;
use openhighway_core::{
    AppEvent, CoreError, DoctorReport, ExecutionTargetConfig, ProjectManifest, Result, RunRecord,
};
use openhighway_runtime::{ExecutionRuntime, build_runtime};
use openhighway_workspace::append_run;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::ExecutableBackend;
use crate::doctor;
use crate::events::{EventHub, EventStream};
use crate::run::{Run, plan_waves};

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
    tasks: TaskTracker,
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

        let run_id = new_run_id();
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

    /// Cancels all runs, refuses new ones, and waits until every process has been stopped.
    pub async fn shutdown(&self) {
        {
            let active = lock(&self.active);
            self.tasks.close();
            active.values().for_each(|run| run.cancel.cancel());
        }
        self.tasks.wait().await;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

async fn save_record(workspace_root: PathBuf, record: RunRecord) -> Result<()> {
    tokio::task::spawn_blocking(move || append_run(&workspace_root, &record))
        .await
        .unwrap_or_else(|e| Err(CoreError::Runtime(format!("internal error: {e}"))))
}

fn new_run_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "run-{}-{}",
        Utc::now().format("%Y%m%dT%H%M%S%3f"),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}
