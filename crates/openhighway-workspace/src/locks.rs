//! Locks between several windows or processes that work with the same project.
//!
//! The operating system releases them when a process ends, however that happens, so that no lock is left behind by
//! a crash. The files themselves stay, because deleting one that somebody is about to lock would allow two owners.

use openhighway_core::{CoreError, Result};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use crate::paths::{WORK_ROOT, project_slug};

/// Where the files are, in the directory for the results of all projects.
pub(crate) const LOCKS_DIR: &str = ".locks";
/// [`require_unlocked`] has the lock for a moment as well.
const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_millis(10);

/// What only one process may do with a project at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exclusive {
    /// A run of the flow or of a corner sweep, which replaces the results of the last one.
    Run,
    Cosimulation,
}

impl Exclusive {
    pub const ALL: [Self; 2] = [Self::Run, Self::Cosimulation];

    fn file_extension(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Cosimulation => "cosim",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Cosimulation => "co-simulation",
        }
    }
}

/// Keeps others from doing the same until it is dropped.
#[derive(Debug)]
pub struct ProjectLock {
    /// None if the file system has no locks, or if the file cannot be created. That is no reason against a run,
    /// which will tell what is wrong with the workspace.
    file: Option<File>,
}

impl Drop for ProjectLock {
    /// Closing the file is not enough: a program that is started at this moment has a copy of it until it runs, and
    /// the next run would be refused for that long.
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

fn open(root: &Path, project_id: &str, extension: &str) -> Option<File> {
    let dir = root.join(WORK_ROOT).join(LOCKS_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.{extension}", project_slug(project_id)));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    options.open(path).ok()
}

/// Reserves a project for what is about to start. Fails with `Conflict` if another process, or another window in this
/// one, is doing that at the moment.
pub fn lock_project(root: &Path, project_id: &str, what: Exclusive) -> Result<ProjectLock> {
    let Some(file) = open(root, project_id, what.file_extension()) else {
        return Ok(ProjectLock { file: None });
    };
    for attempt in 1.. {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if attempt < ATTEMPTS => sleep(PAUSE),
            Err(TryLockError::WouldBlock) => return Err(conflict(project_id, what)),
            Err(TryLockError::Error(_)) => return Ok(ProjectLock { file: None }),
        }
    }
    Ok(ProjectLock { file: Some(file) })
}

/// Fails with `Conflict` while somebody has the lock for a project.
pub fn require_unlocked(root: &Path, project_id: &str, what: Exclusive) -> Result<()> {
    // Nobody has ever had it if there is no such directory, and looking does not have to create it.
    if !root.join(WORK_ROOT).join(LOCKS_DIR).is_dir() {
        return Ok(());
    }
    let Some(file) = open(root, project_id, what.file_extension()) else {
        return Ok(());
    };
    let found = file.try_lock_shared();
    // Gives it back at once, if it was free.
    drop(ProjectLock { file: Some(file) });
    match found {
        Err(TryLockError::WouldBlock) => Err(conflict(project_id, what)),
        _ => Ok(()),
    }
}

fn conflict(project_id: &str, what: Exclusive) -> CoreError {
    let what = what.name();
    CoreError::Conflict(format!(
        "project '{project_id}' already has a {what} in progress in another window or process of OpenHIGHWAY, and both would write to the same files. Wait until it has finished, or stop it there"
    ))
}

/// Waits until no other process changes the history of a project. That only takes a moment.
pub(crate) fn lock_history(root: &Path, project_id: &str) -> ProjectLock {
    let file = open(root, project_id, "history");
    ProjectLock {
        file: file.filter(|file| file.lock().is_ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_has_a_project() {
        let name = format!("openhighway-locks-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let lock = |id: &str, what| lock_project(&root, id, what);
        let check = |id: &str| require_unlocked(&root, id, Exclusive::Run);
        check("p").unwrap();
        assert!(!root.exists());

        let first = lock("p", Exclusive::Run).unwrap();
        for error in [
            lock("p", Exclusive::Run).unwrap_err(),
            check("p").unwrap_err(),
        ] {
            assert!(matches!(error, CoreError::Conflict(_)), "{error}");
            let text = error.to_string();
            assert!(
                text.contains("'p' already has a run in progress in another window"),
                "{text}"
            );
        }
        // Everything else can go on.
        let other = lock("q", Exclusive::Run).unwrap();
        let cosim = lock("p", Exclusive::Cosimulation).unwrap();
        drop(first);
        check("p").unwrap();
        let again = lock("p", Exclusive::Run).unwrap();

        // Two that add to the same history have to wait for each other.
        let total = std::sync::Mutex::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        let _guard = lock_history(&root, "p");
                        let old = *total.lock().unwrap();
                        std::thread::yield_now();
                        *total.lock().unwrap() = old + 1;
                    }
                });
            }
        });
        assert_eq!(*total.lock().unwrap(), 80);
        // Windows keeps files that are open.
        drop((other, cosim, again));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Programs that are started at the same moment have a copy of every open file until they run.
    #[cfg(unix)]
    #[test]
    fn a_lock_ends_at_once_while_programs_start() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let name = format!("openhighway-locks-start-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let is_done = AtomicBool::new(false);
        let mut late = 0;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !is_done.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("true").status();
                    }
                });
            }
            for _ in 0..2000 {
                drop(lock_project(&root, "p", Exclusive::Run));
                let file = open(&root, "p", "run").unwrap();
                late += u32::from(file.try_lock().is_err());
                let _ = file.unlock();
            }
            is_done.store(true, Ordering::Relaxed);
        });
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(late, 0);
    }
}
