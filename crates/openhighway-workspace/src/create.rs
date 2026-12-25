//! Creates projects that have a directory of their own, with everything they need inside.

use chrono::Utc;
use openhighway_core::{
    CoreError, CreateProjectRequest, DesignDomain, ExecutionTargetConfig, OHW_EXTENSION,
    OpenedProject, ProjectFileEnvelope, ProjectManifest, Result, RtlScanReport,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use crate::files::{CLOSED_DIRS, Workspace, failed};
use crate::import::{Copied, Plan, Planned, copy, resolve, resolve_absolute, same_content};
use crate::logs::LOGS_DIR;
use crate::outputs::OUTPUTS_DIR;
use crate::paths::{is_legacy, is_plain_path, is_verilog, is_verilog_header, portable};
use crate::projects::{ProjectScope, ProjectStore};
use crate::templates::{file_stem, unique_id};

const SOURCES_DIR: &str = "sources";
const SIM_DIR: &str = "sim";
const CONSTRAINTS_DIR: &str = "constraints";

/// Sorts Verilog files, given by path and text, into design and testbench. The other argument is
/// the top module if the user has named one. Comes from `openhighway-rtl`, which needs this crate.
pub type RtlScanner = dyn Fn(&[(String, String)], Option<&str>) -> RtlScanReport;

/// Whether a directory looks like one that [`ProjectStore::create_project`] has made.
pub(crate) fn is_project_dir(dir: &Path) -> bool {
    let has = |name: &str| dir.join(name).is_dir();
    has(SOURCES_DIR) && (has(LOGS_DIR) || has(OUTPUTS_DIR))
}

fn extension(name: &str) -> String {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    extension.to_ascii_lowercase()
}

fn is_constraint(name: &str) -> bool {
    ["sdc", "xdc", "pcf"].contains(&extension(name).as_str())
}

fn is_rtl(name: &str) -> bool {
    is_verilog(name) || is_verilog_header(name)
}

/// Netlists, and schematics with their symbols.
fn is_circuit(name: &str) -> bool {
    ["spice", "spi", "sp", "cir", "ckt", "cdl", "sch", "sym"].contains(&extension(name).as_str())
}

/// Headers that could just as well be those of a C program.
fn is_ambiguous(name: &str) -> bool {
    ["h", "inc"].contains(&extension(name).as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Folder {
    Sources,
    Sim,
    Constraints,
}

impl Folder {
    fn name(self) -> &'static str {
        match self {
            Self::Sources => SOURCES_DIR,
            Self::Sim => SIM_DIR,
            Self::Constraints => CONSTRAINTS_DIR,
        }
    }
}

/// A file to add to the project.
struct Import {
    file: Planned,
    /// Position of what the user has chosen, which is this file or a directory around it.
    chosen: usize,
    /// Path inside the chosen directory, or the name of the chosen file.
    inner: String,
    /// Location on this computer.
    real: PathBuf,
    folder: Folder,
    /// Whether the project has it in one of its lists.
    is_listed: bool,
    /// Path in the project.
    path: String,
    is_copied: bool,
}

/// Where the new project goes.
struct Destination {
    /// Workspace of the project, which may not exist yet.
    root: PathBuf,
    /// The same with symlinks resolved.
    real_root: PathBuf,
    /// Directory of the project inside the workspace. Empty if that is the workspace itself.
    dir: String,
}

impl Destination {
    fn inside(&self, name: &str) -> String {
        match self.dir.as_str() {
            "" => name.to_string(),
            dir => format!("{dir}/{name}"),
        }
    }
}

/// Resolves the symlinks of a path whose last parts may not exist yet.
fn resolve_missing(path: &Path) -> PathBuf {
    let mut missing: Vec<OsString> = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(real) = existing.canonicalize() {
            return real.join(missing.iter().rev().collect::<PathBuf>());
        }
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
            return path.into();
        };
        missing.push(name.into());
        existing = parent;
    }
}

/// Directories whose content the operating system deletes at some point.
pub(crate) fn temporary_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![std::env::temp_dir()];
    if cfg!(unix) {
        dirs.extend(["/tmp", "/var/tmp"].map(PathBuf::from));
    }
    dirs
}

/// Checks a directory that the user has chosen on their computer.
fn new_root(destination: &str, temporary: &[PathBuf]) -> Result<PathBuf> {
    let invalid = |problem: &str| CoreError::Config(format!("'{destination}' {problem}"));
    let path = Path::new(destination);
    if !path.is_absolute() || destination.contains('\0') {
        return Err(invalid("is not an absolute path"));
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid("must not contain '..'"));
    }
    let root = std::path::absolute(path).map_err(failed(destination))?;
    let real = resolve_missing(&root);
    if real.parent().is_none() {
        return Err(invalid(
            "is a whole file system; choose a directory for the project",
        ));
    }
    let is_temporary = |dir: &PathBuf| real.starts_with(resolve_missing(dir));
    if temporary.iter().any(is_temporary) {
        return Err(invalid(
            "is in a directory for temporary files, which the system deletes at some point",
        ));
    }
    // Also if one of the directories above it is a file.
    let existing = root.ancestors().find(|dir| dir.exists());
    if existing.is_some_and(|existing| !existing.is_dir()) {
        return Err(invalid("is not a directory"));
    }
    Ok(root)
}

fn required<'a>(value: &'a str, what: &str) -> Result<&'a str> {
    match value.trim() {
        "" => Err(CoreError::Config(format!("{what} is required"))),
        value => Ok(value),
    }
}

/// None for text that is missing or blank.
fn given(value: &Option<String>) -> Option<&str> {
    let value = value.as_deref().map(str::trim);
    value.filter(|value| !value.is_empty())
}

fn read_text(file: &Planned) -> String {
    /// Such files are not written by hand, and say nothing about the design.
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let is_small = |m: cap_std::fs::Metadata| m.len() <= MAX_BYTES;
    if !file.origin.metadata(&file.source).is_ok_and(is_small) {
        return String::new();
    }
    let bytes = file.origin.read(&file.source).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Names of the subcircuits in netlists.
fn subcircuits(texts: &[String]) -> Vec<&str> {
    let mut names = Vec::new();
    for line in texts.iter().flat_map(|text| text.lines()) {
        let mut words = line.split_whitespace();
        if words
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case(".subckt"))
        {
            names.extend(words.next());
        }
    }
    names
}

/// Whether a file is included with a directory in front, so that it has to stay where it is.
fn includes_directories(text: &str) -> bool {
    text.lines().any(|line| {
        let file = line.trim_start().strip_prefix("`include");
        let file = file.and_then(|rest| rest.split('"').nth(1));
        file.is_some_and(|file| file.trim_start_matches("./").contains('/'))
    })
}

/// What the files say about the design.
#[derive(Default)]
struct Findings {
    /// Positions of files, in the order that they are compiled in.
    source_files: Vec<usize>,
    sim_files: Vec<usize>,
    top_module: Option<String>,
    clock_port: Option<String>,
}

/// Finds the files below what the user has chosen.
fn collect(store: &ProjectStore, request: &CreateProjectRequest) -> Result<Vec<Import>> {
    let is_analog = request.domain == DesignDomain::Analog;
    let is_relevant: fn(&str) -> bool = match is_analog {
        true => |name| is_circuit(name) || is_constraint(name),
        false => |name| is_rtl(name) || is_constraint(name),
    };
    let mut plan = Plan::default();
    let mut imports: Vec<Import> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for (chosen, path) in request.import_paths.iter().enumerate() {
        let path = required(path, "the path of a file to import")?;
        let is_anywhere = store.scope == ProjectScope::AnyLocation;
        let source = match is_anywhere && Path::new(path).is_absolute() {
            // There may be no workspace yet.
            true => resolve_absolute(path)?,
            false => resolve(&store.workspace()?, store.scope, path)?,
        };
        let is_dir = source.real.is_dir();
        // Whoever chooses a single file wants it, whatever it is.
        plan.filter = is_dir.then_some(is_relevant);
        let target = match (is_dir, source.real.file_name()) {
            (false, Some(name)) => name.into(),
            _ => PathBuf::new(),
        };
        plan.add(&source.origin, source.path, target, Path::new(path));
        plan.check_size()?;
        for file in plan.files.split_off(0) {
            let real = match is_dir {
                true => source.real.join(&file.target),
                false => source.real.clone(),
            };
            if !seen.insert(real.clone()) {
                continue;
            }
            let inner = portable(&file.target);
            let is_circuit = is_analog && is_circuit(&inner);
            imports.push(Import {
                chosen,
                folder: match is_constraint(&inner) {
                    true => Folder::Constraints,
                    false => Folder::Sources,
                },
                is_listed: is_circuit || (!is_analog && is_rtl(&inner)),
                inner,
                real,
                file,
                path: String::new(),
                is_copied: false,
            });
        }
    }
    Ok(imports)
}

/// Sorts Verilog files into design and testbench.
fn examine_rtl(
    imports: &mut Vec<Import>,
    texts: &mut Vec<String>,
    request: &CreateProjectRequest,
    scan: &RtlScanner,
) -> Findings {
    // Headers of the C++ code around a design are not needed.
    let is_needed = |import: &Import| {
        let name = import.inner.rsplit('/').next().unwrap_or_default();
        let is_chosen_file = import.file.target.components().count() == 1
            && Path::new(request.import_paths[import.chosen].trim()).file_name()
                == import.real.file_name();
        !is_ambiguous(name)
            || is_chosen_file
            || imports.iter().zip(texts.iter()).any(|(other, text)| {
                other.is_listed && !is_ambiguous(&other.inner) && text.contains(name)
            })
    };
    let needed: Vec<bool> = imports.iter().map(is_needed).collect();
    let mut keep = needed.iter();
    imports.retain(|_| *keep.next().expect("one for each"));
    let mut keep = needed.iter();
    texts.retain(|_| *keep.next().expect("one for each"));

    let mut files: Vec<(String, String)> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for (i, import) in imports.iter().enumerate().filter(|(_, i)| i.is_listed) {
        // With the directories above, whose names tell testbenches from designs.
        let path = portable(&import.real);
        positions.insert(path.clone(), i);
        files.push((path, texts[i].clone()));
    }
    let report = scan(&files, given(&request.top_module));
    let find = |paths: &[String]| -> Vec<usize> {
        let positions = paths.iter().filter_map(|path| positions.get(path));
        positions.copied().collect()
    };
    let mut sim_files = find(&report.testbench_files);
    sim_files.extend(find(&report.sim_helper_files));
    for i in &sim_files {
        imports[*i].folder = Folder::Sim;
    }
    Findings {
        source_files: find(&report.rtl_files),
        sim_files,
        top_module: report.suggested_top_module,
        clock_port: report.suggested_clock_port,
    }
}

/// The name of a file, together with its directories from the first one that tells that it is not
/// used any more.
fn legacy_part(inner: &str) -> &str {
    let mut rest = inner;
    while let Some((dir, inside)) = rest.split_once('/') {
        if is_legacy(dir) {
            break;
        }
        rest = inside;
    }
    rest
}

/// Decides where each file goes. `texts` belong to the files in the same order.
fn place(
    imports: &mut [Import],
    texts: &[String],
    destination: &Destination,
    request: &CreateProjectRequest,
    is_local: bool,
) {
    let project_dir = destination.real_root.join(&destination.dir);
    let folders = [Folder::Sources, Folder::Sim, Folder::Constraints];
    // Files in one of them already have their place.
    let inside_folder =
        |real: &Path| folders.map(|folder| real.starts_with(project_dir.join(folder.name())));
    let keeps_directories: HashSet<usize> = imports
        .iter()
        .zip(texts)
        .filter(|(import, text)| import.is_listed && includes_directories(text))
        .map(|(import, _)| import.chosen)
        .collect();

    for import in imports.iter_mut() {
        let inside = import.real.strip_prefix(&destination.real_root).ok();
        if inside_folder(&import.real).contains(&true)
            || (!request.copy_sources && inside.is_some())
        {
            import.path = portable(inside.expect("the project is inside of the workspace"));
            continue;
        }
        let real = import.real.to_string_lossy();
        // Other programs find it there as well, unless they run in a container or elsewhere.
        // Simulations only take files of the workspace.
        if !request.copy_sources
            && is_local
            && import.folder == Folder::Sources
            && import.is_listed
            && is_plain_path(&real)
        {
            import.path = real.into_owned();
            continue;
        }
        import.is_copied = true;
    }

    let name_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    // Names in one folder differ in more than case, for the sake of Windows and macOS.
    let mut count: HashMap<(Folder, String), usize> = HashMap::new();
    let copied = |import: &&mut Import| import.is_copied;
    for import in imports.iter_mut().filter(copied) {
        let name = name_of(&import.inner).to_lowercase();
        *count.entry((import.folder, name)).or_default() += 1;
    }
    let mut taken: HashSet<String> = HashSet::new();
    for import in imports.iter_mut().filter(copied) {
        let name = name_of(&import.inner).to_lowercase();
        let is_unique = count[&(import.folder, name)] == 1;
        let mut path = match is_unique && !keeps_directories.contains(&import.chosen) {
            true => legacy_part(&import.inner).to_string(),
            false => import.inner.clone(),
        };
        // Two directories may have the same file inside.
        let mut number = 1;
        while !taken.insert(format!("{}/{}", import.folder.name(), path.to_lowercase())) {
            number += 1;
            let chosen = Path::new(request.import_paths[import.chosen].trim());
            let chosen = chosen.file_name().unwrap_or_default().to_string_lossy();
            path = match (chosen == import.inner.as_str(), number) {
                (false, 2) => format!("{chosen}/{}", import.inner),
                _ => format!("{number}/{}", import.inner),
            };
        }
        import.path = destination.inside(&format!("{}/{path}", import.folder.name()));
        import.file.target = PathBuf::from(&import.path);
    }
}

fn configuration(
    request: &CreateProjectRequest,
    clock_port: Option<String>,
    sdc: Option<String>,
) -> Result<openhighway_core::ConfigValues> {
    let (clock_key, sdc_key) = match request.backend_id.trim() {
        "orfs" => ("clock_port", "custom_sdc_file"),
        "librelane" => ("CLOCK_PORT", "PNR_SDC_FILE"),
        _ => return Ok(Default::default()),
    };
    let mut config = serde_json::Map::new();
    config.extend(clock_port.map(|port| (clock_key.into(), json!(port))));
    config.extend(sdc.map(|path| (sdc_key.into(), json!(path))));
    Ok(serde_json::from_value(config.into())?)
}

/// Fails if one of the files would replace another one, before anything is written.
fn check_free(workspace: &Workspace, imports: &[Import]) -> Result<()> {
    for import in imports.iter().filter(|import| import.is_copied) {
        let existing = match workspace.dir.open(&import.file.target) {
            Ok(existing) => existing,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(&import.path)(e)),
        };
        let is_file = existing.metadata()?.is_file();
        if !is_file || !same_content(import.file.origin.open(&import.file.source)?, existing)? {
            return Err(occupied(&import.path));
        }
    }
    Ok(())
}

fn occupied(path: &str) -> CoreError {
    CoreError::Conflict(format!("'{path}' already exists with other content"))
}

impl ProjectStore {
    /// Creates a project in a directory of its own, together with the files that the user has
    /// chosen, and opens it. Never replaces a file. Use `openhighway_rtl::create_project`, which
    /// has the scanner.
    pub fn create_project(
        &self,
        request: &CreateProjectRequest,
        scan: &RtlScanner,
    ) -> Result<OpenedProject> {
        self.create_project_outside(request, scan, &temporary_dirs())
    }

    pub(crate) fn create_project_outside(
        &self,
        request: &CreateProjectRequest,
        scan: &RtlScanner,
        temporary: &[PathBuf],
    ) -> Result<OpenedProject> {
        let name = required(&request.name, "the name of the project")?;
        let backend_id = required(&request.backend_id, "the backend")?;
        let pdk = required(&request.pdk, "the PDK")?;
        let destination = self.destination(&request.destination_dir, temporary)?;
        let slug = file_stem(name).unwrap_or_else(|| "project".into());
        let path = destination.inside(&format!("{slug}.{OHW_EXTENSION}"));
        // `Path::exists` is false for links that lead nowhere.
        if destination.root.join(&path).symlink_metadata().is_ok() {
            return Err(CoreError::Conflict(format!("'{path}' already exists")));
        }

        let mut imports = collect(self, request)?;
        let mut texts: Vec<String> = Vec::new();
        texts.extend(imports.iter().map(|import| match import.is_listed {
            true => read_text(&import.file),
            false => String::new(),
        }));
        let findings = match request.domain {
            DesignDomain::Analog => {
                let listed = (0..imports.len()).filter(|i| imports[*i].is_listed);
                let subcircuits = subcircuits(&texts);
                Findings {
                    source_files: listed.collect(),
                    top_module: match subcircuits[..] {
                        [name] => Some(name.into()),
                        _ => None,
                    },
                    ..Findings::default()
                }
            }
            _ => examine_rtl(&mut imports, &mut texts, request, scan),
        };
        let target = request.target.clone().unwrap_or(match cfg!(windows) {
            true => ExecutionTargetConfig::Docker {
                image: String::new(),
                mounts: vec![],
            },
            false => ExecutionTargetConfig::Local { tool_root: None },
        });
        let is_local = matches!(target, ExecutionTargetConfig::Local { .. });
        place(&mut imports, &texts, &destination, request, is_local);

        let paths = |files: &[usize]| files.iter().map(|i| imports[*i].path.clone()).collect();
        let mut constraints = imports.iter().filter(|i| extension(&i.inner) == "sdc");
        let sdc = match (constraints.next(), constraints.next()) {
            (Some(only), None) => Some(only.path.clone()),
            _ => None,
        };
        let given = |value| given(value).map(String::from);
        let clock_port = given(&request.clock_port).or(findings.clock_port);
        let top_module = given(&request.top_module).or(findings.top_module);
        let now = Utc::now();
        let project = ProjectManifest {
            id: unique_id(&slug),
            name: name.into(),
            domain: request.domain,
            pdk: pdk.into(),
            backend_id: backend_id.into(),
            top_module: top_module.unwrap_or_default(),
            source_files: paths(&findings.source_files),
            sim_files: paths(&findings.sim_files),
            sim_profiles: vec![],
            target,
            config: configuration(request, clock_port, sdc)?,
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: now,
            updated_at: now,
        };

        std::fs::create_dir_all(&destination.root).map_err(failed(&request.destination_dir))?;
        let workspace = Workspace::open(&destination.root)?;
        check_free(&workspace, &imports)?;
        for folder in [SOURCES_DIR, SIM_DIR, CONSTRAINTS_DIR, LOGS_DIR, OUTPUTS_DIR] {
            let folder = destination.inside(folder);
            let created = workspace.dir.create_dir_all(&folder);
            created.map_err(failed(&folder))?;
        }
        for import in imports.iter().filter(|import| import.is_copied) {
            match copy(&workspace, &import.file).map_err(failed(&import.path))? {
                Copied::Yes => {}
                Copied::Occupied => return Err(occupied(&import.path)),
            }
        }
        // Last, so that a project file always has its sources.
        let mut text = serde_json::to_string_pretty(&ProjectFileEnvelope::new(project.clone()))?;
        text.push('\n');
        workspace.write(&path, &text, false)?;

        match self.scope {
            ProjectScope::Workspace => self.opened(path, project),
            ProjectScope::AnyLocation => {
                let file = destination.root.join(path);
                self.enter(destination.root);
                self.opened(file.to_string_lossy().into_owned(), project)
            }
        }
    }

    fn destination(&self, destination: &str, temporary: &[PathBuf]) -> Result<Destination> {
        let destination = required(destination, "the directory of the project")?;
        if self.scope == ProjectScope::AnyLocation {
            let root = new_root(destination, temporary)?;
            return Ok(Destination {
                real_root: resolve_missing(&root),
                root,
                dir: String::new(),
            });
        }
        let workspace = self.workspace()?;
        let dir = portable(&workspace.relative(destination)?);
        if !is_plain_path(&dir) {
            return Err(CoreError::Config(format!(
                "'{dir}' cannot be used: the tools do not support spaces and special characters in paths"
            )));
        }
        if dir.split('/').any(|part| CLOSED_DIRS.contains(&part)) {
            return Err(CoreError::Config(format!(
                "'{dir}' is inside of a directory that is not for projects"
            )));
        }
        match workspace.is_dir(&dir) {
            Ok(true) | Err(CoreError::NotFound(_)) => {}
            Ok(false) => {
                return Err(CoreError::Config(format!("'{dir}' is not a directory")));
            }
            Err(e) => return Err(e),
        }
        Ok(Destination {
            real_root: workspace.real_root.clone(),
            root: self.workspace_root(),
            dir,
        })
    }
}
