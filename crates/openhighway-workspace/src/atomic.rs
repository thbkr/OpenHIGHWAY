//! Replacing files in one step, so that a crash leaves either the old or the new content.

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces the file `name` directly inside `dir`, keeping its permissions.
pub(crate) fn write(dir: &Dir, name: &Path, content: &[u8]) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temporary = format!(
        ".openhighway-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let write = || {
        let mut options = OpenOptions::new();
        // Never follows or reuses something that is already there.
        let mut file = dir.open_with(&temporary, options.write(true).create_new(true))?;
        file.write_all(content)?;
        if let Ok(existing) = dir.metadata(name) {
            file.set_permissions(existing.permissions())?;
        }
        // Without this, the rename can reach the disk before the content does.
        file.sync_all()?;
        drop(file);
        dir.rename(&temporary, dir, name)
    };
    write().inspect_err(|e| {
        if e.kind() != ErrorKind::AlreadyExists {
            let _ = dir.remove_file(&temporary);
        }
    })
}

/// Like [`write`], for a file of the application itself. Creates missing directories.
pub(crate) fn write_path(path: &Path, content: &[u8]) -> Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Error::new(ErrorKind::InvalidInput, "not a file path"));
    };
    std::fs::create_dir_all(parent)?;
    let dir = Dir::open_ambient_dir(parent, ambient_authority())?;
    write(&dir, Path::new(name), content)
}
