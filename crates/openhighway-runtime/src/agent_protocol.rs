//! Wire protocol between `SshRemoteRuntime` and the `openhighway-agent` binary.
//!
//! Both directions carry one JSON object per line. File contents follow their JSON line as raw
//! bytes of the announced size, so large layouts are not inflated by an encoding.
//!
//! The agent greets with `Hello`, then answers requests in order. Every request ends with exactly
//! one `Ok` or `Err`; `Exec` sends `Log` lines before that. When its input closes, the agent stops
//! the running command and exits, so a lost connection leaves nothing behind.

use openhighway_core::{CoreError, LogLine, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path};

/// Increased whenever client and agent versions stop understanding each other.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentRequest {
    Ping,
    ProbeHost,
    /// Selects (and creates) the directory that all relative paths refer to. A leading `~/` is
    /// expanded; other relative paths start in the home directory.
    Open {
        workdir: String,
    },
    /// Verifies that commands can be launched with these options.
    Check {
        launch: LaunchOptions,
    },
    Exec(ExecCommand),
    /// Stops the command that is currently running. Ignored otherwise.
    Cancel,
    /// Answers with the SHA-256 of each file, or `null` where there is no such file.
    HashFiles {
        paths: Vec<String>,
    },
    /// Answers with `{"size": n}` followed by `n` raw bytes.
    ReadFile {
        path: String,
    },
    /// Is followed by `size` raw bytes. The file is replaced atomically.
    WriteFile {
        path: String,
        size: u64,
    },
    Shutdown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Relative to the opened working directory.
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub node_id: Option<String>,
    /// See `ExecRequest::plain_output`.
    #[serde(default)]
    pub plain_output: bool,
    #[serde(default)]
    pub launch: LaunchOptions,
}

/// How a command is started on the server. Both options can be combined.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchOptions {
    /// Image file or URI for `apptainer exec` (or `singularity exec`).
    #[serde(default)]
    pub apptainer_image: Option<String>,
    /// Partition for `srun`.
    #[serde(default)]
    pub slurm_partition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AgentResponse {
    Hello {
        agent: String,
        version: String,
        protocol: u32,
    },
    Log {
        line: LogLine,
    },
    Ok {
        payload: serde_json::Value,
    },
    Err {
        message: String,
        /// The request failed because a file does not exist.
        #[serde(default)]
        not_found: bool,
    },
}

/// Accepts only paths that stay inside the working directory.
pub fn check_relative_path(path: &str) -> Result<()> {
    let inside = Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if path.is_empty() || !inside {
        return Err(CoreError::Config(format!(
            "'{path}' is not a path inside the project directory"
        )));
    }
    Ok(())
}

/// SHA-256 of a file in lowercase hex. Blocking.
pub fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(format!("{:x}", hasher.finalize())),
            n => hasher.update(&buf[..n]),
        }
    }
}
