//! Which files of a workspace belong to a project, if there are several in the same workspace.

use openhighway_core::{OHW_EXTENSION, ProjectManifest, Result};

use crate::files::Workspace;
use crate::logs::LOGS_DIR;
use crate::outputs::OUTPUTS_DIR;
use crate::paths::{project_slug, work_dir};
use crate::projects::{LEGACY_EXTENSION, parse_project};

/// Far more than any project needs. Other JSON files can be large.
const MAX_BYTES: u64 = 1024 * 1024;

/// Names of directories that designs are divided into, as opposed to those of designs.
const PARTS: [&str; 25] = [
    "analog",
    "bench",
    "constraints",
    "hdl",
    "inc",
    "include",
    "includes",
    "lib",
    "netlist",
    "pkg",
    "rtl",
    "schematic",
    "sim",
    "simulation",
    "source",
    "sources",
    "spice",
    "src",
    "sv",
    "tb",
    "test",
    "testbench",
    "tests",
    "verif",
    "verilog",
];

/// Where a project is, and where the others are. Directories are relative to the workspace, which
/// itself is `""`.
#[derive(Debug)]
pub struct ProjectDirs {
    slug: String,
    work_dir: String,
    dir: String,
    /// Whether that is where its project file is. Projects that were not saved have none.
    is_saved: bool,
    others: Vec<(String, ProjectManifest)>,
}

impl ProjectDirs {
    /// Looks for the project files of a workspace. `files` are those that the project lists. They tell
    /// where a project is that has no file, and which one is meant if there are copies.
    pub fn find(workspace: &Workspace, project_id: &str, files: &[String]) -> Result<Self> {
        let files = files.iter().filter_map(|f| workspace.relative_path(f).ok());
        let files: Vec<String> = files.collect();
        let mut own: Vec<String> = Vec::new();
        let mut others = Vec::new();
        for (dir, project) in project_files(workspace)? {
            match project.id == project_id {
                true => own.push(dir),
                false => others.push((dir, project)),
            }
        }
        let is_saved = !own.is_empty();
        let count = |dir: &str| files.iter().filter(|file| is_below(file, dir)).count();
        let own = own.into_iter().max_by_key(|dir| (count(dir), dir.len()));
        Ok(Self {
            slug: project_slug(project_id),
            work_dir: work_dir(project_id),
            dir: own.unwrap_or_else(|| guess(&files)),
            is_saved,
            others,
        })
    }

    /// The directory of the project file. Without one, that of the files of the project.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// Whether the directory of the project belongs to it alone: it is known, and there is no other
    /// project in the same one.
    pub fn is_exclusive(&self) -> bool {
        self.is_saved && self.others.iter().all(|(dir, _)| *dir != self.dir)
    }

    /// Whether a file is in the directory of the project, and not in one of another project inside of
    /// it.
    pub fn has(&self, path: &str) -> bool {
        is_below(path, &self.dir) && !self.is_foreign(path)
    }

    /// Whether a file is in the directory of another project. Nothing is known about files that are in
    /// the workspace itself, or in a directory that has the project inside of it.
    pub fn is_foreign(&self, path: &str) -> bool {
        self.others
            .iter()
            .any(|(dir, _)| is_below(path, dir) && !is_below(&self.dir, dir) && *dir != self.dir)
    }

    /// Whether another project lists a file.
    pub fn is_listed_elsewhere(&self, path: &str) -> bool {
        self.others.iter().any(|(_, project)| {
            let mut files = project.source_files.iter().chain(&project.sim_files);
            files.any(|file| file == path)
        })
    }

    /// Where to put a directory with generated files: in that of the project, if no other project does
    /// the same there. Otherwise in the work directory.
    pub fn generated_dir(&self, name: &str) -> String {
        match self.has_own_dir() {
            true => format!("{}/{name}", self.dir),
            false => format!("{}/{name}", self.work_dir),
        }
    }

    /// Where to put a generated file that is meant to be edited. It gets the id of the project in its
    /// name if another project may have one with the same name.
    pub fn generated_file(&self, dir: &str, name: &str) -> String {
        if self.has_own_dir() {
            return format!("{}/{dir}/{name}", self.dir);
        }
        let parent = match self.dir.as_str() {
            "" => String::new(),
            parent => format!("{parent}/"),
        };
        format!("{parent}{dir}/{}_{name}", self.slug)
    }

    /// The workspace itself is for everyone, even if there is only one project so far.
    fn has_own_dir(&self) -> bool {
        self.is_exclusive() && !self.dir.is_empty()
    }
}

/// Whether a path is a directory, or anything below it.
fn is_below(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The projects of a workspace, with the directories of their files.
fn project_files(workspace: &Workspace) -> Result<Vec<(String, ProjectManifest)>> {
    // Copies of results are not projects.
    let is_result = |path: &str| {
        [OUTPUTS_DIR, LOGS_DIR]
            .iter()
            .any(|dir| is_below(path, dir))
    };
    let files = workspace.tree("")?.into_iter();
    let files = files.filter(|entry| !entry.is_dir && !is_result(&entry.path));
    let projects = files.filter_map(|entry| {
        let (_, extension) = entry.path.rsplit_once('.')?;
        let is_legacy = extension.eq_ignore_ascii_case(LEGACY_EXTENSION);
        if !is_legacy && !extension.eq_ignore_ascii_case(OHW_EXTENSION) {
            return None;
        }
        if entry.size_bytes.is_none_or(|bytes| bytes > MAX_BYTES) {
            return None;
        }
        // Files may vanish, and most JSON files are something else.
        let text = workspace.read(&entry.path).ok()?.content;
        let project = text
            .contains("\"backend_id\"")
            .then(|| parse_project(&text));
        Some((parent(&entry.path).to_string(), project?.ok()?))
    });
    Ok(projects.collect())
}

/// The directory that has all files of a project, without the part that is called `rtl` or the like.
fn guess(files: &[String]) -> String {
    let dirs = files.iter().map(|file| parent(file));
    let shared = dirs.map(|dir| dir.split('/').collect::<Vec<_>>());
    let shared = shared.reduce(|a, b| {
        let pairs = a.iter().zip(&b);
        pairs.take_while(|(a, b)| a == b).map(|(a, _)| *a).collect()
    });
    let mut shared = shared.unwrap_or_default();
    while let Some(last) = shared.last()
        && PARTS.contains(&last.to_ascii_lowercase().as_str())
    {
        shared.pop();
    }
    shared.join("/")
}
