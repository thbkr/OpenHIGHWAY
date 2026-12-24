//! OpenHIGHWAY Rootless Remote Agent (`openhighway-agent`).
//!
//! Deployed as a single static binary to lab Linux servers over SSH (no `sudo` or Docker required).
//! Speaks the protocol of `openhighway_runtime::agent_protocol` over stdin/stdout so the local
//! desktop client executes heavy ORFS / LibreLane / ngspice jobs on the lab server while rendering
//! locally on the laptop GPU/iGPU.

mod launch;

use openhighway_core::{CoreError, LogLine, Result};
use openhighway_hw_probe::{DevicePreference, probe_hardware};
use openhighway_runtime::agent_protocol::{
    AgentRequest, AgentResponse, ExecCommand, PROTOCOL_VERSION, check_relative_path, hash_file,
};
use openhighway_runtime::{ExecOutput, ExecRequest, ExecutionRuntime, LocalRuntime};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::io::{
    AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter, Stdin, Stdout,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() {
    // stdout belongs to the protocol; diagnostics on stderr are shown by the client.
    if let Err(e) = Agent::new().run().await {
        eprintln!("openhighway-agent: {e}");
        std::process::exit(1);
    }
    // Do not wait for the blocking read of stdin that may still be in progress.
    std::process::exit(0);
}

struct Agent {
    input: Input,
    output: BufWriter<Stdout>,
    workdir: Option<PathBuf>,
}

impl Agent {
    fn new() -> Self {
        Self {
            input: Input {
                reader: BufReader::new(tokio::io::stdin()),
                buf: Vec::new(),
                stop: stop_signal(),
            },
            output: BufWriter::new(tokio::io::stdout()),
            workdir: None,
        }
    }

    /// Serves requests until the input closes. Only a broken connection is an error here.
    async fn run(&mut self) -> std::io::Result<()> {
        self.send(&AgentResponse::Hello {
            agent: "openhighway-agent".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            protocol: PROTOCOL_VERSION,
        })
        .await?;
        self.output.flush().await?;

        while let Some(request) = self.input.next().await {
            let result = match request {
                Ok(AgentRequest::Cancel) => continue, // The command had already finished.
                Ok(AgentRequest::Shutdown) => {
                    self.reply(Ok(json!({ "bye": true }))).await?;
                    break;
                }
                Ok(AgentRequest::Exec(command)) => match self.exec(command).await? {
                    Some(result) => result,
                    None => break,
                },
                Ok(AgentRequest::ReadFile { path }) => {
                    self.read_file(&path).await?;
                    continue;
                }
                Ok(AgentRequest::WriteFile { path, size }) => self.write_file(&path, size).await?,
                Ok(request) => self.handle(request).await,
                Err(e) => Err(CoreError::Runtime(format!("invalid agent request: {e}"))),
            };
            self.reply(result).await?;
        }
        Ok(())
    }

    /// Requests with a single reply and without file contents.
    async fn handle(&mut self, request: AgentRequest) -> Result<Value> {
        match request {
            AgentRequest::Ping => Ok(json!({
                "agent": "openhighway-agent",
                "version": env!("CARGO_PKG_VERSION"),
            })),
            AgentRequest::ProbeHost => Ok(serde_json::to_value(probe_hardware(
                DevicePreference::ForceCpu,
            ))?),
            AgentRequest::Open { workdir } => {
                let dir = expand_home(&workdir)?;
                fs::create_dir_all(&dir).await.map_err(|e| {
                    CoreError::Runtime(format!("cannot create '{}': {e}", dir.display()))
                })?;
                let dir = fs::canonicalize(&dir).await?;
                let payload = json!({ "workdir": dir });
                self.workdir = Some(dir);
                Ok(payload)
            }
            AgentRequest::Check { launch } => {
                let workdir = self.workdir()?;
                let launcher = launch::check(&launch, workdir).await?;
                Ok(json!({ "workdir": workdir, "launcher": launcher }))
            }
            AgentRequest::HashFiles { paths } => {
                let files = paths
                    .iter()
                    .map(|p| self.resolve(p))
                    .collect::<Result<Vec<_>>>()?;
                let hashes = tokio::task::spawn_blocking(move || {
                    files.iter().map(|f| hash_file(f).ok()).collect::<Vec<_>>()
                })
                .await
                .map_err(|e| CoreError::Runtime(e.to_string()))?;
                Ok(json!(hashes))
            }
            other => Err(CoreError::Runtime(format!("unexpected request {other:?}"))),
        }
    }

    /// Runs a command while streaming its output. `None` means the client is gone.
    async fn exec(&mut self, command: ExecCommand) -> std::io::Result<Option<Result<Value>>> {
        let prepared = self.workdir().and_then(|dir| {
            check_cwd(&command.cwd)?;
            Ok((dir.to_path_buf(), launch::wrap(&command, dir)?))
        });
        let (workdir, wrapped) = match prepared {
            Ok(prepared) => prepared,
            Err(e) => return Ok(Some(Err(e))),
        };
        let cancel = CancellationToken::new();
        let runtime = LocalRuntime::new(workdir);
        let (log_tx, mut log_rx) = mpsc::channel::<LogLine>(1024);
        let request = ExecRequest {
            program: wrapped.program,
            args: wrapped.args,
            cwd: command.cwd,
            env: wrapped.env,
            node_id: command.node_id,
            plain_output: command.plain_output,
            cancel: cancel.clone(),
        };
        let mut running = std::pin::pin!(runtime.exec(request, log_tx));
        // While stopping after a lost connection, output has nowhere to go.
        let mut connected = true;

        let result = loop {
            tokio::select! {
                Some(line) = log_rx.recv() => {
                    if connected && self.forward(line, log_rx.is_empty()).await.is_err() {
                        connected = false;
                        cancel.cancel();
                    }
                }
                result = &mut running => break result,
                request = self.input.next(), if connected => match request {
                    Some(Ok(AgentRequest::Cancel)) => cancel.cancel(),
                    // Closed, or a client that does not follow the protocol.
                    _ => {
                        connected = false;
                        cancel.cancel();
                    }
                },
            }
        };
        if let (true, Some(job)) = (cancel.is_cancelled(), &wrapped.slurm_job) {
            launch::cancel_job(job).await;
        }
        if !connected {
            return Ok(None);
        }
        while let Ok(line) = log_rx.try_recv() {
            self.forward(line, false).await?;
        }
        Ok(Some(result.map(
            |ExecOutput { exit_code }| json!({ "exit_code": exit_code }),
        )))
    }

    async fn forward(&mut self, line: LogLine, flush: bool) -> std::io::Result<()> {
        self.send(&AgentResponse::Log { line }).await?;
        if flush {
            self.output.flush().await?;
        }
        Ok(())
    }

    async fn read_file(&mut self, path: &str) -> std::io::Result<()> {
        let opened = async {
            let full = self.resolve(path)?;
            let not_found = |e| file_error(path, e);
            let file = fs::File::open(full).await.map_err(not_found)?;
            let metadata = file.metadata().await?;
            if !metadata.is_file() {
                return Err(CoreError::Runtime(format!("'{path}' is not a file")));
            }
            Ok((file, metadata.len()))
        }
        .await;
        let (file, size) = match opened {
            Ok(opened) => opened,
            Err(e) => return self.reply(Err(e)).await,
        };
        self.reply(Ok(json!({ "size": size }))).await?;
        let sent = tokio::io::copy(&mut file.take(size), &mut self.output).await?;
        if sent != size {
            // The announced size cannot be taken back, so the transfer has to be broken off.
            return Err(std::io::Error::other(format!(
                "'{path}' was truncated during transfer"
            )));
        }
        self.output.flush().await
    }

    async fn write_file(&mut self, path: &str, size: u64) -> std::io::Result<Result<Value>> {
        let mut content = (&mut self.input.reader).take(size);
        let written = match self.workdir.as_deref() {
            Some(dir) => store(dir, path, &mut content).await,
            None => Err(no_workdir()),
        };
        // Skip what was not stored: the next request follows after it.
        tokio::io::copy(&mut content, &mut tokio::io::sink()).await?;
        if content.limit() > 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(written.map(|()| json!({ "size": size })))
    }

    fn workdir(&self) -> Result<&Path> {
        self.workdir.as_deref().ok_or_else(no_workdir)
    }

    fn resolve(&self, path: &str) -> Result<PathBuf> {
        check_relative_path(path)?;
        Ok(self.workdir()?.join(path))
    }

    async fn reply(&mut self, result: Result<Value>) -> std::io::Result<()> {
        let response = match result {
            Ok(payload) => AgentResponse::Ok { payload },
            Err(CoreError::NotFound(message)) => AgentResponse::Err {
                message,
                not_found: true,
            },
            // The client adds this prefix itself.
            Err(CoreError::Runtime(message)) => AgentResponse::Err {
                message,
                not_found: false,
            },
            Err(e) => AgentResponse::Err {
                message: e.to_string(),
                not_found: false,
            },
        };
        self.send(&response).await?;
        self.output.flush().await
    }

    async fn send(&mut self, response: &AgentResponse) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(response)?;
        line.push(b'\n');
        self.output.write_all(&line).await
    }
}

struct Input {
    reader: BufReader<Stdin>,
    buf: Vec<u8>,
    stop: CancellationToken,
}

impl Input {
    /// `None` once the input is closed or the agent is told to stop. Cancel-safe: an incomplete
    /// line stays in the buffer for the next call.
    async fn next(&mut self) -> Option<serde_json::Result<AgentRequest>> {
        loop {
            tokio::select! {
                read = self.reader.read_until(b'\n', &mut self.buf) => read.ok()?,
                _ = self.stop.cancelled() => return None,
            };
            let line = std::mem::take(&mut self.buf);
            if !line.ends_with(b"\n") {
                return None;
            }
            if !line.trim_ascii().is_empty() {
                return Some(serde_json::from_slice(&line));
            }
        }
    }
}

/// Commands run in process groups of their own, so they must be stopped when the agent is.
fn stop_signal() -> CancellationToken {
    let stop = CancellationToken::new();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        for kind in [
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::interrupt(),
        ] {
            if let Ok(mut stream) = signal(kind) {
                let stop = stop.clone();
                tokio::spawn(async move {
                    stream.recv().await;
                    stop.cancel();
                });
            }
        }
    }
    stop
}

/// Writes next to the destination first, so readers never see a partial file.
async fn store(
    dir: &Path,
    path: &str,
    content: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<()> {
    check_relative_path(path)?;
    let dest = dir.join(path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).await?;
    }
    let mut partial = dest.clone().into_os_string();
    partial.push(format!(".part-{}", std::process::id()));
    let partial = PathBuf::from(partial);
    let result = async {
        let mut file = fs::File::create(&partial).await?;
        tokio::io::copy(content, &mut file).await?;
        file.flush().await?;
        Ok::<_, std::io::Error>(())
    }
    .await;
    let result = match result {
        Ok(()) => fs::rename(&partial, &dest).await,
        failed => failed,
    };
    if result.is_err() {
        let _ = fs::remove_file(&partial).await;
    }
    result.map_err(|e| CoreError::Runtime(format!("cannot write '{path}': {e}")))
}

fn no_workdir() -> CoreError {
    CoreError::Runtime("no working directory has been opened".into())
}

fn file_error(path: &str, error: std::io::Error) -> CoreError {
    if error.kind() == std::io::ErrorKind::NotFound {
        CoreError::NotFound(format!("'{path}'"))
    } else {
        CoreError::Runtime(format!("cannot read '{path}': {error}"))
    }
}

fn check_cwd(cwd: &str) -> Result<()> {
    if cwd.is_empty() {
        return Ok(());
    }
    check_relative_path(cwd)
}

/// Resolves `~/dir` and relative directories against the home directory.
fn expand_home(path: &str) -> Result<PathBuf> {
    let path = path.trim();
    if path.is_empty() {
        return Err(CoreError::Config(
            "the remote working directory is not set".into(),
        ));
    }
    if path.starts_with('/') {
        return Ok(path.into());
    }
    let relative = if path == "~" {
        ""
    } else {
        path.strip_prefix("~/").unwrap_or(path)
    };
    if relative.starts_with('~') {
        return Err(CoreError::Config(format!(
            "cannot expand '{path}'; use an absolute path"
        )));
    }
    let home = std::env::var_os("HOME")
        .ok_or_else(|| CoreError::Config("HOME is not set on the server".into()))?;
    Ok(Path::new(&home).join(relative))
}
