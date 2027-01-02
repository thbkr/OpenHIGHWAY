//! Project files: `.ohw` envelopes, and the bare `.json` manifests of earlier versions.

use chrono::Utc;
use openhighway_core::{
    CoreError, ImportFilesRequest, ImportFilesResponse, OHW_EXTENSION, OHW_FORMAT_VERSION,
    OpenedProject, ProjectFileEnvelope, ProjectManifest, RecentProjectEntry, Result,
    SaveProjectResponse,
};
use serde_json::error::Category as JsonError;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};

use crate::create::is_project_dir;
use crate::files::{Workspace, failed, write_failed};
use crate::import::import_files;
use crate::recent::RecentProjects;
use crate::{atomic, load_runs, templates};

/// Extension of project files before `.ohw`. They hold a bare `ProjectManifest`.
pub(crate) const LEGACY_EXTENSION: &str = "json";
/// Far more than any project needs. Protects against opening something else by mistake.
const MAX_PROJECT_BYTES: u64 = 16 * 1024 * 1024;

/// Where project files may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectScope {
    /// Only inside the workspace, which never changes. Paths are relative to it. For servers.
    Workspace,
    /// Anywhere. Opening a project elsewhere changes the workspace. Paths are absolute. For
    /// applications whose user picks files on their own computer.
    AnyLocation,
}

/// Opens, saves and creates project files.
#[derive(Debug)]
pub struct ProjectStore {
    pub(crate) scope: ProjectScope,
    root: RwLock<PathBuf>,
    recent: RecentProjects,
    has_project: AtomicBool,
    /// Held from the check of a file until it is written, so that of two windows that save the same version
    /// of a project, only one can succeed.
    saving: Mutex<()>,
}

/// Which file may be replaced when a project is written.
#[derive(Clone, Copy)]
enum Replaceable<'a> {
    Any,
    /// Only one that is a project.
    Project,
    /// Only the one with this SHA-256.
    Version(&'a str),
}

/// SHA-256 of a project file in lowercase hex, which tells clients whether it has changed.
pub(crate) fn content_hash(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

/// Reads the text of an `.ohw` envelope or a bare manifest.
pub fn parse_project(text: &str) -> Result<ProjectManifest> {
    parse_text(text).map_err(CoreError::Config)
}

/// The error says what is wrong with the file, but not which one it is.
fn parse_text(text: &str) -> std::result::Result<ProjectManifest, String> {
    // Editors on Windows may start a file with a byte order mark, which is no JSON.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("the project file is empty".into());
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| damage(text, &e))?;
    if let Some(version) = value.get("format_version") {
        if version.as_u64() > Some(OHW_FORMAT_VERSION.into()) {
            return Err(format!(
                "the project file has format version {version}, but this version of OpenHIGHWAY only knows up to {OHW_FORMAT_VERSION}"
            ));
        }
        // Without this, mistakes would be reported as those of a bare manifest.
        let envelope = serde_json::from_value::<ProjectFileEnvelope>(value);
        return Ok(envelope.map_err(|e| damage(text, &e))?.project);
    }
    serde_json::from_value(value).map_err(|e| damage(text, &e))
}

/// Tells what has happened to a project file in words that need no knowledge of JSON.
fn damage(text: &str, e: &serde_json::Error) -> String {
    let message = e.to_string();
    let reason = message.split(" at line ").next().unwrap_or(&message);
    let conflict = text.lines().position(|line| line.starts_with("<<<<<<< "));
    match (e.classify(), conflict) {
        (JsonError::Data, _) => {
            format!("the project file is not that of a complete project: {reason}")
        }
        (_, Some(line)) => format!(
            "the project file has an unresolved merge conflict of Git at line {}. Resolve it in a text editor first",
            line + 1
        ),
        (JsonError::Eof, _) => format!(
            "the project file is corrupted: it breaks off at line {}, before its JSON text is complete. Restore it from a backup or from version control",
            e.line()
        ),
        _ => format!(
            "the project file is corrupted: it has invalid JSON at line {}, column {} ({reason}). Correct it in a text editor, or restore it from a backup or from version control",
            e.line(),
            e.column()
        ),
    }
}

/// Reads a project file at any location.
pub fn read_project(path: &Path) -> Result<ProjectManifest> {
    read_with_hash(path).map(|(project, _)| project)
}

/// A project file, and the hash of exactly the content that was read.
fn read_with_hash(path: &Path) -> Result<(ProjectManifest, String)> {
    let shown = path.display().to_string();
    let metadata = std::fs::metadata(path).map_err(failed(&shown))?;
    if !metadata.is_file() || metadata.len() > MAX_PROJECT_BYTES {
        return Err(CoreError::Config(format!(
            "'{shown}' is not a project file"
        )));
    }
    let bytes = std::fs::read(path).map_err(failed(&shown))?;
    let hash = content_hash(&bytes);
    let text = String::from_utf8(bytes)
        .map_err(|_| CoreError::Config(format!("'{shown}' is not a project file")))?;
    let project = parse_text(&text).map_err(|e| CoreError::Config(format!("'{shown}': {e}")))?;
    Ok((project, hash))
}

fn serialize(path: &Path, project: ProjectManifest) -> Result<String> {
    let mut text = if has_extension(path, LEGACY_EXTENSION) {
        // Still readable for whatever has been using the file so far.
        serde_json::to_string_pretty(&project)?
    } else {
        serde_json::to_string_pretty(&ProjectFileEnvelope::new(project))?
    };
    text.push('\n');
    Ok(text)
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

fn require_project_extension(path: &str) -> Result<()> {
    let file = Path::new(path);
    if has_extension(file, OHW_EXTENSION) || has_extension(file, LEGACY_EXTENSION) {
        return Ok(());
    }
    Err(CoreError::Config(format!(
        "'{path}' is not an .{OHW_EXTENSION} or .{LEGACY_EXTENSION} file"
    )))
}

impl ProjectStore {
    /// `recent_file` keeps the list of recent projects.
    pub fn new(workspace_root: PathBuf, scope: ProjectScope, recent_file: PathBuf) -> Self {
        Self {
            scope,
            root: RwLock::new(workspace_root),
            recent: RecentProjects::new(recent_file),
            has_project: AtomicBool::new(false),
            saving: Mutex::new(()),
        }
    }

    /// Whether a project was opened, created or saved since the start. Until then, the workspace is just where
    /// projects would be.
    pub fn has_project(&self) -> bool {
        self.has_project.load(Ordering::Relaxed)
    }

    /// Directory that the source paths of the current project refer to.
    pub fn workspace_root(&self) -> PathBuf {
        let root = self.root.read().unwrap_or_else(PoisonError::into_inner);
        root.clone()
    }

    /// The file manager of the current workspace.
    pub fn workspace(&self) -> Result<Workspace> {
        Workspace::open(&self.workspace_root())
    }

    /// Copies files and directories into the workspace, from where the [`ProjectScope`] allows.
    pub fn import_files(&self, request: &ImportFilesRequest) -> Result<ImportFilesResponse> {
        import_files(&self.workspace()?, self.scope, request)
    }

    pub(crate) fn enter(&self, root: PathBuf) {
        *self.root.write().unwrap_or_else(PoisonError::into_inner) = root;
    }

    /// Opens a project with its run history. May change [`Self::workspace_root`], depending on
    /// the [`ProjectScope`].
    pub fn open(&self, path: &str) -> Result<OpenedProject> {
        require_project_extension(path)?;
        let (path, project, hash) = match self.scope {
            ProjectScope::Workspace => {
                let workspace = self.workspace()?;
                let file = workspace.read(path)?;
                let project = parse_text(&file.content)
                    .map_err(|e| CoreError::Config(format!("'{path}': {e}")))?;
                (file.path, project, content_hash(file.content.as_bytes()))
            }
            ProjectScope::AnyLocation => {
                let file = self.absolute(path)?;
                let (project, hash) = read_with_hash(&file)?;
                let path = file.to_string_lossy().into_owned();
                self.enter(self.workspace_for(&file, &path, &project));
                (path, project, hash)
            }
        };
        self.opened(path, project, hash)
    }

    /// Writes a project to the file it was opened from.
    ///
    /// With the `file_hash` that the client got when it opened or last saved the project, the file is only
    /// replaced if nobody else has changed or deleted it since. Without one, it is replaced in any case.
    pub fn save(
        &self,
        path: &str,
        project: ProjectManifest,
        expected_file_hash: Option<&str>,
    ) -> Result<SaveProjectResponse> {
        let replaceable = match expected_file_hash {
            Some(hash) => Replaceable::Version(hash),
            // Even one that somebody has damaged, for example with the conflict markers of Git.
            None if has_extension(Path::new(path), OHW_EXTENSION) => Replaceable::Any,
            // Other programs have files with this extension, too.
            None => Replaceable::Project,
        };
        self.write(path, project, replaceable)
            .map(|(response, _)| response)
    }

    /// Writes a project to another file, by default an `.ohw` one. Creates missing directories.
    pub fn save_as(&self, path: &str, project: ProjectManifest) -> Result<SaveProjectResponse> {
        let mut path = path.trim().to_string();
        if require_project_extension(&path).is_err() && !path.ends_with(['/', '\\']) {
            path = format!("{path}.{OHW_EXTENSION}");
        }
        let (response, project) = self.write(&path, project, Replaceable::Project)?;
        self.remember(&response.path, &project);
        Ok(response)
    }

    fn write(
        &self,
        path: &str,
        mut project: ProjectManifest,
        replaceable: Replaceable,
    ) -> Result<(SaveProjectResponse, ProjectManifest)> {
        require_project_extension(path)?;
        self.has_project.store(true, Ordering::Relaxed);
        project.updated_at = Utc::now();
        let text = serialize(Path::new(path), project.clone())?;

        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        match replaceable {
            Replaceable::Any => {}
            Replaceable::Project => self.require_project(path)?,
            Replaceable::Version(hash) => self.require_version(path, hash)?,
        }
        let path = match self.scope {
            ProjectScope::Workspace => self.workspace()?.write(path, &text, true)?.path,
            ProjectScope::AnyLocation => {
                let file = self.absolute(path)?;
                // Write to the target of a link instead of replacing the link.
                let target = match file.canonicalize() {
                    Err(e) if e.kind() == ErrorKind::NotFound => file.clone(),
                    target => target.map_err(failed(path))?,
                };
                atomic::write_path(&target, text.as_bytes()).map_err(write_failed(path))?;
                file.to_string_lossy().into_owned()
            }
        };
        let response = SaveProjectResponse {
            path,
            updated_at: project.updated_at,
            file_hash: Some(content_hash(text.as_bytes())),
        };
        Ok((response, project))
    }

    /// Fails if there is a file that is not a project.
    fn require_project(&self, path: &str) -> Result<()> {
        let existing = match self.scope {
            ProjectScope::Workspace => self.workspace()?.read(path).map(|file| file.content),
            ProjectScope::AnyLocation => std::fs::read(self.absolute(path)?)
                .map(|content| String::from_utf8_lossy(&content).into_owned())
                .map_err(failed(path)),
        };
        let existing = match existing {
            Err(CoreError::NotFound(_)) => return Ok(()),
            existing => existing?,
        };
        if existing.trim().is_empty() || parse_project(&existing).is_ok() {
            return Ok(());
        }
        Err(CoreError::Conflict(format!(
            "'{path}' exists and is not an OpenHIGHWAY project, so it is not replaced"
        )))
    }

    /// Fails if a file has another content than the one with this hash, or is gone. Clients recognize the
    /// error by `PROJECT_CONFLICT:`.
    fn require_version(&self, path: &str, expected_hash: &str) -> Result<()> {
        let file = match self.scope {
            ProjectScope::Workspace => self.workspace()?.open_file(path),
            ProjectScope::AnyLocation => {
                let file = self.absolute(path)?;
                match std::fs::metadata(&file) {
                    // Opening a pipe could block forever.
                    Ok(metadata) if !metadata.is_file() => {
                        Err(CoreError::Config(format!("'{path}' is not a file")))
                    }
                    Ok(_) => File::open(&file).map_err(failed(path)),
                    Err(e) => Err(failed(path)(e)),
                }
            }
        };
        let hash = match file {
            Ok(mut file) => {
                let mut hasher = Sha256::new();
                std::io::copy(&mut file, &mut hasher).map_err(failed(path))?;
                Some(format!("{:x}", hasher.finalize()))
            }
            Err(CoreError::NotFound(_)) => None,
            Err(e) => return Err(e),
        };
        if hash.is_some_and(|hash| hash.eq_ignore_ascii_case(expected_hash)) {
            return Ok(());
        }
        Err(CoreError::Conflict(
            "PROJECT_CONFLICT: project file changed on disk since it was loaded".into(),
        ))
    }

    /// Recently opened projects that still exist, the latest one first.
    pub fn recent(&self) -> Vec<RecentProjectEntry> {
        self.recent.list()
    }

    /// Writes a starter project with its sources into a directory, and opens it.
    pub fn create_from_template(
        &self,
        template_id: &str,
        destination_dir: &str,
        project_name: &str,
    ) -> Result<OpenedProject> {
        let template = templates::find(template_id)?;
        let mut root = self.workspace_root();
        let mut destination = destination_dir.trim();
        if self.scope == ProjectScope::AnyLocation
            && Path::new(destination).is_absolute()
            && Workspace::open(&root)
                .and_then(|w| w.relative(destination))
                .is_err()
        {
            // A new project elsewhere gets a workspace of its own.
            root = PathBuf::from(destination);
            std::fs::create_dir_all(&root).map_err(failed(destination))?;
            destination = "";
        }
        let workspace = Workspace::open(&root)?;
        let (path, project, hash) =
            templates::create(template, &workspace, destination, project_name)?;
        match self.scope {
            ProjectScope::Workspace => self.opened(path, project, hash),
            ProjectScope::AnyLocation => {
                let file = std::path::absolute(root.join(path))?;
                self.enter(root);
                self.opened(file.to_string_lossy().into_owned(), project, hash)
            }
        }
    }

    /// `file_hash` is the [`content_hash`] of the project file.
    pub(crate) fn opened(
        &self,
        path: String,
        project: ProjectManifest,
        file_hash: String,
    ) -> Result<OpenedProject> {
        self.has_project.store(true, Ordering::Relaxed);
        self.remember(&path, &project);
        Ok(OpenedProject {
            // A damaged history must not keep anyone from working on the project. `append_run`
            // sets the file aside, and `load_runs` reports the problem.
            runs: load_runs(&self.workspace_root(), &project.id).unwrap_or_default(),
            path,
            project,
            file_hash: Some(file_hash),
        })
    }

    fn remember(&self, path: &str, project: &ProjectManifest) {
        let entry = RecentProjectEntry {
            path: path.into(),
            name: project.name.clone(),
            backend_id: project.backend_id.clone(),
            pdk: project.pdk.clone(),
            opened_at: Utc::now(),
        };
        // Not worth failing for: the project itself is fine.
        let _ = self.recent.add(entry, &self.workspace_root());
    }

    fn absolute(&self, path: &str) -> Result<PathBuf> {
        std::path::absolute(self.workspace_root().join(path)).map_err(failed(path))
    }

    /// Finds the directory that the source paths of a project refer to. The file does not tell,
    /// so take the first of these where all sources exist: the directory of the file if it was
    /// made for a project, the current workspace if the file is inside, the one it was last used
    /// with, the directory of the file, and those above it.
    fn workspace_for(&self, file: &Path, path: &str, project: &ProjectManifest) -> PathBuf {
        let own_dir = file.parent().unwrap_or(file);
        let has_sources = |root: &Path| {
            let mut sources = project.source_files.iter();
            sources.all(|source| root.join(source).exists())
        };
        let current = self.workspace_root();
        let current = file.starts_with(&current).then_some(current);
        let is_project_dir = is_project_dir(own_dir).then(|| own_dir.into());
        let mut candidates = is_project_dir
            .into_iter()
            .chain(current)
            .chain(self.recent.workspace_of(path))
            .chain(own_dir.ancestors().map(PathBuf::from));
        candidates
            .find(|root| root.is_dir() && has_sources(root))
            .unwrap_or_else(|| own_dir.into())
    }
}
