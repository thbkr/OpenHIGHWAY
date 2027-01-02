//! File manager confined to the workspace.
//!
//! Every access goes through a directory handle of `cap-std`, which resolves paths one component
//! at a time and refuses to leave the directory. Unlike comparing resolved paths beforehand, that
//! also holds if a running tool swaps a directory for a symlink in the meantime.

use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata};
use chrono::{DateTime, Utc};
use openhighway_core::{
    CoreError, Result, WorkspaceEntry, WorkspaceFileContent, WriteFileResponse,
};
use openhighway_runtime::{Access, files_changed, in_use};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::atomic;
use crate::paths::portable;

/// Larger files are results or logs that no editor should load as a whole.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;
/// Entries listed at most. Upper levels are complete first.
const MAX_TREE_ENTRIES: usize = 20_000;
/// Earlier versions of a file that are kept.
const MAX_BACKUPS: usize = 100;
/// Listed, but only opened when asked for: they have many files that nobody edits.
pub(crate) const CLOSED_DIRS: [&str; 5] = [
    ".git",
    ".openhighway-work",
    ".venv",
    "node_modules",
    "target",
];

/// An opened workspace directory.
#[derive(Debug)]
pub struct Workspace {
    root: PathBuf,
    /// The root with symlinks resolved.
    pub(crate) real_root: PathBuf,
    pub(crate) dir: Dir,
}

impl Workspace {
    pub fn open(root: &Path) -> Result<Self> {
        let unavailable = |e: io::Error| {
            CoreError::Runtime(format!(
                "workspace '{}' cannot be opened: {e}",
                root.display()
            ))
        };
        Ok(Self {
            root: root.into(),
            real_root: root.canonicalize().map_err(unavailable)?,
            dir: Dir::open_ambient_dir(root, ambient_authority()).map_err(unavailable)?,
        })
    }

    /// The directory as it was given.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Checks a path given by a client and makes it relative to the workspace. Absolute paths are
    /// only accepted below the workspace, `..` never.
    pub(crate) fn relative(&self, path: &str) -> Result<PathBuf> {
        let given = Path::new(path);
        let inside = if given.has_root() {
            given
                .strip_prefix(&self.root)
                .or_else(|_| given.strip_prefix(&self.real_root))
                .ok()
        } else {
            Some(given)
        };
        let mut relative = PathBuf::new();
        for component in inside.into_iter().flat_map(Path::components) {
            match component {
                Component::Normal(name) => relative.push(name),
                Component::CurDir => {}
                _ => return Err(outside(path)),
            }
        }
        if inside.is_none() || path.contains('\0') {
            return Err(outside(path));
        }
        Ok(relative)
    }

    /// Like [`Self::relative`], for operations that make no sense on the workspace itself.
    pub(crate) fn entry_path(&self, path: &str) -> Result<PathBuf> {
        let relative = self.relative(path)?;
        if relative.as_os_str().is_empty() {
            return Err(CoreError::Config(
                "a path inside the workspace is required".into(),
            ));
        }
        Ok(relative)
    }

    /// Location of an existing file for other programs, with symlinks resolved.
    pub fn locate(&self, path: &str) -> Result<PathBuf> {
        let relative = self.entry_path(path)?;
        let real = self.dir.canonicalize(&relative);
        Ok(self.real_root.join(real.map_err(failed(path))?))
    }

    /// A path in the form that all responses have, whether it exists or not. The workspace itself
    /// is `""`. Fails for paths outside.
    pub fn relative_path(&self, path: &str) -> Result<String> {
        self.relative(path).map(|path| portable(&path))
    }

    /// Whether there is a directory at a path. The workspace itself is one.
    pub fn is_dir(&self, path: &str) -> Result<bool> {
        let relative = self.relative(path)?;
        if relative.as_os_str().is_empty() {
            return Ok(true);
        }
        let metadata = self.dir.metadata(&relative).map_err(failed(path))?;
        Ok(metadata.is_dir())
    }

    /// Everything below a directory as a flat list; parents precede their children. Directories
    /// such as `.git` and the run directories are listed but not entered, unless `dir` is inside.
    pub fn tree(&self, dir: &str) -> Result<Vec<WorkspaceEntry>> {
        let start = self.relative(dir)?;
        let mut pending = VecDeque::from([start.clone()]);
        let mut entries = Vec::new();
        while let Some(parent) = pending.pop_front() {
            let listing = if parent.as_os_str().is_empty() {
                self.dir.entries()
            } else {
                self.dir.read_dir(&parent)
            };
            let listing = match listing {
                Ok(listing) => listing,
                // Directories may vanish or be unreadable while the tree is walked.
                Err(_) if parent != start => continue,
                Err(e) => return Err(failed(dir)(e)),
            };
            for entry in listing.flatten() {
                if entries.len() == MAX_TREE_ENTRIES {
                    pending.clear();
                    break;
                }
                let path = parent.join(entry.file_name());
                let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
                // Fails for links that lead nowhere or outside. They cannot be used here.
                let Ok(metadata) = self.dir.metadata(&path) else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                // Links may form cycles.
                let closed = is_link || CLOSED_DIRS.contains(&name.as_str());
                if metadata.is_dir() && !closed {
                    pending.push_back(path.clone());
                }
                entries.push(describe(&path, &metadata));
            }
        }
        entries.sort_by_cached_key(|e| {
            // By level: directories first, then by name without regard to case.
            let parts: Vec<&str> = e.path.split('/').collect();
            let last = parts.len() - 1;
            parts
                .iter()
                .enumerate()
                .map(|(i, part)| {
                    (
                        i == last && !e.is_dir,
                        part.to_lowercase(),
                        part.to_string(),
                    )
                })
                .collect::<Vec<_>>()
        });
        Ok(entries)
    }

    pub fn read(&self, path: &str) -> Result<WorkspaceFileContent> {
        let relative = self.entry_path(path)?;
        let (bytes, metadata) = self.read_bytes(&relative, path)?;
        let content = String::from_utf8(bytes)
            .map_err(|_| CoreError::Config(format!("'{path}' is not a UTF-8 text file")))?;
        Ok(WorkspaceFileContent {
            path: portable(&relative),
            size_bytes: content.len() as u64,
            content,
            modified_at: modified(&metadata),
        })
    }

    /// The paths of the files in a directory, but not of those further down.
    pub fn files_in(&self, dir: &str) -> Result<Vec<String>> {
        let parent = self.relative(dir)?;
        let listing = match parent.as_os_str().is_empty() {
            true => self.dir.entries(),
            false => self.dir.read_dir(&parent),
        };
        let entries = listing.map_err(failed(dir))?.flatten();
        let paths = entries.map(|entry| parent.join(entry.file_name()));
        let is_file = |path: &PathBuf| self.dir.metadata(path).is_ok_and(|m| m.is_file());
        let mut files: Vec<String> = paths
            .filter(is_file)
            .take(MAX_TREE_ENTRIES)
            .map(|path| portable(&path))
            .collect();
        files.sort();
        Ok(files)
    }

    /// Text of a file that is only looked at. Comments in other encodings do not matter then.
    pub fn read_lossy(&self, path: &str) -> Result<String> {
        Ok(String::from_utf8(self.read_raw(path)?)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    /// Like [`Self::read_lossy`], for files in an encoding that the caller has to find out.
    pub fn read_raw(&self, path: &str) -> Result<Vec<u8>> {
        let (bytes, _) = self.read_bytes(&self.entry_path(path)?, path)?;
        Ok(bytes)
    }

    /// The first bytes of a file that is too large to be read as a whole.
    pub fn read_start(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let file = self.open_file(path)?;
        let mut bytes = Vec::new();
        let read = file.take(max_bytes).read_to_end(&mut bytes);
        read.map_err(failed(path))?;
        Ok(bytes)
    }

    /// Opens a file for reading.
    pub fn open_file(&self, path: &str) -> Result<File> {
        let relative = self.entry_path(path)?;
        // Opening a pipe could block forever.
        if !self
            .dir
            .metadata(&relative)
            .map_err(failed(path))?
            .is_file()
        {
            return Err(CoreError::Config(format!("'{path}' is not a file")));
        }
        Ok(self.dir.open(&relative).map_err(failed(path))?.into_std())
    }

    fn read_bytes(&self, relative: &Path, path: &str) -> Result<(Vec<u8>, Metadata)> {
        let metadata = self.dir.metadata(relative).map_err(failed(path))?;
        // Reading a pipe or device could block forever.
        if !metadata.is_file() {
            return Err(CoreError::Config(format!("'{path}' is not a file")));
        }
        if metadata.len() > MAX_TEXT_BYTES {
            return Err(CoreError::Config(format!(
                "'{path}' is too large for the editor ({} MiB)",
                metadata.len() / (1024 * 1024)
            )));
        }
        let bytes = self.dir.read(relative).map_err(failed(path))?;
        Ok((bytes, metadata))
    }

    /// Creates or replaces a file atomically.
    pub fn write(&self, path: &str, content: &str, create_dirs: bool) -> Result<WriteFileResponse> {
        self.write_bytes(path, content.as_bytes(), create_dirs)
    }

    /// Like [`Self::write`], for files that are not text.
    pub fn write_bytes(
        &self,
        path: &str,
        content: &[u8],
        create_dirs: bool,
    ) -> Result<WriteFileResponse> {
        let fill = |file: &mut File| Ok(file.write_all(content)?);
        Ok(self.write_with(path, create_dirs, fill)?.0)
    }

    /// Like [`Self::write`], for files that are too large for the memory. `fill` can read what it has
    /// written. Whoever opens the file sees the old content until `fill` is done.
    pub fn write_with<T>(
        &self,
        path: &str,
        create_dirs: bool,
        fill: impl FnOnce(&mut File) -> Result<T>,
    ) -> Result<(WriteFileResponse, T)> {
        let relative = self.entry_path(path)?;
        let is_link = |m: Metadata| m.file_type().is_symlink();
        // Write to the target of a link instead of replacing the link. Fails if it leads outside.
        let target = if self.dir.symlink_metadata(&relative).is_ok_and(is_link) {
            self.dir
                .canonicalize(&relative)
                .map_err(write_failed(path))?
        } else {
            relative.clone()
        };
        let existing = self.dir.metadata(&target);
        if existing.as_ref().is_ok_and(|m| !m.is_file()) {
            return Err(CoreError::Conflict(format!("'{path}' is not a file")));
        }
        let name = Path::new(target.file_name().expect("checked by `entry_path`"));
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut dir = self.dir.open_dir(parent);
        if create_dirs && matches!(&dir, Err(e) if e.kind() == ErrorKind::NotFound) {
            self.dir
                .create_dir_all(parent)
                .map_err(write_failed(path))?;
            dir = self.dir.open_dir(parent);
        }
        let dir = dir.map_err(write_failed(path))?;
        let filled = atomic::write_with(&dir, name, fill).map_err(|e| match e {
            CoreError::Io(e) => write_failed(path)(e),
            e => e,
        })?;
        if existing.is_ok() {
            // The next command in a container must not read the old one, for example a check that follows at once.
            files_changed(self.root());
        }
        let metadata = dir.metadata(name).map_err(write_failed(path))?;
        let written = WriteFileResponse {
            path: portable(&relative),
            size_bytes: metadata.len(),
            modified_at: modified(&metadata),
        };
        Ok((written, filled))
    }

    /// Creates a directory, and the ones above it if necessary.
    pub fn create_dir(&self, path: &str) -> Result<WorkspaceEntry> {
        let relative = self.entry_path(path)?;
        self.require_free(&relative, path)?;
        self.dir.create_dir_all(&relative).map_err(failed(path))?;
        self.entry(&relative, path)
    }

    /// Moves a file or directory, and creates the directories it goes to. Never replaces an existing one.
    pub fn rename(&self, from: &str, to: &str) -> Result<WorkspaceEntry> {
        let (source, target) = (self.entry_path(from)?, self.entry_path(to)?);
        self.dir
            .symlink_metadata(&source)
            .map_err(write_failed(from))?;
        if target != source {
            if target.starts_with(&source) {
                return Err(CoreError::Config(format!(
                    "'{from}' cannot be moved into itself"
                )));
            }
            self.require_free(&target, to)?;
            let created = self.create_parents(&target, to)?;
            if let Err(e) = self.dir.rename(&source, &self.dir, &target) {
                for directory in created {
                    // Only empty ones go.
                    let _ = self.dir.remove_dir(directory);
                }
                // If a file is open, it is the one at the old place.
                return Err(match in_use(from, Access::Write, &e) {
                    Some(explained) => CoreError::Io(explained),
                    None => failed(to)(e),
                });
            }
        }
        self.entry(&target, to)
    }

    /// Creates the directories above a path. Returns the new ones, the innermost first.
    fn create_parents(&self, relative: &Path, path: &str) -> Result<Vec<PathBuf>> {
        let parents = relative.ancestors().skip(1);
        let parents = parents.filter(|parent| !parent.as_os_str().is_empty());
        let missing: Vec<PathBuf> = parents
            .take_while(|parent| self.dir.symlink_metadata(parent).is_err())
            .map(PathBuf::from)
            .collect();
        if let Some(parent) = missing.first() {
            self.dir.create_dir_all(parent).map_err(failed(path))?;
        }
        Ok(missing)
    }

    /// Renames a file to a free name next to it, so that nobody loses what they wrote.
    pub fn keep(&self, path: &str) -> Result<()> {
        for i in 1..=MAX_BACKUPS {
            let backup = match i {
                1 => format!("{path}.bak"),
                i => format!("{path}.bak{i}"),
            };
            match self.rename(path, &backup) {
                Err(CoreError::Conflict(_)) => {}
                result => return result.map(|_| ()),
            }
        }
        Err(CoreError::Conflict(format!(
            "'{path}' exists, and there are too many earlier versions of it"
        )))
    }

    /// Deletes a file, a link (not what it points to), or a directory. Directories with content
    /// are only deleted if `recursive` is set.
    pub fn delete(&self, path: &str, recursive: bool) -> Result<()> {
        let relative = self.entry_path(path)?;
        let metadata = self.dir.symlink_metadata(&relative);
        let deleted = if !metadata.map_err(write_failed(path))?.is_dir() {
            self.dir.remove_file(&relative)
        } else if recursive {
            self.dir.remove_dir_all(&relative)
        } else {
            self.dir.remove_dir(&relative)
        };
        deleted.map_err(write_failed(path))
    }

    fn entry(&self, relative: &Path, path: &str) -> Result<WorkspaceEntry> {
        // Of the link itself, which can be renamed even if its target is missing.
        let metadata = self.dir.metadata(relative);
        let metadata = metadata.or_else(|_| self.dir.symlink_metadata(relative));
        Ok(describe(relative, &metadata.map_err(failed(path))?))
    }

    fn require_free(&self, relative: &Path, path: &str) -> Result<()> {
        match self.dir.symlink_metadata(relative) {
            Ok(_) => Err(CoreError::Conflict(format!("'{path}' already exists"))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(write_failed(path)(e)),
        }
    }
}

fn outside(path: &str) -> CoreError {
    CoreError::Config(format!("'{path}' is not a path inside the workspace"))
}

/// Names the path in an I/O error. Paths leading outside through links are `PermissionDenied`.
pub(crate) fn failed(path: &str) -> impl Fn(io::Error) -> CoreError {
    failed_to(Access::Read, path)
}

/// Like [`failed`], for changing a file. Windows does not let anybody replace, move or delete one that another
/// program has open, and may only say "Access is denied".
pub(crate) fn write_failed(path: &str) -> impl Fn(io::Error) -> CoreError {
    failed_to(Access::Write, path)
}

fn failed_to(access: Access, path: &str) -> impl Fn(io::Error) -> CoreError {
    move |e| {
        if let Some(explained) = in_use(path, access, &e) {
            return CoreError::Io(explained);
        }
        match e.kind() {
            ErrorKind::NotFound => CoreError::NotFound(format!("'{path}'")),
            ErrorKind::AlreadyExists => CoreError::Conflict(format!("'{path}' already exists")),
            ErrorKind::DirectoryNotEmpty => CoreError::Conflict(format!("'{path}' is not empty")),
            ErrorKind::NotADirectory | ErrorKind::IsADirectory => {
                CoreError::Config(format!("'{path}': {e}"))
            }
            kind => CoreError::Io(io::Error::new(kind, format!("'{path}': {e}"))),
        }
    }
}

fn describe(relative: &Path, metadata: &Metadata) -> WorkspaceEntry {
    let name = relative.file_name().unwrap_or_default();
    WorkspaceEntry {
        path: portable(relative),
        name: name.to_string_lossy().into(),
        is_dir: metadata.is_dir(),
        size_bytes: metadata.is_file().then(|| metadata.len()),
        modified_at: modified(metadata),
    }
}

fn modified(metadata: &Metadata) -> Option<DateTime<Utc>> {
    metadata.modified().ok().map(|t| t.into_std().into())
}

#[cfg(all(test, windows))]
mod tests {
    /// Windows itself refuses it.
    #[test]
    fn a_file_that_is_open_elsewhere_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let fixture = crate::tests::Fixture::new();
        fixture.put("top.v", "old");
        let mut options = std::fs::OpenOptions::new();
        // Nobody else may do anything with it.
        let open = options.read(true).share_mode(0);
        let open = open.open(fixture.root.join("top.v")).unwrap();
        let files = fixture.files();
        for result in [
            files.write("top.v", "new", false).map(|_| ()),
            files.rename("top.v", "other.v").map(|_| ()),
            files.delete("top.v", false),
        ] {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("'top.v' cannot be changed"), "{error}");
        }
        let path = fixture.root.join("top.v");
        for result in [
            crate::atomic::save(&path, b"new"),
            crate::atomic::set_aside(&path),
        ] {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("in use by another program"), "{error}");
        }
        drop(open);
        files.write("top.v", "new", false).unwrap();
        assert_eq!(files.read("top.v").unwrap().content, "new");
    }
}
