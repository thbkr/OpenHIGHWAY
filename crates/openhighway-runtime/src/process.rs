//! Child-process supervision shared by `LocalRuntime` and `DockerRuntime`:
//! live line streaming, cancellation, and whole-process-tree teardown.

use chrono::Utc;
use openhighway_core::{CoreError, LogLine, LogSeverity, Result};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::{ExecOutput, ExecRequest, hide_console_window};

/// How long a cancelled process tree gets to exit after SIGTERM before SIGKILL.
pub(crate) const TERMINATE_GRACE: Duration = Duration::from_secs(5);
/// How long to wait for the processes to end after SIGKILL, which takes them a moment.
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(1);
/// How long what a command has left behind may go on writing, such as a `tee` that a shell does not wait for.
#[cfg(unix)]
const LEFTOVER_GRACE: Duration = Duration::from_secs(5);

/// A running child whose stdout/stderr are forwarded line by line to a log channel.
///
/// The child leads its own process group, so stopping it also stops everything it spawned
/// (`make` -> `yosys`/`openroad`). Dropping an unfinished process kills the whole group. What is left of the
/// group when the child ends is stopped too, as if it had run in a container.
pub(crate) struct StreamedProcess {
    child: Child,
    readers: JoinSet<()>,
    pgid: Option<u32>,
}

impl StreamedProcess {
    pub(crate) fn spawn(
        mut cmd: Command,
        program: &str,
        req: &ExecRequest,
        log_tx: mpsc::Sender<LogLine>,
    ) -> Result<Self> {
        // stdin must be closed: EDA shells would otherwise wait on the server's terminal.
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        hide_console_window(cmd.as_std_mut());
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .map_err(|e| CoreError::Runtime(format!("failed to spawn '{program}': {e}")))?;

        let mut readers = JoinSet::new();
        if let Some(out) = child.stdout.take() {
            readers.spawn(forward_lines(
                out,
                LogSeverity::Stdout,
                req.plain_output,
                req.node_id.clone(),
                log_tx.clone(),
            ));
        }
        if let Some(err) = child.stderr.take() {
            readers.spawn(forward_lines(
                err,
                LogSeverity::Stderr,
                req.plain_output,
                req.node_id.clone(),
                log_tx,
            ));
        }

        let pgid = child.id();
        Ok(Self {
            child,
            readers,
            pgid,
        })
    }

    /// Waits for exit and for all output to be forwarded. Nothing of the process group is left afterwards.
    /// Cancel-safe.
    pub(crate) async fn wait(&mut self) -> Result<ExecOutput> {
        let status = self
            .child
            .wait()
            .await
            .map_err(|e| CoreError::Runtime(format!("process wait failed: {e}")))?;
        #[cfg(unix)]
        self.stop_leftovers().await;
        self.drain().await;
        self.pgid = None;
        Ok(ExecOutput {
            exit_code: status.code().unwrap_or(-1),
        })
    }

    /// Ends what the child has left behind. It would keep the output open, so that the command never seemed to
    /// end, or go on unnoticed if it writes elsewhere.
    #[cfg(unix)]
    async fn stop_leftovers(&mut self) {
        // Asked at once, because the number of a group that has ended may be used again.
        if !self.has_group() {
            return;
        }
        let _ = tokio::time::timeout(LEFTOVER_GRACE, self.drain()).await;
        self.signal_group(true);
        self.group_ended().await;
    }

    /// Waits until all output is forwarded.
    async fn drain(&mut self) {
        while self.readers.join_next().await.is_some() {}
    }

    pub(crate) fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Stops the whole process group: SIGTERM, a grace period, then SIGKILL.
    pub(crate) async fn terminate(&mut self) {
        self.signal_group(false);
        let _ = tokio::time::timeout(TERMINATE_GRACE, self.child.wait()).await;
        // Also reaps descendants that outlived the group leader.
        self.signal_group(true);
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        self.group_ended().await;
        self.pgid = None;
        // Forward whatever was already buffered, but never hang on an inherited pipe.
        let _ = tokio::time::timeout(Duration::from_secs(1), self.drain()).await;
        self.readers.abort_all();
    }

    #[cfg(unix)]
    fn signal_group(&self, force: bool) {
        if let Some(pgid) = self.pgid.and_then(|p| i32::try_from(p).ok()) {
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // SAFETY: plain syscall without memory access; the group was created by us at spawn.
            unsafe {
                libc::kill(-pgid, signal);
            }
        }
    }

    #[cfg(not(unix))]
    fn signal_group(&self, _force: bool) {}

    /// Whether any process of the group is left, even if it has only not been reaped yet.
    #[cfg(unix)]
    fn has_group(&self) -> bool {
        let pgid = self.pgid.and_then(|p| i32::try_from(p).ok());
        // SAFETY: plain syscall without memory access, and signal 0 does nothing.
        pgid.is_some_and(|pgid| unsafe { libc::kill(-pgid, 0) } == 0)
    }

    /// Waits until no process of the group is left. Only the group leader is a child of ours, so there is
    /// nothing else that tells when the others have ended.
    #[cfg(unix)]
    async fn group_ended(&self) {
        let ended = async {
            while self.has_group() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        // Zombies count as well. In a container without an init process, nobody may ever reap them.
        let _ = tokio::time::timeout(KILL_GRACE, ended).await;
    }

    #[cfg(not(unix))]
    async fn group_ended(&self) {}
}

impl Drop for StreamedProcess {
    fn drop(&mut self) {
        self.signal_group(true);
    }
}

async fn forward_lines<R: AsyncRead + Unpin>(
    stream: R,
    source: LogSeverity,
    plain: bool,
    node_id: Option<String>,
    log_tx: mpsc::Sender<LogLine>,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    let mut seq = 0u64;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        // Tool logs are not guaranteed to be UTF-8. Decode lossily: stopping at a bad byte
        // would leave the pipe full and block the tool forever.
        let line = String::from_utf8_lossy(&buf);
        // Tools such as LibreLane pad their lines to the width of the terminal.
        let text = line.trim_end().to_string();
        seq += 1;
        // A closed receiver only means nobody is listening; keep draining the pipe.
        let _ = log_tx
            .send(LogLine {
                seq,
                timestamp: Utc::now(),
                node_id: node_id.clone(),
                severity: if plain {
                    source
                } else {
                    classify_severity(&text, source)
                },
                text,
            })
            .await;
    }
}

fn classify_severity(line: &str, fallback: LogSeverity) -> LogSeverity {
    let upper = line.to_ascii_uppercase();
    let upper = without_time(&upper);
    if is_only_a_step(upper) {
        LogSeverity::Warning
    } else if upper.contains("[ERROR")
        || upper.starts_with("ERROR:")
        || upper.starts_with("ERROR  ")
    {
        LogSeverity::Error
    } else if upper.contains("[WARNING")
        || upper.starts_with("WARNING:")
        || upper.starts_with("WARNING  ")
    {
        LogSeverity::Warning
    } else {
        fallback
    }
}

/// ngspice prints `Error: -0.017592 out of range for sqrt` for every voltage that it tries and that an expression does
/// not allow. It goes on with others, and most simulations succeed. If none is found, another error says so.
fn is_only_a_step(upper: &str) -> bool {
    let message = upper.strip_prefix("ERROR:");
    message.is_some_and(|message| message.contains(" OUT OF RANGE FOR "))
}

/// Drops the time in front of LibreLane messages: `[13:05:59] WARNING  3 lint warnings`.
fn without_time(line: &str) -> &str {
    let time = |t: &str| t.len() == 8 && t.chars().all(|c| c.is_ascii_digit() || c == ':');
    match line.strip_prefix('[').and_then(|l| l.split_once(']')) {
        Some((prefix, message)) if time(prefix) => message.trim_start(),
        _ => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_openroad_and_yosys_prefixes() {
        let c = |l| classify_severity(l, LogSeverity::Stdout);
        assert_eq!(c("[ERROR GRT-0119] congestion"), LogSeverity::Error);
        assert_eq!(c("[WARNING STA-0441] x"), LogSeverity::Warning);
        assert_eq!(c("Warning: wire unused"), LogSeverity::Warning);
        assert_eq!(c("0 errors found"), LogSeverity::Stdout);
    }

    #[test]
    fn voltages_that_ngspice_only_tries_are_no_errors() {
        // Printed by ngspice 47.
        let c = |l| classify_severity(l, LogSeverity::Stdout);
        for line in [
            "Error: -0.017592 out of range for sqrt",
            "Error: argument out of range for log",
        ] {
            assert_eq!(c(line), LogSeverity::Warning, "{line}");
        }
        for line in [
            "Error: parameter value out of range or the wrong type",
            "Error: unknown subckt: x1 a b ota",
        ] {
            assert_eq!(c(line), LogSeverity::Error, "{line}");
        }
    }

    #[test]
    fn classifies_librelane_messages() {
        let c = |l| classify_severity(l, LogSeverity::Stdout);
        assert_eq!(c("[13:05:59] ERROR    DRC failed"), LogSeverity::Error);
        assert_eq!(
            c("[13:05:59] WARNING  3 lint warnings"),
            LogSeverity::Warning
        );
        assert_eq!(c("[13:05:59] INFO     no error"), LogSeverity::Stdout);
        assert_eq!(c("[13:05:59] VERBOSE  Running"), LogSeverity::Stdout);
    }
}
