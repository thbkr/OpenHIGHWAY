//! Replacing files in one step, so that a crash leaves either the old or the new content.

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use openhighway_runtime::{Access, explain_in_use};
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces the file `name` directly inside `dir`, keeping its permissions.
pub(crate) fn write(dir: &Dir, name: &Path, content: &[u8]) -> Result<()> {
    write_with(dir, name, |file| file.write_all(content))
}

/// Like [`write`], with whatever `fill` writes. An error of it leaves the old content.
pub(crate) fn write_with<T, E: From<Error>>(
    dir: &Dir,
    name: &Path,
    fill: impl FnOnce(&mut File) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temporary = format!(
        ".openhighway-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let mut options = OpenOptions::new();
    // Never follows or reuses something that is already there.
    let options = options.read(true).write(true).create_new(true);
    let mut file = dir.open_with(&temporary, options)?.into_std();
    let write = || {
        let filled = fill(&mut file)?;
        if let Ok(existing) = dir.metadata(name) {
            dir.set_permissions(&temporary, existing.permissions())?;
        }
        // Without this, the rename can reach the disk before the content does.
        file.sync_all()?;
        drop(file);
        dir.rename(&temporary, dir, name)?;
        Ok(filled)
    };
    write().inspect_err(|_| {
        let _ = dir.remove_file(&temporary);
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

/// Like [`write_path`], for files that nobody chose. Its errors name the file if another program has it open.
pub(crate) fn save(path: &Path, content: &[u8]) -> Result<()> {
    write_path(path, content).map_err(named(path))
}

/// Keeps a file that cannot be read under another name, where nothing overwrites it.
pub(crate) fn set_aside(path: &Path) -> Result<()> {
    std::fs::rename(path, path.with_extension("damaged.json")).map_err(named(path))
}

fn named(path: &Path) -> impl Fn(Error) -> Error {
    move |e| explain_in_use(&path.display().to_string(), Access::Write, e)
}
