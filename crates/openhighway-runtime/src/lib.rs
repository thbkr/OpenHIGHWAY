//! Invariant #2: `ExecutionRuntime` abstraction hiding Local, Docker, and SSH Remote lab servers.
//!
//! Backends (`backend-orfs`, `backend-librelane`, `backend-spice`) MUST NEVER invoke
//! `std::process::Command` or `std::fs` directly for EDA tool execution; they call this trait
//! so the exact same flow runs locally, inside Docker, or over SSH on a lab Linux server.

use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::{CoreError, ExecutionTargetConfig, LogLine, LogSeverity, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub node_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub exit_code: i32,
}

#[async_trait]
pub trait ExecutionRuntime: Send + Sync {
    fn kind_name(&self) -> &'static str;

    /// Verifies that the target (local binary, Docker daemon, or SSH agent) is reachable.
    async fn health_check(&self) -> Result<String>;

    /// Executes a command and streams stdout/stderr lines over `log_tx`.
    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput>;

    /// Writes a UTF-8 file relative to the runtime workspace root.
    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()>;

    /// Reads a UTF-8 file relative to the runtime workspace root.
    async fn read_text_file(&self, relative_path: &str) -> Result<String>;

    /// Pulls a binary artifact (e.g. `.gds`, `.raw`) to a local cache path for local GPU/CPU rendering.
    async fn fetch_artifact_to_local(&self, remote_rel_path: &str, local_dest: &Path)
        -> Result<()>;
}

/// Factory helper to build the appropriate runtime from a `ProjectManifest`'s target config.
pub fn build_runtime(
    target: &ExecutionTargetConfig,
    local_workspace: PathBuf,
) -> Box<dyn ExecutionRuntime> {
    match target {
        ExecutionTargetConfig::Local { .. } => Box::new(LocalRuntime::new(local_workspace)),
        ExecutionTargetConfig::Docker { image, mounts } => Box::new(DockerRuntime {
            image: image.clone(),
            mounts: mounts.clone(),
            local_workspace,
        }),
        ExecutionTargetConfig::SshRemote {
            host,
            port,
            user,
            remote_workdir,
            apptainer_image,
            slurm_partition,
        } => Box::new(SshRemoteRuntime {
            host: host.clone(),
            port: *port,
            user: user.clone(),
            remote_workdir: remote_workdir.clone(),
            apptainer_image: apptainer_image.clone(),
            slurm_partition: slurm_partition.clone(),
        }),
    }
}

/// Runs EDA tools directly on the host machine.
pub struct LocalRuntime {
    workspace_root: PathBuf,
    seq: AtomicU64,
}

impl LocalRuntime {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            seq: AtomicU64::new(1),
        }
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

    async fn health_check(&self) -> Result<String> {
        Ok(format!(
            "Local workspace ready at {}",
            self.workspace_root.display()
        ))
    }

    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        let mut cmd = Command::new(&req.program);
        cmd.args(&req.args)
            .current_dir(self.resolve(&req.cwd))
            .envs(&req.env)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            CoreError::Runtime(format!("failed to spawn '{}': {}", req.program, e))
        })?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let node_id_out = req.node_id.clone();
        let tx_out = log_tx.clone();
        let out_task = tokio::spawn(async move {
            if let Some(out) = stdout {
                let mut lines = BufReader::new(out).lines();
                let mut idx = 0u64;
                while let Ok(Some(line)) = lines.next_line().await {
                    idx += 1;
                    let _ = tx_out
                        .send(LogLine {
                            seq: idx,
                            timestamp: Utc::now(),
                            node_id: node_id_out.clone(),
                            severity: classify_severity(&line, LogSeverity::Stdout),
                            text: line,
                        })
                        .await;
                }
            }
        });

        let node_id_err = req.node_id.clone();
        let tx_err = log_tx;
        let err_task = tokio::spawn(async move {
            if let Some(err) = stderr {
                let mut lines = BufReader::new(err).lines();
                let mut idx = 0u64;
                while let Ok(Some(line)) = lines.next_line().await {
                    idx += 1;
                    let _ = tx_err
                        .send(LogLine {
                            seq: idx,
                            timestamp: Utc::now(),
                            node_id: node_id_err.clone(),
                            severity: classify_severity(&line, LogSeverity::Stderr),
                            text: line,
                        })
                        .await;
                }
            }
        });

        let status = child
            .wait()
            .await
            .map_err(|e| CoreError::Runtime(format!("process wait failed: {}", e)))?;
        let _ = out_task.await;
        let _ = err_task.await;
        self.seq.fetch_add(1, Ordering::Relaxed);

        Ok(ExecOutput {
            exit_code: status.code().unwrap_or(-1),
        })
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
        if src != local_dest {
            if let Some(parent) = local_dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::copy(src, local_dest).await?;
        }
        Ok(())
    }
}

/// Runs EDA tools inside a local Docker container (e.g., `openroad/orfs`, `hpretl/iic-osic-tools`).
/// TODO(Claude): Implement container lifecycle via `bollard` or `docker` CLI with bind mounts & cancellation.
pub struct DockerRuntime {
    pub image: String,
    pub mounts: Vec<String>,
    pub local_workspace: PathBuf,
}

#[async_trait]
impl ExecutionRuntime for DockerRuntime {
    fn kind_name(&self) -> &'static str {
        "docker"
    }

    async fn health_check(&self) -> Result<String> {
        Ok(format!(
            "Docker runtime configured for image '{}' (TODO: verify daemon & image)",
            self.image
        ))
    }

    async fn exec(&self, req: ExecRequest, _log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        Err(CoreError::Runtime(format!(
            "DockerRuntime::exec not yet implemented (image='{}', program='{}')",
            self.image, req.program
        )))
    }

    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()> {
        let full = self.local_workspace.join(relative_path);
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(full, content).await?;
        Ok(())
    }

    async fn read_text_file(&self, relative_path: &str) -> Result<String> {
        Ok(tokio::fs::read_to_string(self.local_workspace.join(relative_path)).await?)
    }

    async fn fetch_artifact_to_local(
        &self,
        remote_rel_path: &str,
        local_dest: &Path,
    ) -> Result<()> {
        let src = self.local_workspace.join(remote_rel_path);
        if src != local_dest {
            tokio::fs::copy(src, local_dest).await?;
        }
        Ok(())
    }
}

/// Runs EDA tools on a remote lab Linux server over SSH using the rootless `openhighway-agent` binary.
/// Supports native lab installs, Apptainer/Singularity, and Slurm job submission.
/// TODO(Claude): Implement SSH multiplexing + JSON-RPC stdio bridge to `apps/remote-agent`.
pub struct SshRemoteRuntime {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub remote_workdir: String,
    pub apptainer_image: Option<String>,
    pub slurm_partition: Option<String>,
}

#[async_trait]
impl ExecutionRuntime for SshRemoteRuntime {
    fn kind_name(&self) -> &'static str {
        "ssh_remote"
    }

    async fn health_check(&self) -> Result<String> {
        Ok(format!(
            "SSH remote target {}@{}:{} (workdir: {}) — TODO: connect to openhighway-agent",
            self.user, self.host, self.port, self.remote_workdir
        ))
    }

    async fn exec(&self, req: ExecRequest, _log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        Err(CoreError::Runtime(format!(
            "SshRemoteRuntime::exec not yet implemented (host='{}', program='{}')",
            self.host, req.program
        )))
    }

    async fn write_text_file(&self, relative_path: &str, _content: &str) -> Result<()> {
        Err(CoreError::Runtime(format!(
            "SshRemoteRuntime::write_text_file not yet implemented ('{}')",
            relative_path
        )))
    }

    async fn read_text_file(&self, relative_path: &str) -> Result<String> {
        Err(CoreError::Runtime(format!(
            "SshRemoteRuntime::read_text_file not yet implemented ('{}')",
            relative_path
        )))
    }

    async fn fetch_artifact_to_local(
        &self,
        remote_rel_path: &str,
        _local_dest: &Path,
    ) -> Result<()> {
        Err(CoreError::Runtime(format!(
            "SshRemoteRuntime::fetch_artifact_to_local not yet implemented ('{}')",
            remote_rel_path
        )))
    }
}

fn classify_severity(line: &str, fallback: LogSeverity) -> LogSeverity {
    let upper = line.to_ascii_uppercase();
    if upper.contains("[ERROR") || upper.starts_with("ERROR:") {
        LogSeverity::Error
    } else if upper.contains("[WARNING") || upper.starts_with("WARNING:") {
        LogSeverity::Warning
    } else {
        fallback
    }
}
