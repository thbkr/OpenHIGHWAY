//! Containers that stay between commands. Starting one takes longer than many of the commands, so the
//! first command starts a container that only sleeps, and later ones with the same image, workspace and
//! mounts run in it with `docker exec`.
//!
//! Containers end with the last [`Arc`] to their [`WarmContainers`], or when no command has used them
//! for a while. Those of applications that were killed are removed like all others, see
//! [`crate::orphans`].

use openhighway_core::{CoreError, Result};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};
use tokio::process::Command;

use crate::docker::{
    ContainerGuard, docker, has_started_containers, removals_done, remove_in_background,
    unique_container_name,
};
use crate::process::{StreamedProcess, TERMINATE_GRACE};
use crate::{ExecOutput, ExecRequest, hide_console_window, locate};

/// Any value but an empty one or `0` gives every command a container of its own.
const DISABLE_VARIABLE: &str = "OPENHIGHWAY_DISABLE_WARM_DOCKER";
/// How long a container is kept when no command runs in it.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long starting a container may take before the command gets one of its own.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long no other one is started after that has failed.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// How long Docker may take to remove containers when the application ends.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the client may take to notice that its command was stopped.
const CLIENT_GRACE: Duration = Duration::from_secs(3);

/// What a container does until it is removed. Old versions of BusyBox do not know `infinity`.
pub(crate) const SLEEP: &str = "sleep infinity || while sleep 86400; do :; done";
/// Fails in images without the programs that the scripts below need.
const PROBE: &str = "for tool in env grep kill mkdir rm date; do \
                     command -v \"$tool\" >/dev/null || exit 1; done; \
                     : >/tmp/.openhighway-probe && rm -f /tmp/.openhighway-probe && [ -r /proc/self/environ ]";
static RUN: LazyLock<String> = LazyLock::new(|| {
    without_comments(concat!(
        include_str!("warm/processes.sh"),
        include_str!("warm/command.sh")
    ))
});
static STOP: LazyLock<String> = LazyLock::new(|| {
    without_comments(concat!(
        include_str!("warm/processes.sh"),
        include_str!("warm/stop.sh")
    ))
});

/// Every command line has the script, so it is kept short.
fn without_comments(script: &str) -> String {
    let lines = script.lines().map(str::trim);
    let code = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    code.collect::<Vec<_>>().join("\n")
}

/// Whether commands may share a container.
pub(crate) fn is_enabled() -> bool {
    !is_set(&std::env::var_os(DISABLE_VARIABLE).unwrap_or_default())
}

fn is_set(value: &OsStr) -> bool {
    !value.is_empty() && value != "0"
}

/// Commands share a container if all of this is the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WarmKey {
    /// The same one can have several names, and another one can be pulled under any of them.
    image_id: String,
    workspace: PathBuf,
    /// Sorted, and without those that are given twice.
    mounts: Vec<String>,
    user: String,
    /// Variables of the container itself. Commands have others.
    env: Vec<String>,
    /// Tells directories with the same path apart. A container keeps the one that it was started with,
    /// even if that is deleted and created again.
    identities: Vec<Option<Identity>>,
}

/// The number of a file and its device, and when it was created, as far as the system tells them.
type Identity = ((u64, u64), Option<SystemTime>);

impl WarmKey {
    /// None if there is no such workspace.
    pub(crate) fn new(
        image_id: &str,
        workspace: &Path,
        mounts: &[String],
        user: String,
        env: Vec<String>,
    ) -> Option<Self> {
        let workspace = std::fs::canonicalize(workspace).ok()?;
        let mounts = normalized(mounts);
        let sources = mounts.iter().map(|mount| host_path(mount));
        let identities = std::iter::once(Some(workspace.as_path()))
            .chain(sources)
            .map(|path| path.and_then(identity))
            .collect();
        Some(Self {
            image_id: image_id.into(),
            workspace,
            mounts,
            user,
            env,
            identities,
        })
    }

    pub(crate) fn mounts(&self) -> &[String] {
        &self.mounts
    }

    /// Whether nobody can ask for a container with the other key any more, because a directory or the
    /// image with this name was replaced.
    fn replaces(&self, other: &Self, has_same_name: bool) -> bool {
        let is_there = self.workspace == other.workspace
            && self.mounts == other.mounts
            && self.user == other.user
            && self.env == other.env;
        let is_same = self.image_id == other.image_id;
        is_there && self != other && (is_same || has_same_name)
    }
}

fn normalized(mounts: &[String]) -> Vec<String> {
    let mut mounts: Vec<String> = mounts
        .iter()
        .map(|mount| mount.trim().to_string())
        .filter(|mount| !mount.is_empty())
        .collect();
    mounts.sort();
    mounts.dedup();
    mounts
}

/// The path in front of a mount such as `/pdk:/pdk:ro` or `C:\pdk:/pdk`. None for a named volume.
fn host_path(mount: &str) -> Option<&Path> {
    let bytes = mount.as_bytes();
    let has_drive = cfg!(windows)
        && bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let start = if has_drive { 2 } else { 0 };
    let end = start + mount[start..].find(':')?;
    Some(Path::new(&mount[..end])).filter(|path| path.is_absolute())
}

/// Numbers of files are used again, so they are not enough.
fn identity(path: &Path) -> Option<Identity> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let file = (0, 0);
    Some((file, metadata.created().ok()))
}

/// The containers of this application that wait for commands.
pub struct WarmContainers {
    docker_bin: PathBuf,
    idle_timeout: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    slots: HashMap<WarmKey, Slot>,
    /// Containers that get no new commands, with the number of those that still run in them.
    retired: HashMap<String, usize>,
    /// The application is ending.
    is_closed: bool,
    has_reaper: bool,
}

/// Held while a container is started, so that others wait for the same one.
type StartLock = Arc<tokio::sync::Mutex<()>>;

#[derive(Default)]
struct Slot {
    starting: StartLock,
    container: Option<Container>,
    failed_at: Option<Instant>,
}

struct Container {
    name: String,
    /// Name of its image.
    image: String,
    /// Commands that run in it.
    busy: usize,
    idle_since: Instant,
}

impl WarmContainers {
    /// Those of this application. They are removed when nobody holds them any more.
    pub fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<WarmContainers>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = shared.upgrade().filter(|warm| !warm.state().is_closed) {
            return open;
        }
        let warm = Self::new(locate::docker(), IDLE_TIMEOUT);
        *shared = Arc::downgrade(&warm);
        warm
    }

    pub(crate) fn new(docker_bin: PathBuf, idle_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            docker_bin,
            idle_timeout,
            state: Mutex::default(),
        })
    }

    /// Removes all containers with everything that runs in them, and waits for it. No others are
    /// started afterwards.
    pub async fn shutdown(&self) {
        let (containers, starting) = self.close();
        let removed = async {
            if !containers.is_empty() {
                let names = containers.iter().map(String::as_str);
                let args: Vec<&str> = ["rm", "-f", "-v"].into_iter().chain(names).collect();
                let _ = docker(&self.docker_bin, &args).await;
            }
            // Those that are being started are removed as soon as that is done.
            for start in starting {
                let _done = start.lock().await;
            }
            // Those that nobody needed any more before.
            removals_done().await;
        };
        let _ = tokio::time::timeout(REMOVE_TIMEOUT, removed).await;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the containers that have to be removed, and the locks of those that are being started.
    fn close(&self) -> (Vec<String>, Vec<StartLock>) {
        let mut state = self.state();
        state.is_closed = true;
        let mut containers: Vec<String> = std::mem::take(&mut state.retired).into_keys().collect();
        let mut starting = Vec::new();
        for slot in std::mem::take(&mut state.slots).into_values() {
            containers.extend(slot.container.map(|container| container.name));
            starting.push(slot.starting);
        }
        (containers, starting)
    }

    /// Reserves a container that runs, and starts one if there is none. None if that is not possible.
    /// `run_args` are those of `docker run -d` for a container with some name.
    pub(crate) async fn lease<F>(
        self: &Arc<Self>,
        key: &WarmKey,
        image: &str,
        run_args: F,
    ) -> Option<Lease>
    where
        F: Fn(&str) -> Vec<String>,
    {
        // One that was just started may end at once, but not again and again.
        for _ in 0..3 {
            if let Some(lease) = self.reserve(key) {
                if lease.is_running().await {
                    return Some(lease);
                }
                lease.retire();
                continue;
            }
            let name = unique_container_name();
            let args = run_args(&name);
            let container = Container {
                name,
                image: image.into(),
                busy: 0,
                idle_since: Instant::now(),
            };
            let (warm, key) = (Arc::clone(self), key.clone());
            // It goes on for the next command if this one is cancelled in the meantime.
            let started = tokio::spawn(async move { warm.start(key, container, args).await });
            if !started.await.unwrap_or(false) {
                return None;
            }
        }
        None
    }

    fn reserve(self: &Arc<Self>, key: &WarmKey) -> Option<Lease> {
        let mut state = self.state();
        let container = state.slots.get_mut(key)?.container.as_mut()?;
        container.busy += 1;
        Some(Lease {
            warm: Arc::clone(self),
            key: key.clone(),
            container: container.name.clone(),
        })
    }

    /// Starts a container unless another command has just done so. Tells whether there is one now.
    async fn start(self: Arc<Self>, key: WarmKey, container: Container, args: Vec<String>) -> bool {
        let starting = {
            let mut state = self.state();
            if state.is_closed {
                return false;
            }
            Arc::clone(&state.slots.entry(key.clone()).or_default().starting)
        };
        let _alone = starting.lock().await;
        {
            let state = self.state();
            let slot = state.slots.get(&key);
            if slot.is_some_and(|slot| slot.container.is_some()) {
                return true;
            }
            let failed_at = slot.and_then(|slot| slot.failed_at);
            if state.is_closed || failed_at.is_some_and(|at| at.elapsed() < RETRY_AFTER) {
                return false;
            }
        }

        // Removes it if it cannot be used.
        let name = container.name.clone();
        let mut guard = ContainerGuard::new(&self.docker_bin, &name);
        let started = async {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            docker(&self.docker_bin, &args).await?;
            docker(&self.docker_bin, &["exec", &name, "sh", "-c", PROBE]).await
        };
        let started = tokio::time::timeout(START_TIMEOUT, started).await;
        let is_ready = matches!(started, Ok(Ok(_)));

        if !self.keep(&key, container, is_ready) {
            // Whoever waits for the end of all containers waits for this one as well.
            let _ = docker(&self.docker_bin, &["rm", "-f", "-v", &name]).await;
            guard.disarm();
            return false;
        }
        guard.disarm();
        true
    }

    /// Adds a container that was started. Fails if it is not ready, or too late.
    fn keep(self: &Arc<Self>, key: &WarmKey, mut container: Container, is_ready: bool) -> bool {
        let mut state = self.state();
        if state.is_closed {
            return false;
        }
        let slot = state.slots.entry(key.clone()).or_default();
        if !is_ready {
            slot.failed_at = Some(Instant::now());
            return false;
        }
        let image = container.image.clone();
        container.idle_since = Instant::now();
        slot.failed_at = None;
        slot.container = Some(container);
        let others = state.slots.iter().filter(|(other, slot)| {
            let name = slot.container.as_ref().map(|container| &container.image);
            key.replaces(other, name == Some(&image))
        });
        let replaced: Vec<WarmKey> = others.map(|(other, _)| other.clone()).collect();
        let replaced: Vec<String> = replaced
            .iter()
            .filter_map(|other| state.retire(other, None))
            .collect();
        let needs_reaper = !std::mem::replace(&mut state.has_reaper, true);
        drop(state);
        remove_in_background(&self.docker_bin, &replaced);
        if needs_reaper {
            self.start_reaper();
        }
        true
    }

    /// Removes containers that nobody has used for long. A thread does not depend on a runtime of
    /// Tokio, which may end before the containers do.
    fn start_reaper(self: &Arc<Self>) {
        let warm = Arc::downgrade(self);
        let reaper = move || {
            while let Some(wait) = warm.upgrade().and_then(|warm| warm.remove_idle()) {
                std::thread::sleep(wait);
            }
        };
        let thread = std::thread::Builder::new().name("warm-containers".into());
        if thread.spawn(reaper).is_err() {
            self.state().has_reaper = false;
        }
    }

    /// Returns when to look again, or None if there is nothing left to look after.
    fn remove_idle(&self) -> Option<Duration> {
        let mut state = self.state();
        let mut wait = self.idle_timeout;
        let mut expired = Vec::new();
        state.slots.retain(|_, slot| {
            let Some(container) = &slot.container else {
                // Someone may be starting one.
                let has_failed = slot.failed_at.is_some_and(|at| at.elapsed() < RETRY_AFTER);
                return has_failed || Arc::strong_count(&slot.starting) > 1;
            };
            let idle = container.idle_since.elapsed();
            if container.busy == 0 && idle >= self.idle_timeout {
                expired.push(container.name.clone());
                return false;
            }
            if container.busy == 0 {
                wait = wait.min(self.idle_timeout - idle);
            }
            true
        });
        state.has_reaper = state.slots.values().any(|slot| slot.container.is_some());
        let goes_on = state.has_reaper;
        drop(state);
        remove_in_background(&self.docker_bin, &expired);
        goes_on.then_some(wait)
    }
}

/// Removes the containers of this application, and waits for it. To be called right before it ends: the next one
/// takes containers for abandoned if the process that has started them is gone, see [`crate::orphans`]. Without
/// this, those of a command that has just ended normally would look the same, because Docker takes a moment to
/// remove them.
pub async fn remove_own_containers() {
    if has_started_containers() {
        WarmContainers::shared().shutdown().await;
    }
}

impl Drop for WarmContainers {
    fn drop(&mut self) {
        remove_in_background(&self.docker_bin, &self.close().0);
    }
}

impl State {
    /// Gives a container no new commands. Returns its name if it can be removed right away, because
    /// none runs in it. With a name, only that one is meant.
    fn retire(&mut self, key: &WarmKey, name: Option<&str>) -> Option<String> {
        let slot = self.slots.get_mut(key)?;
        let is_meant = |c: &mut Container| name.is_none_or(|name| c.name == name);
        let container = slot.container.take_if(is_meant)?;
        if container.busy == 0 {
            return Some(container.name);
        }
        self.retired.insert(container.name, container.busy);
        None
    }
}

/// A container that stays at least as long as this exists.
pub(crate) struct Lease {
    warm: Arc<WarmContainers>,
    key: WarmKey,
    container: String,
}

impl Lease {
    /// Not if it was stopped, paused or removed by someone else, or if Docker was started again.
    async fn is_running(&self) -> bool {
        let format = "{{.State.Status}}";
        let args = ["container", "inspect", "--format", format, &self.container];
        let status = docker(&self.warm.docker_bin, &args).await;
        status.is_ok_and(|status| status == "running")
    }

    /// Gives the container no other commands, and removes it after those that run in it now.
    fn retire(self) {
        self.warm.state().retire(&self.key, Some(&self.container));
    }

    /// Runs a command. `prefix` is what the image starts all of its commands with, and `is_exclusive`
    /// tells that several cannot do that at the same time. `options` are those of `docker exec`.
    pub(crate) async fn exec(
        self,
        options: Vec<String>,
        prefix: &[String],
        is_exclusive: bool,
        req: ExecRequest,
        log_tx: tokio::sync::mpsc::Sender<openhighway_core::LogLine>,
    ) -> Result<ExecOutput> {
        let id = command_id();
        let mut cmd = Command::new(&self.warm.docker_bin);
        cmd.arg("exec").args(options).arg(&self.container);
        cmd.args(["sh", "-c", &RUN, "sh", &id]);
        cmd.arg(if is_exclusive { "1" } else { "0" }).args(prefix);
        if is_exclusive {
            cmd.args(["bash", "-c", "exec 9>&-; exec \"$@\"", "bash"]);
        }
        cmd.arg(&req.program).args(&req.args);

        let mut client = StreamedProcess::spawn(cmd, "docker", &req, log_tx)?;
        // The command does not end with its client, so an aborted `exec` must stop it.
        let mut running = RunningCommand {
            lease: Some(self),
            id,
        };
        tokio::select! {
            output = client.wait() => {
                let output = output?;
                let lease = running.lease.take();
                if let Some(lease) = lease.filter(|_| output.exit_code != 0)
                    && !lease.is_running().await
                {
                    lease.retire();
                    // It may have done a part of its work, so it is not run again.
                    return Err(CoreError::Runtime(format!(
                        "the Docker container that '{}' ran in was stopped or removed; run it again to start a new one",
                        req.program
                    )));
                }
                Ok(output)
            }
            _ = req.cancel.cancelled() => {
                running.stop(&mut client).await;
                Err(CoreError::Cancelled)
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.warm.state();
        let slot = state.slots.get_mut(&self.key);
        let container = slot.and_then(|slot| slot.container.as_mut());
        if let Some(container) = container.filter(|c| c.name == self.container) {
            container.busy -= 1;
            container.idle_since = Instant::now();
            return;
        }
        let Some(busy) = state.retired.get_mut(&self.container) else {
            return;
        };
        *busy -= 1;
        if *busy == 0 {
            state.retired.remove(&self.container);
            drop(state);
            remove_in_background(&self.warm.docker_bin, std::slice::from_ref(&self.container));
        }
    }
}

/// Tells commands in a container apart.
fn command_id() -> String {
    let name = unique_container_name();
    name.trim_start_matches(crate::orphans::NAME_PREFIX).into()
}

fn stop_args<'a>(container: &'a str, id: &'a str, grace: &'a str) -> [&'a str; 8] {
    ["exec", container, "sh", "-c", &STOP, "sh", id, grace]
}

/// Stops a command that was not observed to finish.
struct RunningCommand {
    /// None as soon as it has ended.
    lease: Option<Lease>,
    id: String,
}

impl RunningCommand {
    async fn stop(&mut self, client: &mut StreamedProcess) {
        let Some(lease) = &self.lease else { return };
        let grace = TERMINATE_GRACE.as_secs().to_string();
        let args = stop_args(&lease.container, &self.id, &grace);
        let stopped = docker(&lease.warm.docker_bin, &args);
        let stopped = tokio::time::timeout(TERMINATE_GRACE * 4, stopped).await;
        // What the command has printed at last is still on its way.
        let _ = tokio::time::timeout(CLIENT_GRACE, client.wait()).await;
        client.terminate().await;
        let lease = self.lease.take();
        if let Some(lease) = lease.filter(|_| !matches!(stopped, Ok(Ok(_)))) {
            // Then it ends with the container.
            lease.retire();
        }
    }
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        let Some(lease) = self.lease.take() else {
            return;
        };
        let id = std::mem::take(&mut self.id);
        // Off-thread: drop may run on an async worker, or without any runtime at all.
        std::thread::spawn(move || {
            let grace = TERMINATE_GRACE.as_secs().to_string();
            let mut command = std::process::Command::new(&lease.warm.docker_bin);
            let stopped = hide_console_window(&mut command)
                .args(stop_args(&lease.container, &id, &grace))
                .stdin(std::process::Stdio::null())
                .output();
            if !stopped.is_ok_and(|output| output.status.success()) {
                lease.retire();
            }
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
