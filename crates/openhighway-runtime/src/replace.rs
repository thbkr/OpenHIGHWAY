//! Writes files as new ones. Containers on macOS see the workspace through a shared file system (virtiofs) that
//! remembers the size of a file for about a second. If the file then grows in place, they read only the beginning of
//! it, without any error.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{Access, explained};

/// On Windows, virus scanners and indexers open new files for a moment, and a file that is open cannot be replaced.
const ATTEMPTS: u32 = if cfg!(windows) { 10 } else { 1 };
const PAUSE: Duration = Duration::from_millis(50);

/// When files of a workspace were last replaced or deleted that containers may have seen.
static CHANGES: Mutex<BTreeMap<PathBuf, Instant>> = Mutex::new(BTreeMap::new());

fn changes() -> MutexGuard<'static, BTreeMap<PathBuf, Instant>> {
    CHANGES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(workspace: &Path) -> PathBuf {
    let path = workspace.canonicalize();
    path.or_else(|_| std::path::absolute(workspace))
        .unwrap_or_else(|_| workspace.into())
}

/// Tells that files or directories of a workspace were replaced or deleted without [`replace_file`]. Containers that
/// start a command now must not see the old ones any more.
pub fn files_changed(workspace: &Path) {
    changes().insert(key(workspace), Instant::now());
}

/// How long ago that was the last time.
pub(crate) fn last_change(workspace: &Path) -> Option<Duration> {
    changes().get(&key(workspace)).map(Instant::elapsed)
}

/// Writes a file of a workspace, whose directory is created if it is missing. An existing one is never changed:
/// another file takes its place in one step and gets its permissions. A link stays, and what it leads to is replaced.
pub fn replace_file(workspace: &Path, relative_path: &str, content: &[u8]) -> Result<()> {
    let path = workspace.join(relative_path);
    let replace = || {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if replace(&path, content)? {
            files_changed(workspace);
        }
        Ok(())
    };
    explained(&path, Access::Write, replace())
}

/// Returns whether there was a file with another content.
fn replace(path: &Path, content: &[u8]) -> Result<bool> {
    let is_link = path.symlink_metadata().is_ok_and(|m| m.is_symlink());
    let target = match is_link {
        true => path.canonicalize().unwrap_or_else(|_| path.into()),
        false => path.into(),
    };
    let existing = target.metadata().ok();
    let had_other_content = existing.as_ref().is_some_and(|existing| {
        existing.len() != content.len() as u64
            || std::fs::read(&target).map_or(true, |old| old != content)
    });
    let (temporary, mut file) = create_beside(&target)?;
    let write = || {
        file.write_all(content)?;
        // Only after the content, since the permissions may not allow to write it.
        if let Some(existing) = existing {
            file.set_permissions(existing.permissions())?;
        }
        // Windows does not move open files.
        drop(file);
        move_to(&temporary, &target)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(had_other_content)
}

/// Creates a file next to `path`, whose name nobody else has. The watcher of the workspace ignores it.
fn create_beside(path: &Path) -> Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let number = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!(".openhighway-{}-n{number}.tmp", std::process::id());
        let temporary = path.with_file_name(name);
        let mut options = OpenOptions::new();
        match options.write(true).create_new(true).open(&temporary) {
            Ok(file) => return Ok((temporary, file)),
            // Of another computer, or of a process that had the same number and crashed.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

fn move_to(from: &Path, to: &Path) -> Result<()> {
    let mut attempt = 1;
    loop {
        // Also replaces an existing file on Windows.
        match std::fs::rename(from, to) {
            Err(e) if attempt < ATTEMPTS && e.kind() == ErrorKind::PermissionDenied => {}
            Err(e) if attempt < ATTEMPTS && e.raw_os_error() == Some(32) => {}
            result => return result,
        }
        attempt += 1;
        std::thread::sleep(PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let name = format!("openhighway-replace-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.0).unwrap();
            let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.collect();
            names.sort();
            names
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Whoever has the old file open keeps it, instead of seeing half of the new one. Only Windows may refuse to
    /// replace it, which depends on the file system and on how the file was opened. Then everything stays as it is.
    #[test]
    fn open_files_are_replaced_and_not_changed() {
        let dir = TempDir::new("open");
        let path = dir.0.join("testbench.spice");
        replace(&path, b"short").unwrap();
        let mut old = File::open(&path).unwrap();
        let replaced = replace(&path, b"a longer one");
        assert!(replaced.is_ok() || cfg!(windows), "{replaced:?}");
        let expected = replaced.map_or("short", |_| "a longer one");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        let mut text = String::new();
        std::io::Read::read_to_string(&mut old, &mut text).unwrap();
        assert_eq!(text, "short");
        assert_eq!(dir.names(), ["testbench.spice"]);
    }

    #[test]
    fn files_get_a_new_content() {
        let dir = TempDir::new("content");
        let path = dir.0.join("testbench.spice");
        assert!(!replace(&path, b"short").unwrap(), "there was none");
        assert!(replace(&path, b"a longer one").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"a longer one");
        assert!(!replace(&path, b"a longer one").unwrap(), "the same");
        assert!(
            replace(&path, b"another text").unwrap(),
            "as long as before"
        );
        assert!(replace(&path, b"").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        assert_eq!(dir.names(), ["testbench.spice"]);
    }

    #[test]
    fn failures_leave_nothing_behind() {
        let dir = TempDir::new("failures");
        std::fs::create_dir(dir.0.join("sub")).unwrap();
        // A directory cannot be replaced by a file.
        std::fs::write(dir.0.join("sub/file"), "").unwrap();
        assert!(replace(&dir.0.join("sub"), b"x").is_err());
        assert_eq!(dir.names(), ["sub"]);
        assert!(replace(&dir.0.join("missing/file"), b"x").is_err());
    }

    #[test]
    fn workspaces_know_when_files_were_replaced() {
        let dir = TempDir::new("changes");
        let write = |text: &str| replace_file(&dir.0, "run/sub/config.mk", text.as_bytes());
        write("a").unwrap();
        write("a").unwrap();
        assert_eq!(last_change(&dir.0), None, "nothing old can be seen");
        write("ab").unwrap();
        assert!(last_change(&dir.0).is_some());
        assert_eq!(last_change(&dir.0.join("run")), None);
        let error = replace_file(&dir.0, "run/sub", b"").unwrap_err();
        assert!(dir.0.join("run/sub/config.mk").is_file(), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn every_version_is_another_file_with_the_same_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let dir = TempDir::new("inodes");
        let (path, link) = (dir.0.join("run.sh"), dir.0.join("link.sh"));
        std::fs::write(&path, "1").unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o750)).unwrap();
        symlink("run.sh", &link).unwrap();
        // While the old one is open, no new one can get its number.
        let old = File::open(&path).unwrap();
        for (at, text) in [(&path, "1"), (&path, "12"), (&link, "123")] {
            let before = File::open(&path).unwrap();
            replace(at, text.as_bytes()).unwrap();
            let metadata = path.metadata().unwrap();
            assert_ne!(metadata.ino(), before.metadata().unwrap().ino(), "{text}");
            assert_eq!(metadata.permissions().mode() & 0o777, 0o750);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(old.metadata().unwrap().len(), 1);
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(dir.names(), ["link.sh", "run.sh"]);
    }
}
