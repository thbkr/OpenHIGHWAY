//! Invariant #2: `ExecutionRuntime` abstraction hiding Local, Docker, and SSH Remote lab servers.
//!
//! Backends (`backend-orfs`, `backend-librelane`, `backend-spice`) MUST NEVER invoke
//! `std::process::Command` or `std::fs` directly for EDA tool execution; they call this trait
//! so the exact same flow runs locally, inside Docker, or over SSH on a lab Linux server.

use async_trait::async_trait;
use openhighway_core::{CoreError, ExecutionTargetConfig, LogLine, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub mod agent_protocol;
mod console;
mod docker;
mod locate;
mod orphans;
mod process;
#[cfg(windows)]
mod registry;
mod ssh;

pub use console::hide_console_window;
pub use docker::{CONTAINER_WORKSPACE, DockerImageFamily, DockerRuntime};
pub use locate::find_program;
pub use orphans::{ProcessTag, remove_orphaned_containers};
use process::StreamedProcess;
pub use ssh::{SshRemoteRuntime, SshTarget};

#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub program: String,
    pub args: Vec<String>,
    /// Working directory relative to the runtime workspace root.
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub node_id: Option<String>,
    /// Log lines always have the severity `Stdout` or `Stderr` then. Otherwise, those that look like
    /// an error or a warning get that severity, and it is unknown where they were printed.
    pub plain_output: bool,
    /// Cancelling this token stops the command and everything it spawned;
    /// `exec` then returns `CoreError::Cancelled`.
    pub cancel: CancellationToken,
}

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub exit_code: i32,
}

#[async_trait]
pub trait ExecutionRuntime: Send + Sync {
    fn kind_name(&self) -> &'static str;

    /// The workspace root if commands run right there, also if they see it through a mount. `None` if
    /// they run in a copy on another computer.
    fn local_root(&self) -> Option<&Path> {
        None
    }

    /// Verifies that the target (local binary, Docker daemon, or SSH agent) is reachable.
    async fn health_check(&self) -> Result<String>;

    /// Executes a command and streams stdout/stderr lines over `log_tx`.
    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput>;

    /// Writes a UTF-8 file relative to the runtime workspace root.
    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()>;

    /// Reads a UTF-8 file relative to the runtime workspace root.
    async fn read_text_file(&self, relative_path: &str) -> Result<String>;

    /// Makes local project files available to commands run by [`Self::exec`]. Paths are relative
    /// to the workspace root. Returns how many files had to be transferred.
    ///
    /// Runtimes that work on the local workspace directly have nothing to do.
    async fn sync_inputs(&self, _relative_paths: &[String]) -> Result<usize> {
        Ok(0)
    }

    /// Pulls a binary artifact (e.g. `.gds`, `.raw`) to a local cache path for local GPU/CPU rendering.
    async fn fetch_artifact_to_local(&self, remote_rel_path: &str, local_dest: &Path)
    -> Result<()>;
}

/// Factory helper to build the appropriate runtime from a `ProjectManifest`'s target config.
pub fn build_runtime(
    target: &ExecutionTargetConfig,
    local_workspace: PathBuf,
    auto_images: &'static [DockerImageFamily],
) -> Box<dyn ExecutionRuntime> {
    match target {
        ExecutionTargetConfig::Local { .. } => Box::new(LocalRuntime::new(local_workspace)),
        ExecutionTargetConfig::Docker { image, mounts } => Box::new(
            DockerRuntime::new(image.clone(), mounts.clone(), local_workspace)
                .with_auto_images(auto_images),
        ),
        ExecutionTargetConfig::SshRemote {
            host,
            port,
            user,
            remote_workdir,
            apptainer_image,
            slurm_partition,
        } => Box::new(SshRemoteRuntime::new(
            SshTarget {
                host: host.clone(),
                port: *port,
                user: user.clone(),
                remote_workdir: remote_workdir.clone(),
                apptainer_image: apptainer_image.clone(),
                slurm_partition: slurm_partition.clone(),
            },
            local_workspace,
        )),
    }
}

/// Runs EDA tools directly on the host machine.
pub struct LocalRuntime {
    workspace_root: PathBuf,
}

impl LocalRuntime {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { workspace_root }
    }

    fn resolve(&self, relative_path: &str) -> PathBuf {
        self.workspace_root.join(relative_path)
    }
}

#[async_trait]
impl ExecutionRuntime for LocalRuntime {
    fn kind_name(&self) -> &'static str {
        "local"
    }

    fn local_root(&self) -> Option<&Path> {
        Some(&self.workspace_root)
    }

    async fn health_check(&self) -> Result<String> {
        if !self.workspace_root.is_dir() {
            return Err(CoreError::Runtime(format!(
                "workspace directory '{}' does not exist",
                self.workspace_root.display()
            )));
        }
        Ok(format!(
            "Local workspace ready at {}",
            self.workspace_root.display()
        ))
    }

    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        if req.cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let mut cmd = Command::new(&req.program);
        cmd.args(&req.args)
            .current_dir(self.resolve(&req.cwd))
            .envs(&req.env);

        let mut process = StreamedProcess::spawn(cmd, &req.program, &req, log_tx)?;
        tokio::select! {
            output = process.wait() => output,
            _ = req.cancel.cancelled() => {
                process.terminate().await;
                Err(CoreError::Cancelled)
            }
        }
    }

    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()> {
        let full = self.resolve(relative_path);
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(full, content).await?;
        Ok(())
    }

    async fn read_text_file(&self, relative_path: &str) -> Result<String> {
        let full = self.resolve(relative_path);
        Ok(tokio::fs::read_to_string(full).await?)
    }

    async fn fetch_artifact_to_local(
        &self,
        remote_rel_path: &str,
        local_dest: &Path,
    ) -> Result<()> {
        let src = self.resolve(remote_rel_path);
        // Compare real locations: copying a file onto itself would truncate it.
        let same = match tokio::fs::canonicalize(local_dest).await {
            Ok(dest) => tokio::fs::canonicalize(&src).await? == dest,
            Err(_) => false,
        };
        if !same {
            if let Some(parent) = local_dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::copy(src, local_dest).await?;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests;
