//! `SshRemoteRuntime`: runs commands on a lab server through `openhighway-agent`.
//!
//! The system `ssh` client is used, so keys, jump hosts and aliases from `~/.ssh/config` apply.
//! Every operation talks to an agent process of its own. OpenSSH connection sharing makes that
//! cheap (one login for all of them), and parallel nodes cannot block or break each other.

use async_trait::async_trait;
use openhighway_core::{CoreError, LogLine, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{OnceCell, Semaphore, mpsc};
use tokio::task::JoinHandle;

use crate::agent_protocol::{
    AgentRequest, AgentResponse, ExecCommand, LaunchOptions, PROTOCOL_VERSION, check_relative_path,
    hash_file,
};
use crate::in_use::{Access, explained};
use crate::locate::{self, bundled_locations};
use crate::{ExecOutput, ExecRequest, ExecutionRuntime, hide_console_window};

/// Login and agent start, including slow shell profiles on busy servers.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// A shared connection carries about 10 sessions (`MaxSessions`). Further ones log in separately,
/// and `sshd` drops logins at random if there are more than 10 at the same time (`MaxStartups`).
const PARALLEL_LOGINS: usize = 4;
/// Other users' logins count too, so a login may be dropped regardless.
const LOGIN_ATTEMPTS: u32 = 4;
/// Time for the agent to confirm a cancellation before the connection is cut instead.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(20);
/// Marks our own output among whatever login scripts print.
const MARKER: &str = "openhighway:";
/// An agent on the server that somebody has installed, as shell expressions. `~/.local/bin` is only on the
/// `PATH` of login shells, if at all.
const ON_PATH: &str = "$(command -v openhighway-agent)";
const IN_HOME: &str = "$HOME/.local/bin/openhighway-agent";
/// Has the agents of all platforms that we build it for.
const DOWNLOADS: &str = "https://github.com/thbkr/openhighway/releases";

/// Whether an operation on a server failed before or during the login, so that it may be about the host, its
/// key, or the credentials. Otherwise, logging in has worked, and only what comes after it did not.
pub fn is_login_failure(error: &CoreError) -> bool {
    let CoreError::Runtime(message) = error else {
        return false;
    };
    [NO_CLIENT, LOGIN]
        .iter()
        .any(|start| message.starts_with(start))
}

/// Starts the messages of [`is_login_failure`].
const NO_CLIENT: &str = "failed to run ssh";
const LOGIN: &str = "login";

/// Connection settings of a lab server.
#[derive(Debug, Clone)]
pub struct SshTarget {
    pub host: String,
    /// 22 leaves the choice to the user's SSH configuration.
    pub port: u16,
    /// Blank leaves the choice to the user's SSH configuration.
    pub user: String,
    pub remote_workdir: String,
    pub apptainer_image: Option<String>,
    pub slurm_partition: Option<String>,
}

/// Runs EDA tools on a remote lab Linux server over SSH using the rootless `openhighway-agent`
/// binary, which is installed into the user's cache directory on first use.
/// Supports native lab installs, Apptainer/Singularity, and Slurm job submission.
pub struct SshRemoteRuntime {
    target: SshTarget,
    local_workspace: PathBuf,
    ssh_bin: PathBuf,
    agent_bin: Option<PathBuf>,
    /// Shell expression for the agent's path on the server.
    remote_agent: OnceCell<String>,
    logins: Semaphore,
}

impl SshRemoteRuntime {
    pub fn new(target: SshTarget, local_workspace: PathBuf) -> Self {
        Self {
            target,
            local_workspace,
            ssh_bin: locate::ssh(),
            agent_bin: std::env::var_os("OPENHIGHWAY_AGENT_BIN").map(PathBuf::from),
            remote_agent: OnceCell::new(),
            logins: Semaphore::new(PARALLEL_LOGINS),
        }
    }

    /// Uses a specific `ssh`-compatible executable instead of the installed `ssh`.
    pub fn with_ssh_bin(mut self, ssh_bin: PathBuf) -> Self {
        self.ssh_bin = ssh_bin;
        self
    }

    /// Installs this agent binary on the server, instead of the one of the release package.
    pub fn with_agent_bin(mut self, agent_bin: PathBuf) -> Self {
        self.agent_bin = Some(agent_bin);
        self
    }

    fn launch_options(&self) -> LaunchOptions {
        let set = |o: &Option<String>| {
            o.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        LaunchOptions {
            apptainer_image: set(&self.target.apptainer_image),
            slurm_partition: set(&self.target.slurm_partition),
        }
    }

    /// `ssh` invocation for a remote `sh` script. The script must be a single line without
    /// single quotes or `!`, because the login shell parsing it may be a csh.
    fn ssh(&self, script: &str) -> Result<Command> {
        debug_assert!(!script.contains(['\'', '!', '\n']));
        let (host, user) = (self.target.host.trim(), self.target.user.trim());
        if host.is_empty() || host.starts_with('-') || user.starts_with('-') {
            return Err(CoreError::Config(format!(
                "invalid SSH host '{user}@{host}'"
            )));
        }
        let mut cmd = Command::new(&self.ssh_bin);
        hide_console_window(cmd.as_std_mut());
        cmd.arg("-T");
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut options = vec![
            // There is no terminal to ask for passwords or host key confirmations.
            "BatchMode=yes".to_string(),
            "ConnectTimeout=15".into(),
            "ServerAliveInterval=15".into(),
            "ServerAliveCountMax=4".into(),
        ];
        #[cfg(unix)]
        if let Some(dir) = std::env::var_os("HOME").map(|h| Path::new(&h).join(".ssh"))
            && dir.is_dir()
        {
            options.extend([
                "ControlMaster=auto".into(),
                "ControlPersist=60".into(),
                format!("ControlPath={}/openhighway-%C", dir.display()),
            ]);
        }
        for option in options {
            cmd.args(["-o", &option]);
        }
        if self.target.port != 22 {
            cmd.args(["-p", &self.target.port.to_string()]);
        }
        if !user.is_empty() {
            cmd.args(["-l", user]);
        }
        cmd.args(["--", host, &format!("exec sh -c '{script}'")]);
        // Only the client itself is killed: the shared connection belongs to other sessions too.
        cmd.kill_on_drop(true);
        Ok(cmd)
    }

    fn failure(&self, what: &str, detail: &str) -> CoreError {
        let detail = match detail.trim() {
            "" => "connection closed",
            text => text,
        };
        CoreError::Runtime(format!("{what} on '{}' failed: {detail}", self.target.host))
    }

    /// Runs a script and returns its marked output lines.
    async fn run_script(
        &self,
        what: &str,
        script: &str,
        input: Option<&Path>,
    ) -> Result<Vec<String>> {
        let stdin = match input {
            Some(path) => Stdio::from(std::fs::File::open(path)?),
            None => Stdio::null(),
        };
        let mut child = self
            .ssh(script)?
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CoreError::Runtime(format!("{NO_CLIENT}: {e}")))?;
        let mut stderr = tokio::spawn(tail(child.stderr.take().expect("stderr is piped")));
        let mut stdout = Vec::new();
        let mut stream = child.stdout.take().expect("stdout is piped");
        stream.read_to_end(&mut stdout).await?;
        if !child.wait().await?.success() {
            return Err(self.failure(what, &collect_tail(&mut stderr).await));
        }
        Ok(String::from_utf8_lossy(&stdout)
            .lines()
            .filter_map(|l| l.trim().strip_prefix(MARKER).map(String::from))
            .collect())
    }

    /// Finds the agent on the server, installing it if necessary.
    async fn remote_agent(&self) -> Result<&str> {
        self.remote_agent
            .get_or_try_init(|| self.install_agent())
            .await
            .map(String::as_str)
    }

    async fn install_agent(&self) -> Result<String> {
        let probe = format!(
            "echo \"{MARKER}$(uname -s)-$(uname -m)\"; if [ -n \"{ON_PATH}\" ]; then echo {MARKER}path; elif [ -x \"{IN_HOME}\" ]; then echo {MARKER}home; else echo {MARKER}none; fi"
        );
        let reply = self.run_script(LOGIN, &probe, None).await?;
        let [platform, preinstalled] = &reply[..] else {
            return Err(self.failure(LOGIN, "unexpected reply"));
        };

        let program = std::env::current_exe().ok();
        let Some(local) = self.find_agent_binary(platform, program.as_deref())? else {
            return match preinstalled.as_str() {
                "path" => Ok(ON_PATH.into()),
                "home" => Ok(IN_HOME.into()),
                _ => Err(self.no_agent(platform)),
            };
        };

        // Named by content: always matches this client, and safe with a home directory that is
        // shared between servers.
        let size = std::fs::metadata(&local)?.len();
        let path = local.clone();
        let hash = blocking(move || hash_file(&path)).await?;
        let remote = format!("$HOME/.cache/openhighway/agent-{}", &hash[..16]);
        let check = format!("if [ -x \"{remote}\" ]; then echo {MARKER}ready; fi");
        if self
            .run_script("agent lookup", &check, None)
            .await?
            .is_empty()
        {
            // The size check catches uploads cut short, which look like a normal end of input.
            let upload = format!(
                "umask 077; mkdir -p \"$HOME/.cache/openhighway\" && t=\"{remote}.$$\" && cat > \"$t\" && [ \"$(wc -c < \"$t\")\" -eq {size} ] && chmod 700 \"$t\" && mv -f \"$t\" \"{remote}\""
            );
            self.run_script("agent installation", &upload, Some(&local))
                .await?;
        }
        Ok(remote)
    }

    fn no_agent(&self, platform: &str) -> CoreError {
        CoreError::Runtime(format!(
            "the login on '{}' works, but there is no openhighway-agent for {platform} to install there. Download 'openhighway-agent-{platform}' from the GitHub release page ({DOWNLOADS}) if it is there, or build it with `cargo build --release -p openhighway-agent --target <arch>-unknown-linux-musl`. Then set OPENHIGHWAY_AGENT_BIN to that file, or put it on the server as an executable '~/.local/bin/openhighway-agent'",
            self.target.host
        ))
    }

    /// Agent executable to install, if there is one for the platform of the server: the configured one, or
    /// else that of the release package of `program`, the running one.
    fn find_agent_binary(&self, platform: &str, program: Option<&Path>) -> Result<Option<PathBuf>> {
        if let Some(path) = &self.agent_bin {
            return match elf_platform(path) {
                Some(found) if found == platform => Ok(Some(path.clone())),
                found => Err(CoreError::Config(format!(
                    "agent binary '{}' is for {}, but '{}' is {platform}",
                    path.display(),
                    found.as_deref().unwrap_or("an unknown platform"),
                    self.target.host
                ))),
            };
        }
        // Builds of developers have the second one.
        let names = [
            &*format!("openhighway-agent-{platform}"),
            "openhighway-agent",
        ];
        let mut files = names
            .iter()
            .flat_map(|name| bundled_locations(program, name));
        Ok(files.find(|path| elf_platform(path).as_deref() == Some(platform)))
    }

    /// Starts an agent in the remote working directory.
    async fn connect(&self) -> Result<AgentSession> {
        let agent = self.remote_agent().await?;
        // A login shell makes environment modules and tools from the user's profile available.
        let script = format!(
            "a=\"{agent}\"; if command -v bash >/dev/null 2>&1; then exec bash -lc \"exec \\\"\\$0\\\"\" \"$a\"; fi; exec \"$a\""
        );
        let mut attempt = 1;
        let mut session = loop {
            let permit = self.logins.acquire().await.expect("never closed");
            match self.start_agent(&script).await {
                Ok(session) => break session,
                // Logging in has worked before, so this is not about credentials.
                Err(_) if attempt < LOGIN_ATTEMPTS => {}
                Err(e) => return Err(e),
            }
            drop(permit);
            tokio::time::sleep(Duration::from_millis(300) * attempt).await;
            attempt += 1;
        };
        session
            .call(&AgentRequest::Open {
                workdir: self.target.remote_workdir.clone(),
            })
            .await?;
        Ok(session)
    }

    async fn start_agent(&self, script: &str) -> Result<AgentSession> {
        let mut child = self
            .ssh(script)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CoreError::Runtime(format!("{NO_CLIENT}: {e}")))?;
        let mut session = AgentSession {
            stdin: child.stdin.take().expect("stdin is piped"),
            stdout: BufReader::new(child.stdout.take().expect("stdout is piped")),
            stderr: tokio::spawn(tail(child.stderr.take().expect("stderr is piped"))),
            _child: child,
            buf: Vec::new(),
        };

        let greeting = tokio::time::timeout(CONNECT_TIMEOUT, session.greeting())
            .await
            .map_err(|_| self.failure("agent start", "timed out"))?;
        match greeting {
            Some(PROTOCOL_VERSION) => Ok(session),
            Some(other) => Err(self.failure(
                "agent start",
                &format!("it speaks protocol {other}, expected {PROTOCOL_VERSION}"),
            )),
            None => Err(self.failure("agent start", &session.diagnostics().await)),
        }
    }

    async fn upload(&self, session: &mut AgentSession, path: &str) -> Result<()> {
        let file = tokio::fs::File::open(self.local_workspace.join(path)).await?;
        let size = file.metadata().await?.len();
        session.write_file(path, size, file.take(size)).await
    }
}

#[async_trait]
impl ExecutionRuntime for SshRemoteRuntime {
    fn kind_name(&self) -> &'static str {
        "ssh_remote"
    }

    async fn health_check(&self) -> Result<String> {
        let mut session = self.connect().await?;
        let launch = self.launch_options();
        let info = session.call(&AgentRequest::Check { launch }).await?;
        let host = session.call(&AgentRequest::ProbeHost).await?;
        Ok(format!(
            "SSH server '{}' ready: {} CPUs, {} GiB memory, {}, working directory {}",
            self.target.host,
            host["cpu_logical_cores"],
            host["system_memory_mib"].as_u64().unwrap_or(0) / 1024,
            info["launcher"].as_str().unwrap_or("native tools"),
            info["workdir"]
                .as_str()
                .unwrap_or(&self.target.remote_workdir),
        ))
    }

    async fn exec(&self, req: ExecRequest, log_tx: mpsc::Sender<LogLine>) -> Result<ExecOutput> {
        let cancel = req.cancel.clone();
        let mut session = tokio::select! {
            session = self.connect() => session?,
            _ = cancel.cancelled() => return Err(CoreError::Cancelled),
        };
        let command = AgentRequest::Exec(ExecCommand {
            program: req.program,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            node_id: req.node_id,
            plain_output: req.plain_output,
            launch: self.launch_options(),
        });
        session.send(&command).await?;
        loop {
            let response = tokio::select! {
                response = session.recv() => response?,
                _ = cancel.cancelled() => {
                    let confirmed = async {
                        session.send(&AgentRequest::Cancel).await?;
                        while let AgentResponse::Log { line } = session.recv().await? {
                            let _ = log_tx.send(line).await;
                        }
                        Ok::<_, CoreError>(())
                    };
                    // Without confirmation, closing the connection has the same effect.
                    let _ = tokio::time::timeout(CANCEL_TIMEOUT, confirmed).await;
                    return Err(CoreError::Cancelled);
                }
            };
            match response {
                AgentResponse::Log { line } => {
                    let _ = log_tx.send(line).await;
                }
                other => {
                    let payload = into_payload(other)?;
                    let exit_code = payload["exit_code"].as_i64().unwrap_or(-1);
                    return Ok(ExecOutput {
                        exit_code: i32::try_from(exit_code).unwrap_or(-1),
                    });
                }
            }
        }
    }

    async fn write_text_file(&self, relative_path: &str, content: &str) -> Result<()> {
        let mut session = self.connect().await?;
        session
            .write_file(relative_path, content.len() as u64, content.as_bytes())
            .await
    }

    async fn read_text_file(&self, relative_path: &str) -> Result<String> {
        let mut session = self.connect().await?;
        let mut bytes = Vec::new();
        session.read_file(relative_path, &mut bytes).await?;
        // The same kind of error as for local files.
        String::from_utf8(bytes).map_err(|_| {
            let problem = format!("'{relative_path}' is not UTF-8 text");
            std::io::Error::new(std::io::ErrorKind::InvalidData, problem).into()
        })
    }

    /// Uploads project files whose content differs on the server. Unchanged files keep their
    /// timestamp, so `make` does not rebuild because of them.
    async fn sync_inputs(&self, relative_paths: &[String]) -> Result<usize> {
        // Absolute paths refer to files that are installed on the server, such as PDK views.
        let paths: Vec<String> = relative_paths
            .iter()
            .filter(|p| !p.starts_with('/'))
            .cloned()
            .collect();
        if paths.is_empty() {
            return Ok(0);
        }
        paths.iter().try_for_each(|p| check_relative_path(p))?;

        let mut session = self.connect().await?;
        let request = AgentRequest::HashFiles {
            paths: paths.clone(),
        };
        let remote: Vec<Option<String>> = serde_json::from_value(session.call(&request).await?)?;
        let mut uploaded = 0;
        for (path, remote_hash) in paths.iter().zip(remote) {
            let local = self.local_workspace.join(path);
            let local_hash = match blocking(move || hash_file(&local)).await {
                Ok(hash) => hash,
                // The project may live on the server only.
                Err(_) if remote_hash.is_some() => continue,
                Err(e) => return Err(CoreError::NotFound(format!("source file '{path}': {e}"))),
            };
            if remote_hash.as_ref() != Some(&local_hash) {
                self.upload(&mut session, path).await?;
                uploaded += 1;
            }
        }
        Ok(uploaded)
    }

    async fn fetch_artifact_to_local(
        &self,
        remote_rel_path: &str,
        local_dest: &Path,
    ) -> Result<()> {
        let mut session = self.connect().await?;
        if local_dest.is_file() {
            // Layouts can be huge; do not download the same one again.
            let dest = local_dest.to_path_buf();
            let local_hash = blocking(move || hash_file(&dest)).await?;
            let request = AgentRequest::HashFiles {
                paths: vec![remote_rel_path.into()],
            };
            if session.call(&request).await?[0] == Value::String(local_hash) {
                return Ok(());
            }
        }
        if let Some(parent) = local_dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Readers never see a partial file, also when the connection breaks.
        let mut partial = local_dest.as_os_str().to_owned();
        partial.push(format!(".part-{}", std::process::id()));
        let partial = PathBuf::from(partial);
        let result = async {
            let mut file = tokio::fs::File::create(&partial).await?;
            session.read_file(remote_rel_path, &mut file).await?;
            file.flush().await?;
            drop(file);
            let renamed = tokio::fs::rename(&partial, local_dest).await;
            explained(local_dest, Access::Write, renamed)?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        result
    }
}

/// A running remote agent. Dropping it closes the channel, which makes the agent clean up.
struct AgentSession {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: JoinHandle<String>,
    _child: Child,
    buf: Vec<u8>,
}

impl AgentSession {
    /// Skips login messages. Returns the agent's protocol version, or `None` if it never starts.
    async fn greeting(&mut self) -> Option<u32> {
        while let Ok(Some(line)) = self.read_line().await {
            if let Ok(AgentResponse::Hello { protocol, .. }) = serde_json::from_slice(&line) {
                return Some(protocol);
            }
        }
        None
    }

    /// Cancel-safe: an incomplete line stays in the buffer for the next call.
    async fn read_line(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        self.stdout.read_until(b'\n', &mut self.buf).await?;
        let line = std::mem::take(&mut self.buf);
        Ok(line.ends_with(b"\n").then_some(line))
    }

    async fn recv(&mut self) -> Result<AgentResponse> {
        match self.read_line().await {
            Ok(Some(line)) => Ok(serde_json::from_slice(&line)?),
            _ => Err(self.connection_lost().await),
        }
    }

    async fn send(&mut self, request: &AgentRequest) -> Result<()> {
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        match self.stdin.write_all(&line).await {
            Ok(()) => Ok(()),
            Err(_) => Err(self.connection_lost().await),
        }
    }

    async fn call(&mut self, request: &AgentRequest) -> Result<Value> {
        self.send(request).await?;
        into_payload(self.recv().await?)
    }

    async fn write_file(
        &mut self,
        path: &str,
        size: u64,
        mut content: impl AsyncRead + Unpin,
    ) -> Result<()> {
        self.send(&AgentRequest::WriteFile {
            path: path.into(),
            size,
        })
        .await?;
        let sent = tokio::io::copy(&mut content, &mut self.stdin).await?;
        if sent != size {
            return Err(CoreError::Runtime(format!(
                "'{path}' changed during upload"
            )));
        }
        into_payload(self.recv().await?).map(drop)
    }

    async fn read_file(&mut self, path: &str, dest: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        let reply = self
            .call(&AgentRequest::ReadFile { path: path.into() })
            .await?;
        let size = reply["size"].as_u64().unwrap_or(0);
        let received = tokio::io::copy(&mut (&mut self.stdout).take(size), dest).await?;
        if received != size {
            return Err(self.connection_lost().await);
        }
        Ok(())
    }

    async fn connection_lost(&mut self) -> CoreError {
        let detail = self.diagnostics().await;
        CoreError::Runtime(format!(
            "connection to the server was lost: {}",
            detail.trim()
        ))
    }

    /// What `ssh` or the remote shell said on stderr.
    async fn diagnostics(&mut self) -> String {
        collect_tail(&mut self.stderr).await
    }
}

fn into_payload(response: AgentResponse) -> Result<Value> {
    match response {
        AgentResponse::Ok { payload } => Ok(payload),
        AgentResponse::Err {
            message,
            not_found: true,
        } => Err(CoreError::NotFound(message)),
        AgentResponse::Err { message, .. } => Err(CoreError::Runtime(message)),
        other => Err(CoreError::Runtime(format!(
            "unexpected agent reply: {other:?}"
        ))),
    }
}

/// Reads a stream to its end, keeping the last part.
async fn tail(mut stream: impl AsyncRead + Unpin) -> String {
    const KEEP: usize = 4096;
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    while let Ok(n @ 1..) = stream.read(&mut chunk).await {
        kept.extend_from_slice(&chunk[..n]);
        let excess = kept.len().saturating_sub(KEEP);
        kept.drain(..excess);
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Does not wait for the end of the stream for long: older OpenSSH versions leave it open in the
/// background process that holds the shared connection.
async fn collect_tail(stderr: &mut JoinHandle<String>) -> String {
    match tokio::time::timeout(Duration::from_secs(2), stderr).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
}

/// `uname`-style platform of an ELF executable, e.g. `Linux-x86_64`.
fn elf_platform(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut header = [0u8; 20];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    if !header.starts_with(b"\x7fELF") {
        return None;
    }
    match u16::from_le_bytes([header[18], header[19]]) {
        62 => Some("Linux-x86_64".into()),
        183 => Some("Linux-aarch64".into()),
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests;
