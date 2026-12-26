//! Project files: `.ohw` envelopes, and the bare `.json` manifests of earlier versions.

use chrono::Utc;
use openhighway_core::{
    CoreError, ImportFilesRequest, ImportFilesResponse, OHW_EXTENSION, OHW_FORMAT_VERSION,
    OpenedProject, ProjectFileEnvelope, ProjectManifest, RecentProjectEntry, Result,
    SaveProjectResponse,
};
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use crate::create::is_project_dir;
use crate::files::{Workspace, failed};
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
}

/// Reads the text of an `.ohw` envelope or a bare manifest.
pub fn parse_project(text: &str) -> Result<ProjectManifest> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    if let Some(version) = value.get("format_version") {
        if version.as_u64() > Some(OHW_FORMAT_VERSION.into()) {
            return Err(CoreError::Config(format!(
                "the project file has format version {version}, but this version of OpenHIGHWAY only knows up to {OHW_FORMAT_VERSION}"
            )));
        }
        // Without this, mistakes would be reported as those of a bare manifest.
        return Ok(serde_json::from_value::<ProjectFileEnvelope>(value)?.project);
    }
    Ok(ProjectFileEnvelope::parse_json(text)?.project)
}

/// Reads a project file at any location.
pub fn read_project(path: &Path) -> Result<ProjectManifest> {
    let shown = path.display().to_string();
    let metadata = std::fs::metadata(path).map_err(failed(&shown))?;
    if !metadata.is_file() || metadata.len() > MAX_PROJECT_BYTES {
        return Err(CoreError::Config(format!(
            "'{shown}' is not a project file"
        )));
    }
    let bytes = std::fs::read(path).map_err(failed(&shown))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| CoreError::Config(format!("'{shown}' is not a project file")))?;
    parse_project(&text).map_err(|e| CoreError::Config(format!("'{shown}': {e}")))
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
        }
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
        let (path, project) = match self.scope {
            ProjectScope::Workspace => {
                let workspace = self.workspace()?;
                let file = workspace.read(path)?;
                let project = parse_project(&file.content)
                    .map_err(|e| CoreError::Config(format!("'{path}': {e}")))?;
                (file.path, project)
            }
            ProjectScope::AnyLocation => {
                let file = self.absolute(path)?;
                let project = read_project(&file)?;
                let path = file.to_string_lossy().into_owned();
                self.enter(self.workspace_for(&file, &path, &project));
                (path, project)
            }
        };
        self.opened(path, project)
    }

    /// Writes a project to the file it was opened from.
    pub fn save(&self, path: &str, project: ProjectManifest) -> Result<SaveProjectResponse> {
        self.write(path, project).map(|(response, _)| response)
    }

    /// Writes a project to another file, by default an `.ohw` one. Creates missing directories.
    pub fn save_as(&self, path: &str, project: ProjectManifest) -> Result<SaveProjectResponse> {
        let mut path = path.trim().to_string();
        if require_project_extension(&path).is_err() && !path.ends_with(['/', '\\']) {
            path = format!("{path}.{OHW_EXTENSION}");
        }
        let (response, project) = self.write(&path, project)?;
        self.remember(&response.path, &project);
        Ok(response)
    }

    fn write(
        &self,
        path: &str,
        mut project: ProjectManifest,
    ) -> Result<(SaveProjectResponse, ProjectManifest)> {
        require_project_extension(path)?;
        project.updated_at = Utc::now();
        let text = serialize(Path::new(path), project.clone())?;
        let foreign = |existing: &str| {
            let is_project = existing.trim().is_empty() || parse_project(existing).is_ok();
            (!is_project).then(|| {
                CoreError::Conflict(format!(
                    "'{path}' exists and is not an OpenHIGHWAY project, so it is not replaced"
                ))
            })
        };
        let path = match self.scope {
            ProjectScope::Workspace => {
                let workspace = self.workspace()?;
                match workspace.read(path) {
                    Ok(existing) => foreign(&existing.content).map_or(Ok(()), Err)?,
                    Err(CoreError::NotFound(_)) => {}
                    Err(e) => return Err(e),
                }
                workspace.write(path, &text, true)?.path
            }
            ProjectScope::AnyLocation => {
                let mut file = self.absolute(path)?;
                match std::fs::read(&file) {
                    Ok(existing) => {
                        let existing = String::from_utf8_lossy(&existing);
                        foreign(&existing).map_or(Ok(()), Err)?;
                        // Write to the target of a link instead of replacing the link.
                        file = file.canonicalize().map_err(failed(path))?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(failed(path)(e)),
                }
                atomic::write_path(&file, text.as_bytes()).map_err(failed(path))?;
                self.absolute(path)?.to_string_lossy().into_owned()
            }
        };
        let response = SaveProjectResponse {
            path,
            updated_at: project.updated_at,
            file_hash: None,
        };
        Ok((response, project))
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
        let (path, project) = templates::create(template, &workspace, destination, project_name)?;
        match self.scope {
            ProjectScope::Workspace => self.opened(path, project),
            ProjectScope::AnyLocation => {
                let file = std::path::absolute(root.join(path))?;
                self.enter(root);
                self.opened(file.to_string_lossy().into_owned(), project)
            }
        }
    }

    pub(crate) fn opened(&self, path: String, project: ProjectManifest) -> Result<OpenedProject> {
        self.remember(&path, &project);
        Ok(OpenedProject {
            // A damaged history must not keep anyone from working on the project. `append_run`
            // sets the file aside, and `load_runs` reports the problem.
            runs: load_runs(&self.workspace_root(), &project.id).unwrap_or_default(),
            path,
            project,
            file_hash: None,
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
