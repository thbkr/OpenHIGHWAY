//! A place for commands that belong to no project.

use openhighway_core::{CoreError, Result};
use std::path::{Path, PathBuf};

use crate::manager::new_id;

/// An empty directory that is deleted with everything in it when this is dropped.
pub(crate) struct ScratchDirectory(PathBuf);

impl ScratchDirectory {
    /// Blocks, but not for long.
    pub(crate) fn create() -> Result<Self> {
        Self::create_in(&parents(|name| std::env::var_os(name).map(PathBuf::from)))
    }

    /// In the first directory that can be used.
    fn create_in(parents: &[PathBuf]) -> Result<Self> {
        let name = format!("openhighway-{}-{}", std::process::id(), new_id("scratch"));
        let mut problem = None;
        for parent in parents {
            let path = parent.join(&name);
            // Does not create the parent.
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) => problem = Some(format!("'{}': {e}", path.display())),
            }
        }
        Err(CoreError::Runtime(format!(
            "no temporary directory can be created: {}",
            problem.unwrap_or_default()
        )))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Containers do not see all directories of this computer: Colima only shares the home directory, and Docker
/// as a snap or Docker Desktop on Linux has another `/tmp`. So caches in the home directory come first.
fn parents(variable: impl Fn(&str) -> Option<PathBuf>) -> Vec<PathBuf> {
    let home = variable("HOME").filter(|home| home.is_absolute());
    let caches = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Caches"))
    } else if cfg!(windows) {
        // The temporary directory is in the profile of the user already.
        None
    } else {
        let configured = variable("XDG_CACHE_HOME").filter(|dir| dir.is_absolute());
        configured.or_else(|| home.map(|home| home.join(".cache")))
    };
    caches.into_iter().chain([std::env::temp_dir()]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_leaves_nothing_behind() {
        let first = ScratchDirectory::create().unwrap();
        let second = ScratchDirectory::create().unwrap();
        assert_ne!(first.path(), second.path());
        let path = first.path().to_path_buf();
        std::fs::create_dir_all(path.join("a/b")).unwrap();
        std::fs::write(path.join("a/b/c"), "").unwrap();
        drop(first);
        assert!(!path.exists());
        assert!(second.path().is_dir());
    }

    #[test]
    fn it_is_where_there_is_room() {
        let missing = std::env::temp_dir().join("openhighway-does-not-exist");
        let parents = [missing.clone(), std::env::temp_dir()];
        let scratch = ScratchDirectory::create_in(&parents).unwrap();
        assert_eq!(scratch.path().parent(), Some(&*std::env::temp_dir()));
        assert!(!missing.exists());
        assert!(ScratchDirectory::create_in(&[missing]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn containers_can_see_it() {
        let found = parents(|name| (name == "HOME").then(|| "/home/me".into()));
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("/home/me"), "{found:?}");
        assert_eq!(parents(|_| None), [std::env::temp_dir()]);
    }
}
