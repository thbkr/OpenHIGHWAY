//! Copies files and directories into the workspace.

use cap_std::ambient_authority;
use cap_std::fs::{Dir, File, OpenOptions};
use openhighway_core::{CoreError, ImportFilesRequest, ImportFilesResponse, Result};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::files::{CLOSED_DIRS, Workspace, failed};
use crate::paths::portable;
use crate::projects::ProjectScope;

/// More than any design has. Protects against importing a home directory by mistake.
const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub(crate) struct Planned {
    pub(crate) origin: Arc<Dir>,
    /// Relative to `origin`.
    pub(crate) source: PathBuf,
    /// Relative to the workspace.
    pub(crate) target: PathBuf,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) files: Vec<Planned>,
    bytes: u64,
    skipped: Vec<String>,
    /// Tells by its name whether a file is needed. All are if there is none.
    pub(crate) filter: Option<fn(&str) -> bool>,
}

impl Plan {
    fn skip(&mut self, path: &Path, reason: impl std::fmt::Display) {
        self.skipped.push(format!("{}: {reason}", path.display()));
    }

    /// Adds a file, or everything in a directory. `shown` is what the user calls it.
    pub(crate) fn add(
        &mut self,
        origin: &Arc<Dir>,
        source: PathBuf,
        target: PathBuf,
        shown: &Path,
    ) {
        // Links were resolved for what the user has chosen. Inside directories, they may lead
        // anywhere.
        let metadata = match origin.symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(e) => return self.skip(shown, e),
        };
        if metadata.is_file() {
            let name = source.file_name().unwrap_or_default().to_string_lossy();
            if self.filter.is_some_and(|is_needed| !is_needed(&name)) {
                return;
            }
            self.bytes += metadata.len();
            self.files.push(Planned {
                origin: Arc::clone(origin),
                source,
                target,
            });
            return;
        }
        if !metadata.is_dir() {
            return self.skip(shown, "links and special files are not copied");
        }
        let listing = origin.read_dir(&source);
        let names = listing.and_then(|entries| {
            let names = entries.map(|entry| Ok(entry?.file_name()));
            names.collect::<io::Result<Vec<_>>>()
        });
        let mut names = match names {
            Ok(names) => names,
            Err(e) => return self.skip(shown, e),
        };
        names.sort();
        for name in names {
            if self.is_too_large() {
                return;
            }
            let shown = shown.join(&name);
            match name.to_str() {
                None => self.skip(&shown, "the name is not valid Unicode"),
                Some(name) if name.starts_with('.') || CLOSED_DIRS.contains(&name) => {
                    self.skip(&shown, "hidden files and build directories are not copied");
                }
                Some(name) => self.add(origin, source.join(name), target.join(name), &shown),
            }
        }
    }

    fn is_too_large(&self) -> bool {
        self.files.len() > MAX_FILES || self.bytes > MAX_BYTES
    }

    pub(crate) fn check_size(&self) -> Result<()> {
        if !self.is_too_large() {
            return Ok(());
        }
        Err(CoreError::Config(format!(
            "more than {MAX_FILES} files or {} GiB would be copied; choose fewer directories",
            MAX_BYTES >> 30
        )))
    }
}

/// A file or directory to copy, with links resolved.
pub(crate) struct Source {
    pub(crate) origin: Arc<Dir>,
    pub(crate) path: PathBuf,
    /// Location on this computer.
    pub(crate) real: PathBuf,
}

/// Something anywhere on this computer.
pub(crate) fn resolve_absolute(path: &str) -> Result<Source> {
    let real = Path::new(path).canonicalize().map_err(failed(path))?;
    let (Some(parent), Some(name)) = (real.parent(), real.file_name()) else {
        return Err(CoreError::Config(format!(
            "'{path}' is a whole file system, which cannot be imported"
        )));
    };
    let origin = Dir::open_ambient_dir(parent, ambient_authority());
    Ok(Source {
        origin: Arc::new(origin.map_err(failed(path))?),
        path: name.into(),
        real,
    })
}

pub(crate) fn resolve(workspace: &Workspace, scope: ProjectScope, path: &str) -> Result<Source> {
    match workspace.entry_path(path) {
        Ok(_) => {
            let real = workspace.locate(path)?;
            let inside = real.strip_prefix(&workspace.real_root);
            Ok(Source {
                origin: Arc::new(workspace.dir.try_clone()?),
                path: inside.expect("`locate` stays inside").into(),
                real,
            })
        }
        Err(_) if scope == ProjectScope::AnyLocation && Path::new(path).is_absolute() => {
            resolve_absolute(path)
        }
        Err(e) => Err(e),
    }
}

pub(crate) enum Copied {
    Yes,
    /// There already is another file.
    Occupied,
}

pub(crate) fn same_content(mut a: File, mut b: File) -> io::Result<bool> {
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    loop {
        let count = a.read(&mut left)?;
        if count == 0 {
            return Ok(true);
        }
        // Shorter if the file has changed since.
        match b.read_exact(&mut right[..count]) {
            Ok(()) if left[..count] == right[..count] => {}
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn copy(workspace: &Workspace, file: &Planned) -> io::Result<Copied> {
    let dir = &workspace.dir;
    let mut source = file.origin.open(&file.source)?;
    if let Some(parent) = file.target.parent().filter(|p| !p.as_os_str().is_empty()) {
        dir.create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    let mut target = match dir.open_with(&file.target, options.write(true).create_new(true)) {
        Ok(target) => target,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let is_file = dir.metadata(&file.target).is_ok_and(|m| m.is_file());
            let same = is_file && same_content(source, dir.open(&file.target)?)?;
            return Ok(if same { Copied::Yes } else { Copied::Occupied });
        }
        Err(e) => return Err(e),
    };
    if let Err(e) = io::copy(&mut source, &mut target) {
        drop(target);
        let _ = dir.remove_file(&file.target);
        return Err(e);
    }
    Ok(Copied::Yes)
}

/// Copies files and whole directories into a directory of the workspace. Never replaces a file:
/// what could not be copied is in `skipped`, with the reason.
pub(crate) fn import_files(
    workspace: &Workspace,
    scope: ProjectScope,
    request: &ImportFilesRequest,
) -> Result<ImportFilesResponse> {
    let target_dir = workspace.relative(&request.target_dir)?;
    if workspace.is_dir(&request.target_dir).is_ok_and(|d| !d) {
        return Err(CoreError::Config(format!(
            "'{}' is not a directory",
            request.target_dir
        )));
    }
    let real_target = match portable(&target_dir) {
        path if path.is_empty() => workspace.real_root.clone(),
        // It may not exist yet.
        path => workspace
            .locate(&path)
            .unwrap_or_else(|_| workspace.real_root.join(&target_dir)),
    };

    let mut plan = Plan::default();
    for path in &request.source_paths {
        let shown = Path::new(path);
        let source = match resolve(workspace, scope, path) {
            Ok(source) => source,
            Err(CoreError::NotFound(_)) => {
                plan.skip(shown, "does not exist");
                continue;
            }
            Err(e) => return Err(e),
        };
        let target = if let Ok(inside) = source.real.strip_prefix(&real_target) {
            // Already there. Copying would find the same content.
            target_dir.join(inside)
        } else if real_target.starts_with(&source.real) {
            plan.skip(shown, "contains the directory to copy to");
            continue;
        } else {
            // A link keeps its own name.
            let name = shown.file_name().or(source.real.file_name());
            let Some(name) = name.and_then(|n| n.to_str()) else {
                plan.skip(shown, "the name is not valid Unicode");
                continue;
            };
            target_dir.join(name)
        };
        plan.add(&source.origin, source.path, target, shown);
        plan.check_size()?;
    }

    let mut response = ImportFilesResponse {
        imported_paths: Vec::with_capacity(plan.files.len()),
        skipped: plan.skipped,
    };
    for file in &plan.files {
        let path = portable(&file.target);
        match copy(workspace, file) {
            Ok(Copied::Yes) if response.imported_paths.contains(&path) => {}
            Ok(Copied::Yes) => response.imported_paths.push(path),
            Ok(Copied::Occupied) => response.skipped.push(format!(
                "{}: '{path}' already exists with other content",
                file.source.display()
            )),
            Err(e) => return Err(failed(&path)(e)),
        }
    }
    Ok(response)
}
