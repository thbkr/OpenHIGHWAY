//! Containers of applications that were killed or have crashed. Nobody stops them any more, so they
//! would go on for hours. The next application that starts removes them.
//!
//! An application that ends normally removes its containers first, see [`crate::remove_own_containers`]. So a
//! container whose process is gone was left behind, unless it is just being removed.

use openhighway_core::{CoreError, Result};
use std::fmt;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::docker::{docker, has_started_containers};
use crate::locate;

/// Containers are called `openhighway-<pid>-<time>-<number>`, with the time and the pid of the
/// application that has started them.
pub(crate) const NAME_PREFIX: &str = "openhighway-";
/// Tells which computer that pid belongs to, because several can share a Docker daemon.
pub(crate) const HOST_LABEL: &str = "openhighway.host";
/// Docker may be about to start, or hang.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long Docker may take for a container that someone else has already asked it to remove. That goes on when an
/// application ends without waiting for it, for example on a second Ctrl+C.
const REMOVAL_GRACE: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// This computer. Processes in a container have pids of their own, so those belong to it.
pub(crate) static HOST: LazyLock<String> = LazyLock::new(|| {
    let name = host_name().unwrap_or_default();
    match std::fs::read_link("/proc/self/ns/pid") {
        Ok(pids) => format!("{name}/{}", pids.display()),
        Err(_) => name,
    }
});

/// Removes the containers of applications that do not run any more, and tells how many there were. Must
/// only be called by an application that is starting. Those of other ones that run are left alone, and
/// so are those that were started from another computer.
pub async fn remove_orphaned_containers() -> Result<usize> {
    let docker_bin = locate::docker();
    let removed = remove_orphans(&docker_bin, REMOVAL_GRACE);
    match tokio::time::timeout(TIMEOUT, removed).await {
        Ok(removed) => removed,
        Err(_) => Err(CoreError::Runtime("Docker does not answer".into())),
    }
}

pub(crate) async fn remove_orphans(docker_bin: &Path, grace: Duration) -> Result<usize> {
    let filter = format!("name=^/?{NAME_PREFIX}");
    let format = format!("{{{{.Names}}}}\t{{{{.Label \"{HOST_LABEL}\"}}}}");
    let list = ["ps", "-a", "--filter", &filter, "--format", &format];
    let abandoned = async || -> Result<Vec<String>> {
        let listing = docker(docker_bin, &list).await?;
        let found = orphans(&listing, &HOST, is_abandoned);
        Ok(found.into_iter().map(String::from).collect())
    };
    let mut found = abandoned().await?;
    // The list is older than the look at the processes: one that has ended in between has removed its containers
    // itself. So only those count that are still there after their process was seen to be gone, and that nobody is
    // removing.
    let start = Instant::now();
    while !found.is_empty() {
        let left = abandoned().await?;
        found.retain(|container| left.contains(container));
        if start.elapsed() >= grace {
            break;
        }
        tokio::time::sleep(POLL_INTERVAL.min(grace)).await;
    }
    let mut removed = 0;
    for container in found {
        // Docker prints the names of those that it has removed, and does not mind any that are gone.
        let names = docker(docker_bin, &["rm", "-f", "-v", &container]).await;
        removed += usize::from(names.is_ok_and(|names| !names.is_empty()));
    }
    Ok(removed)
}

/// Tells in the name of a temporary file which process looks after it: `<computer>-<pid>-<start>`, without
/// any characters that are special to a shell. What is left behind by processes that were killed can be
/// found with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessTag {
    /// Hash of [`HOST`], because a workspace can be shared between computers.
    host: String,
    pid: u32,
    /// Tells processes with the same pid apart.
    start: String,
}

impl ProcessTag {
    /// The one of this process.
    pub fn current() -> &'static Self {
        static CURRENT: LazyLock<ProcessTag> = LazyLock::new(|| {
            // FNV-1a, stable across builds.
            let hash = HOST.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            ProcessTag {
                host: format!("{hash:016x}"),
                pid: std::process::id(),
                start: format!("{:x}", now.map_or(0, |time| time.as_nanos())),
            }
        });
        &CURRENT
    }

    /// Reads the start of a name such as `<tag>-1.sh`.
    pub fn parse(name: &str) -> Option<Self> {
        let mut parts = name.splitn(4, '-');
        let (host, pid, start) = (parts.next()?, parts.next()?, parts.next()?);
        parts.next()?;
        let is_hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
        let pid = pid.parse().ok().filter(|pid| *pid > 0)?;
        (host.len() == 16 && is_hex(host) && is_hex(start)).then(|| Self {
            host: host.into(),
            pid,
            start: start.into(),
        })
    }

    /// Whether the process has ended. `None` if it belongs to another computer, where nobody here can
    /// look.
    pub fn is_gone(&self) -> Option<bool> {
        let current = Self::current();
        if self.host != current.host {
            return None;
        }
        // Another process with this pid cannot run as well.
        Some(match self.pid == current.pid {
            true => self.start != current.start,
            false => !is_alive(self.pid),
        })
    }
}

impl fmt::Display for ProcessTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}", self.host, self.pid, self.start)
    }
}

/// Whether nobody looks after the containers of a process.
fn is_abandoned(pid: u32) -> bool {
    if pid == std::process::id() {
        // An application in a container has the same pid whenever that is started.
        return !has_started_containers();
    }
    !is_alive(pid)
}

/// The containers in a listing of names and hosts that belong to nobody.
fn orphans<'a>(listing: &'a str, host: &str, is_abandoned: impl Fn(u32) -> bool) -> Vec<&'a str> {
    let containers = listing.lines().filter_map(|line| {
        let (name, started_on) = line.split_once('\t').unwrap_or((line, ""));
        let (name, started_on) = (name.trim(), started_on.trim());
        // Earlier versions did not tell.
        let is_here = started_on.is_empty() || started_on == host;
        (is_here && is_abandoned(owner(name)?)).then_some(name)
    });
    containers.collect()
}

/// The pid in the name of a container, if that has exactly the form that [`NAME_PREFIX`] describes.
fn owner(name: &str) -> Option<u32> {
    let mut parts = name.strip_prefix(NAME_PREFIX)?.split('-');
    let (pid, time, number) = (parts.next()?, parts.next()?, parts.next()?);
    let is_ours = parts.next().is_none()
        && u128::from_str_radix(time, 16).is_ok()
        && number.parse::<u64>().is_ok();
    pid.parse().ok().filter(|pid| is_ours && *pid > 0)
}

#[cfg(unix)]
fn is_alive(pid: u32) -> bool {
    let Ok(id) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 is not sent, only whether it could be is checked.
    let exists = unsafe { libc::kill(id, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    exists && !is_zombie(pid)
}

/// Whether a process has ended, but its parent has not asked how yet. Only known on Linux.
#[cfg(unix)]
fn is_zombie(pid: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // The name before the state is in parentheses, and may have some itself.
    let state = stat.rsplit_once(')').map_or("", |(_, rest)| rest.trim());
    state.starts_with(['Z', 'X'])
}

#[cfg(windows)]
fn is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked before it is used, and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            // Any other error means that there is one.
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0;
        let is_known = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        !is_known || code == STILL_ACTIVE as u32
    }
}

#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is as long as told.
    let failed = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0;
    let name = buffer.split(|byte| *byte == 0).next()?;
    (!failed).then(|| String::from_utf8_lossy(name).into_owned())
}

#[cfg(not(unix))]
fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_containers_of_dead_processes_are_orphans() {
        let listing = "openhighway-100-18a2b-0\there\n\
                       openhighway-100-18a2b-12\t\n\
                       openhighway-200-18a2b-0\there\n\
                       openhighway-100-18a2b-1\telsewhere\n\
                       openhighway-300-18a2b-3";
        let found = orphans(listing, "here", |pid| pid != 200);
        assert_eq!(
            found,
            [
                "openhighway-100-18a2b-0",
                "openhighway-100-18a2b-12",
                "openhighway-300-18a2b-3"
            ]
        );
        assert!(orphans("", "here", |_| true).is_empty());
    }

    #[test]
    fn files_of_dead_processes_are_known_by_their_names() {
        let own = ProcessTag::current();
        assert_eq!(
            ProcessTag::parse(&format!("{own}-1.sh")).as_ref(),
            Some(own)
        );
        assert_eq!(own.is_gone(), Some(false));
        let earlier = ProcessTag {
            start: "1".into(),
            ..own.clone()
        };
        assert_eq!(earlier.is_gone(), Some(true));
        let dead = ProcessTag {
            pid: i32::MAX as u32,
            ..own.clone()
        };
        assert_eq!(dead.is_gone(), Some(true));
        let elsewhere = ProcessTag {
            host: "0123456789abcdef".into(),
            ..dead
        };
        assert_eq!(elsewhere.is_gone(), None);
        for name in ["", "a.sh", "x-1-1-1.sh", "0123456789abcdef-0-1-1.sh"] {
            assert_eq!(ProcessTag::parse(name), None, "{name}");
        }
    }

    #[test]
    fn containers_with_other_names_are_left_alone() {
        for name in [
            "openhighway",
            "openhighway-server",
            "openhighway-1",
            "openhighway-1-18a2b",
            "openhighway-x-18a2b-0",
            "openhighway-1-time-0",
            "openhighway-1-18a2b-x",
            "openhighway-1-18a2b-0-db",
            "openhighway-0-18a2b-0",
            "my-openhighway-1-18a2b-0",
        ] {
            assert_eq!(owner(name), None, "{name}");
        }
        assert_eq!(owner("openhighway-4711-18a2b-0"), Some(4711));
    }

    #[test]
    fn knows_which_processes_run() {
        assert!(is_alive(std::process::id()));
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" })
            .arg(if cfg!(windows) { "/c" } else { "-c" })
            .arg("exit")
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!is_alive(pid));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn processes_that_nobody_has_waited_for_are_dead() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let start = std::time::Instant::now();
        while is_alive(child.id()) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        child.wait().unwrap();
    }
}
