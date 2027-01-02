//! Checks a project for mistakes that would otherwise show up minutes into a flow.

use openhighway_core::{
    CoreError, DesignDomain, DiagnosticSeverity, ExecutionTargetConfig, PreflightIssue,
    PreflightRequest, PreflightResponse, ProjectManifest, QuickFix, QuickFixAction, Result,
};
use openhighway_workspace::{
    Workspace, is_circuit, is_filelist, is_systemverilog, is_verilog, is_verilog_header,
    map_setting,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fs::File as DiskFile;
use std::io::ErrorKind;
use std::path::Path;

use crate::classify::{File, Kind, classify, dependencies};
use crate::filelist::listed_files;
use crate::lexer::{tokens, without_comments};
use crate::macro_channels::narrow_channel_problems;
use crate::macro_checks::{
    MacroProblem, behavioral_models, blocked_strap_problems, design as design_of,
    instance_problems, missing_modules, missing_stubs, power_problems, supply_pin_problems,
    unplaced_problems,
};
use crate::macro_origins::place_origins;
use crate::macro_pins::{given_parameters, listed};
use crate::macro_room::MacroRoom;
use crate::routing_layers::layer_problems;
use crate::selection::defines_module;
use crate::small_design;
use crate::structure::Structure;
use crate::top::{self, Top};

/// With this many pins, an area that is calculated from the cells is often too small for them.
const MANY_PINS: u32 = 250;
/// Larger designs are not estimated. Their cores are large enough for most macros.
const MAX_GATES: u64 = 50_000;

/// Names of the settings that matter here. They differ between the backends.
struct Keys {
    clock_port: &'static str,
    die_area: &'static str,
    constraints: &'static [&'static str],
    /// Name of the constraint file among the further settings.
    extra_constraints: &'static str,
    /// Overrides of parameters.
    parameters: Option<&'static str>,
    /// Further settings by the names of the tools.
    extra: &'static str,
    /// The lowest and the highest layer for wires.
    routing_layers: [&'static str; 2],
}

fn keys(backend_id: &str) -> Option<Keys> {
    match backend_id {
        "orfs" => Some(Keys {
            clock_port: "clock_port",
            die_area: "die_area",
            constraints: &["custom_sdc_file"],
            extra_constraints: "SDC_FILE",
            parameters: Some(small_design::PARAMETERS),
            extra: "extra_mk_vars",
            routing_layers: ["min_routing_layer", "max_routing_layer"],
        }),
        "librelane" => Some(Keys {
            clock_port: "CLOCK_PORT",
            die_area: "DIE_AREA",
            constraints: &["PNR_SDC_FILE"],
            extra_constraints: "PNR_SDC_FILE",
            parameters: None,
            extra: "extra_json",
            routing_layers: ["RT_MIN_LAYER", "RT_MAX_LAYER"],
        }),
        _ => None,
    }
}

/// Whether the flow of a project simulates a circuit, whatever else the project has. Such a flow needs neither
/// RTL nor a top module: a netlist can be a complete testbench.
pub fn is_simulated_circuit(project: &ProjectManifest) -> bool {
    project.domain == DesignDomain::Analog || project.backend_id == "spice"
}

struct Checks {
    issues: Vec<PreflightIssue>,
}

impl Checks {
    fn add(
        &mut self,
        severity: DiagnosticSeverity,
        code: &str,
        title: &str,
        detail: String,
    ) -> &mut PreflightIssue {
        self.issues.push(PreflightIssue {
            severity,
            code: code.into(),
            title: title.into(),
            detail,
            quick_fix: None,
        });
        self.issues.last_mut().expect("was just added")
    }

    /// `key` is the setting or the macro that names the file.
    fn add_unreadable(&mut self, code: &str, title: &str, path: &str, key: &str) {
        let advice = access_advice();
        let detail = format!("There is no permission to read '{path}' ({key}). {advice}");
        self.add(DiagnosticSeverity::Error, code, title, detail);
    }

    fn add_macro_problems(&mut self, problems: Vec<MacroProblem>) {
        for problem in problems {
            let title = match problem.code {
                "missing_module" => "Module is not among the sources",
                "missing_macro_stub" => "Macro is unknown to synthesis",
                "unknown_macro_instance" => "Placed macro is not in the RTL",
                "unplaced_macro" => "Macro has no place in the floorplan",
                "macro_pins_along_straps" => "Macro may get no power",
                "macro_origin_ignored" => "Origin of a macro is not used",
                "unknown_supply_pin" => "Supply pin is not in the LEF file of the macro",
                "macro_blocks_top_straps" => "Macro leaves no space for its power straps",
                "narrow_macro_channel" => "Narrow strip beside a macro",
                _ => "Problem with a macro",
            };
            let detail = format!("{}.", problem.message);
            self.add(problem.severity, problem.code, title, detail);
        }
    }
}

/// Text of a setting. Forms send numbers as text as well.
pub(crate) fn text(project: &ProjectManifest, key: &str) -> String {
    match project.config.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().into(),
        Some(other) => other.to_string(),
    }
}

/// Where a file that a project refers to is.
enum Located {
    /// Text without comments, or None if it cannot be read.
    Here(Option<String>),
    Missing,
    /// It is there, but this user has no permission to read it.
    Unreadable,
    /// On the execution target, as far as can be told.
    Elsewhere,
}

fn locate(workspace: &Workspace, project: &ProjectManifest, path: &str) -> Result<Located> {
    let is_ssh = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
    let is_local = matches!(project.target, ExecutionTargetConfig::Local { .. });
    let Ok(inside) = workspace.relative_path(path) else {
        // Such as a file of a PDK inside of a container.
        let path = Path::new(path);
        return Ok(match is_local {
            true if is_denied(path) => Located::Unreadable,
            true if !path.is_file() => Located::Missing,
            _ => Located::Elsewhere,
        });
    };
    if inside.is_empty() || workspace.is_dir(&inside).unwrap_or(false) {
        return Ok(Located::Missing);
    }
    match workspace.read_lossy(&inside) {
        Ok(text) => Ok(Located::Here(Some(without_comments(&text)))),
        Err(CoreError::NotFound(_)) if is_ssh => Ok(Located::Elsewhere),
        Err(CoreError::NotFound(_)) => Ok(Located::Missing),
        Err(CoreError::Config(_) | CoreError::Io(_))
            if is_denied(&workspace.root().join(&inside)) =>
        {
            Ok(Located::Unreadable)
        }
        // Too large, or behind a link that leads out of the workspace.
        Err(CoreError::Config(_) | CoreError::Io(_)) => Ok(Located::Here(None)),
        Err(e) => Err(e),
    }
}

/// Whether the tools cannot read a file either, because this user may not. The workspace gives the same error for
/// links that lead out of it, which the tools can follow.
fn is_denied(path: &Path) -> bool {
    let is_permission = |e: std::io::Error| e.kind() == ErrorKind::PermissionDenied;
    match path.metadata() {
        // Opening a pipe could block forever, and Windows opens no directories.
        Ok(metadata) if !metadata.is_file() => false,
        Ok(_) => DiskFile::open(path).is_err_and(is_permission),
        Err(e) => is_permission(e),
    }
}

/// What to do about files that cannot be read.
fn access_advice() -> &'static str {
    match cfg!(target_os = "macos") {
        true => {
            "Give your user read access to it and to the directories above it. macOS may also ask for access to its folder in System Settings > Privacy & Security > Files and Folders."
        }
        false => "Give your user read access to it and to the directories above it.",
    }
}

/// Why no flow can use one of the sources, for those who do not need its text.
fn problems_of(
    workspace: &Workspace,
    project: &ProjectManifest,
    path: &str,
) -> Result<Vec<PreflightIssue>> {
    let located = locate(workspace, project, path)?;
    source_problems(workspace, project, path, &located)
}

/// Why no flow can use one of the sources.
fn source_problems(
    workspace: &Workspace,
    project: &ProjectManifest,
    path: &str,
    located: &Located,
) -> Result<Vec<PreflightIssue>> {
    let mut checks = Checks { issues: vec![] };
    let error = DiagnosticSeverity::Error;
    if is_filelist(path) {
        // Tools take everything among the sources for code, whatever its name is.
        let detail = format!(
            "'{path}' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists."
        );
        let title = "Filelist among the source files";
        checks.add(error, "filelist_in_sources", title, detail);
    }
    let (code, title, detail) = match located {
        Located::Missing => (
            "missing_source",
            "Source file is missing",
            format!("'{path}' does not exist in the workspace."),
        ),
        Located::Unreadable => (
            "unreadable_source",
            "Source file cannot be read",
            format!(
                "There is no permission to read '{path}'. {}",
                access_advice()
            ),
        ),
        Located::Here(_) if is_filelist(path) => {
            let missing = missing_in_list(workspace, project, path)?;
            let detail = match &missing[..] {
                [] => return Ok(checks.issues),
                [file] => format!("'{path}' lists {file}, which does not exist in the workspace."),
                files => format!(
                    "'{path}' lists files that do not exist in the workspace: {}.",
                    listed(files)
                ),
            };
            let title = "File of a filelist is missing";
            ("missing_filelist_entry", title, detail)
        }
        Located::Here(_) | Located::Elsewhere => return Ok(checks.issues),
    };
    checks.add(error, code, title, detail);
    Ok(checks.issues)
}

/// The files that a list and the lists in it name, but that are not there, in quotation marks.
fn missing_in_list(
    workspace: &Workspace,
    project: &ProjectManifest,
    path: &str,
) -> Result<Vec<String>> {
    // Like a source of the project, so that it does not matter how somebody has written the path.
    let path = workspace.relative_path(path)?;
    let mut missing = Vec::new();
    for file in listed_files(workspace, &path) {
        if matches!(locate(workspace, project, &file.path)?, Located::Missing) {
            missing.push(format!("'{}'", file.name));
        }
    }
    Ok(missing)
}

/// The sources that the flow of a project cannot do without, but that are missing or cannot be read. A part of
/// [`preflight`] for those who do not want to wait for the rest, or who may have good reasons to run a flow in
/// spite of it. Files that can only be checked on the execution target are left out.
pub fn unusable_sources(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Result<Vec<PreflightIssue>> {
    // Circuits do not take part in the synthesis of a digital block, and RTL not in the simulation of a circuit.
    let is_used = |path: &&String| is_circuit(path) == is_simulated_circuit(project);
    let sources = project.source_files.iter().filter(is_used);
    let problems = sources.map(|path| problems_of(workspace, project, path));
    let problems = problems.collect::<Result<Vec<_>>>()?;
    Ok(problems.into_iter().flatten().collect())
}

/// The same as [`unusable_sources`] for the constraints that the user has chosen instead of the generated ones.
pub fn unusable_constraints(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Result<Vec<PreflightIssue>> {
    let mut checks = Checks { issues: vec![] };
    let keys = keys(&project.backend_id).filter(|_| !is_simulated_circuit(project));
    for key in keys.iter().flat_map(|keys| keys.constraints) {
        let path = text(project, key);
        if path.is_empty() {
            continue;
        }
        match locate(workspace, project, &path)? {
            Located::Missing => {
                let detail = format!("'{path}' ({key}) does not exist in the workspace.");
                let title = "Constraint file is missing";
                let severity = DiagnosticSeverity::Error;
                checks.add(severity, "missing_constraints", title, detail);
            }
            Located::Unreadable => {
                let title = "Constraint file cannot be read";
                checks.add_unreadable("unreadable_constraints", title, &path, key);
            }
            Located::Here(_) | Located::Elsewhere => {}
        }
    }
    Ok(checks.issues)
}

/// Fails if any of the files that a tool is about to read as RTL is a list of files instead. The error also names what
/// is missing of the files in the lists. `sources` are those of the project, others that were chosen instead, or both:
/// a list that is there more than once is told once.
pub fn refuse_filelists(
    workspace: &Workspace,
    project: &ProjectManifest,
    sources: &[String],
) -> Result<()> {
    let mut told = BTreeSet::new();
    let lists = sources.iter();
    let lists = lists.filter(|path| is_filelist(path) && told.insert(path.as_str()));
    let problems = lists.map(|path| problems_of(workspace, project, path));
    let problems = problems.collect::<Result<Vec<_>>>()?;
    refuse(problems.into_iter().flatten().collect())
}

/// One error for all problems, if there are any.
fn refuse(problems: Vec<PreflightIssue>) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    let texts = problems
        .iter()
        .map(|p| format!("{}: {}", p.title, p.detail));
    Err(CoreError::Config(texts.collect::<Vec<_>>().join(" ")))
}

/// The Verilog sources of a project with their headers, for audits. Fails if there are none or only headers, which are
/// just parts of other files, if any source is missing or cannot be read, or if one is a list of files instead of code.
/// Circuits count as well, like in `openhighway check`: without one of them, the project is not what it says it is. An
/// audit that goes on without a file would complain about modules that are in there, or miss what is wrong with them.
pub(crate) fn audited_sources<'p>(
    workspace: &Workspace,
    project: &'p ProjectManifest,
) -> Result<Vec<&'p String>> {
    // A list stands for many of them, so it is told first.
    refuse_filelists(workspace, project, &project.source_files)?;
    for file in &project.source_files {
        refuse(problems_of(workspace, project, file)?)?;
    }
    let sources = project.source_files.iter();
    let verilog: Vec<&String> = sources
        .filter(|path| is_verilog(path) || is_verilog_header(path))
        .collect();
    match verilog.iter().any(|path| is_verilog(path)) {
        true => Ok(verilog),
        false => Err(CoreError::Config(
            "the project has no Verilog sources to check".into(),
        )),
    }
}

/// Finds missing and misplaced files, and settings that do not fit to them. Reads the sources, but
/// starts no tools.
pub fn preflight(workspace: &Workspace, request: &PreflightRequest) -> Result<PreflightResponse> {
    use DiagnosticSeverity::{Error, Info, Warning};
    // As a run places its macros.
    let mut project = request.project.clone();
    let unused_origins = place_origins(workspace, &mut project);
    let project = &project;
    let is_digital = !is_simulated_circuit(project)
        && match project.domain {
            DesignDomain::Digital => true,
            // Their digital blocks go through the same flows.
            DesignDomain::MixedSignal => keys(&project.backend_id).is_some(),
            DesignDomain::Analog => false,
        };
    let mut checks = Checks { issues: vec![] };

    let mut paths: Vec<&str> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    // Whether all sources are known, so that what is not in them does not exist.
    let mut is_complete = true;
    for path in &project.source_files {
        let located = locate(workspace, project, path)?;
        let problems = source_problems(workspace, project, path, &located)?;
        checks.issues.extend(problems);
        match located {
            // The modules in the listed files are not missing in the design.
            _ if is_filelist(path) => is_complete = false,
            Located::Here(_) if is_circuit(path) => {}
            Located::Here(text) => {
                is_complete &= text.is_some();
                paths.push(path);
                texts.push(text.unwrap_or_default());
            }
            Located::Missing | Located::Unreadable => is_complete = false,
            Located::Elsewhere => {
                is_complete = false;
                let detail = format!(
                    "'{path}' is not in the local workspace. It has to exist on the execution target."
                );
                checks.add(
                    Info,
                    "remote_source",
                    "Source file cannot be checked",
                    detail,
                );
            }
        }
    }
    if project.backend_id == "librelane" {
        check_macro_streamout(project, &mut checks);
    }
    check_macro_files(workspace, project, &mut checks)?;
    if !is_digital {
        return Ok(finish(checks));
    }
    if let Some(keys) = keys(&project.backend_id) {
        for problem in layer_problems(project, keys.routing_layers, keys.extra) {
            let issue = checks.add(Error, problem.code, problem.title, problem.detail);
            issue.quick_fix = Some(problem.fix);
        }
    }
    if project.source_files.iter().all(|path| is_circuit(path)) {
        let detail = "Add the RTL files of the design to the project.".to_string();
        checks.add(Error, "no_sources", "No source files", detail);
        return Ok(finish(checks));
    }

    let files: Vec<File> = paths
        .iter()
        .zip(&texts)
        .map(|(p, t)| File::new(p, t))
        .collect();
    let dependencies = dependencies(&files);
    let kinds = classify(&files, &dependencies);
    for (file, kind) in files.iter().zip(&kinds) {
        let (code, title, what) = match kind {
            Kind::Rtl => continue,
            Kind::Testbench => (
                "testbench_in_sources",
                "Testbench among the sources",
                "a testbench",
            ),
            Kind::Helper => (
                "simulation_file_in_sources",
                "Simulation file among the sources",
                "only for simulation, such as assertions or a scoreboard",
            ),
        };
        let detail = format!(
            "'{}' looks like it is {what}. Synthesis may fail on it, so remove it from the source files.",
            file.path
        );
        checks.add(Warning, code, title, detail);
    }
    check_order(&files, &mut checks);

    let name = project.top_module.trim();
    let design: Vec<&File> = files.iter().collect();
    let found = top::find_module(&design, name);
    // Not found here if only simulation sees it, or if a macro makes up its name.
    let is_mentioned = || texts.iter().any(|text| tokens(text).contains(&name));
    if found.is_none() && is_complete && (name.is_empty() || !is_mentioned()) {
        let rtl = files
            .iter()
            .zip(&kinds)
            .filter(|(_, kind)| **kind == Kind::Rtl);
        let rtl: Vec<&File> = rtl.map(|(file, _)| file).collect();
        let hint =
            top::find_top(&rtl).map(|top| format!(" The sources suggest '{}'.", top.module.name));
        let detail = match name {
            "" => "The project has no top module.".to_string(),
            name => format!("No source file has a module called '{name}'."),
        };
        let detail = detail + &hint.unwrap_or_default();
        checks.add(
            Error,
            "top_module_not_found",
            "Top module not found",
            detail,
        );
    }

    let Some(keys) = keys(&project.backend_id) else {
        return Ok(finish(checks));
    };
    check_padring(workspace, project, &mut checks)?;
    check_models(project, &files, &mut checks);
    checks.add_macro_problems(unused_origins);
    checks.add_macro_problems(supply_pin_problems(workspace, project));
    checks.add_macro_problems(blocked_strap_problems(workspace, project));
    checks.add_macro_problems(power_problems(workspace, project));
    checks.add_macro_problems(narrow_channel_problems(workspace, project));
    if is_complete {
        let sources = paths.iter().map(|path| path.to_string()).zip(texts.clone());
        let sources: Vec<(String, String)> = sources.collect();
        check_macro_parameters(project, &sources, &mut checks);
        if let Some(design) = design_of(project, &sources) {
            checks.add_macro_problems(missing_modules(project, &files, &design));
            checks.add_macro_problems(missing_stubs(workspace, project, &design));
            checks.add_macro_problems(instance_problems(project, &design.instances));
            checks.add_macro_problems(unplaced_problems(project, &design.instances));
        }
    }
    if project.backend_id == "orfs" {
        for key in ["PDN_TCL", "FOOTPRINT_TCL"] {
            let path = text(project, key);
            if path.is_empty() {
                continue;
            }
            match locate(workspace, project, &path)? {
                Located::Missing => {
                    let detail = format!("'{path}' ({key}) does not exist in the workspace.");
                    checks.add(Error, "missing_script", "Script is missing", detail);
                }
                Located::Unreadable => {
                    let title = "Script cannot be read";
                    checks.add_unreadable("unreadable_script", title, &path, key);
                }
                Located::Here(_) | Located::Elsewhere => {}
            }
        }
    }
    let mut constraints = keys.constraints.iter();
    let has_constraints = constraints.any(|key| !text(project, key).is_empty());
    let unusable = unusable_constraints(workspace, project)?;
    checks.issues.extend(unusable);
    if let Some(found) = found {
        // Constraints of the user name their clocks themselves. LibreLane needs the port anyway.
        if !(has_constraints && project.backend_id == "orfs") {
            check_clock(project, keys.clock_port, found, &design, &mut checks);
        }
        let settings = map_setting(project, keys.extra).unwrap_or_default();
        let clocks = top::clock_ports(found, &design);
        if clocks.len() > 1 && !has_constraints && !settings.contains_key(keys.extra_constraints) {
            let detail = format!(
                "Detected clocks: {}. Single-clock auto-generated SDC only constrains one clock; generate a multi-clock SDC file to define periods and async clock groups.",
                clocks.join(", ")
            );
            checks.add(
                Warning,
                "multiple_clocks_without_sdc",
                "Multiple clock inputs detected without a custom SDC file",
                detail,
            );
        }
        let overrides = overrides(project, keys.parameters);
        let pins = top::io_pins(found, &design, &overrides);
        let plan = project.floorplan.as_ref();
        let has_area = !text(project, keys.die_area).is_empty()
            || settings.contains_key("DIE_AREA")
            || plan.is_some_and(|plan| plan.die_area_um.is_some());
        if pins >= MANY_PINS && !has_area {
            let detail = format!(
                "'{name}' has about {pins} pins, but no die area is set ({}). The area that is calculated from the cells may have too little room for them.",
                keys.die_area
            );
            checks.add(
                Warning,
                "many_io_pins",
                "Many pins without a die area",
                detail,
            );
        }
        if is_complete
            && let Some((detail, fix)) = small_design::problem(project, found, &design, &overrides)
        {
            let title = "Core may be too small for its power grid";
            let issue = checks.add(Warning, "small_design_utilization", title, detail);
            issue.quick_fix = Some(fix);
        }
        if let Some(room) = MacroRoom::new(workspace, project) {
            let macros: Vec<&str> = project.macros.iter().map(|m| m.name.as_str()).collect();
            let structure = Structure::new(&design);
            let gates = structure.gates(found, &overrides, &macros, MAX_GATES);
            if let Some((detail, fix)) = room.problem(gates.filter(|_| is_complete)) {
                let title = "Core is too small for the macros";
                let issue = checks.add(Warning, "macro_die_area", title, detail);
                issue.quick_fix = Some(fix);
            }
        }
    }
    Ok(finish(checks))
}

fn finish(checks: Checks) -> PreflightResponse {
    let is_error = |issue: &PreflightIssue| matches!(issue.severity, DiagnosticSeverity::Error);
    PreflightResponse {
        ready: !checks.issues.iter().any(is_error),
        issues: checks.issues,
    }
}

/// A package has to be compiled before everything that uses it.
fn check_order(files: &[File], checks: &mut Checks) {
    for (i, file) in files.iter().enumerate() {
        for (package, _) in &file.source.packages {
            let users = files[..i].iter().filter(|user| {
                let source = &user.source;
                let is_own = source.packages.iter().any(|(name, _)| name == package);
                source.references.contains(package) && !is_own
            });
            let users: Vec<String> = users.map(|user| format!("'{}'", user.path)).collect();
            if users.is_empty() {
                continue;
            }
            let more = users.len().saturating_sub(3);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            let detail = format!(
                "'{}' defines the package '{package}', but comes after {}{more}, which use it. Move it before them.",
                file.path,
                users[..users.len().min(3)].join(", ")
            );
            let title = "Package comes after its users";
            checks.add(DiagnosticSeverity::Warning, "package_order", title, detail);
        }
    }
}

fn check_clock(
    project: &ProjectManifest,
    key: &str,
    top: Top,
    files: &[&File],
    checks: &mut Checks,
) {
    let module = top.module;
    let clock = match text(project, key) {
        // The default of both backends.
        text if text.is_empty() => "clk".to_string(),
        text => text,
    };
    if module.ports.iter().any(|port| port.name == clock) {
        return;
    }
    let detail = format!(
        "'{}' has no port called '{clock}', so the design would have no clock.",
        module.name
    );
    let title = "Clock port not found";
    let issue = checks.add(
        DiagnosticSeverity::Warning,
        "clock_port_not_found",
        title,
        detail,
    );
    let port = top::clock_ports(top, files).into_iter().next();
    issue.quick_fix = port.map(|port| QuickFix {
        id: "use-clock-port".into(),
        label: format!("Use '{port}' as the clock"),
        description: format!("Sets {key} to '{port}'."),
        action: QuickFixAction::SetConfig {
            key: key.into(),
            value: json!(port),
            rerun_from_node: None,
        },
    });
}

/// The views of the macros have to be where the flow reads them.
fn check_macro_files(
    workspace: &Workspace,
    project: &ProjectManifest,
    checks: &mut Checks,
) -> Result<()> {
    for reference in &project.macros {
        let library = reference.lib_path.as_deref().unwrap_or_default();
        if reference.gds_path.trim().is_empty() {
            let detail = format!(
                "The macro '{}' has no GDSII file, so the chip would have a hole there. Set its layout in the settings of the macro.",
                reference.name
            );
            let title = "Macro without a layout";
            checks.add(
                DiagnosticSeverity::Error,
                "missing_macro_file",
                title,
                detail,
            );
        }
        let mut missing = Vec::new();
        for path in [reference.lef_path.as_str(), &reference.gds_path, library] {
            if path.trim().is_empty() {
                continue;
            }
            let place = workspace.relative_path(path);
            let place = place.map_or_else(|_| path.into(), |inside| workspace.root().join(inside));
            if is_denied(&place) {
                let title = "File of a macro cannot be read";
                checks.add_unreadable("unreadable_macro_file", title, path, &reference.name);
            } else if !exists(workspace, project, path) {
                missing.push(format!("'{path}'"));
            }
        }
        if !missing.is_empty() {
            let detail = format!(
                "The macro '{}' needs {}, which the workspace does not have.",
                reference.name,
                listed(&missing)
            );
            let title = "File of a macro is missing";
            checks.add(
                DiagnosticSeverity::Error,
                "missing_macro_file",
                title,
                detail,
            );
        }
    }
    Ok(())
}

/// Like [`locate`], for files that may be too large to be read. True for those that cannot be checked.
fn exists(workspace: &Workspace, project: &ProjectManifest, path: &str) -> bool {
    let is_local = matches!(project.target, ExecutionTargetConfig::Local { .. });
    let is_ssh = matches!(project.target, ExecutionTargetConfig::SshRemote { .. });
    match workspace.relative_path(path) {
        Ok(_) => is_ssh || workspace.locate(path).is_ok_and(|path| path.is_file()),
        // Such as a file of a PDK inside of a container.
        Err(_) => !is_local || Path::new(path).is_file(),
    }
}

/// What a flow makes of an enabled padring, if that is nothing.
pub fn padring_problem(project: &ProjectManifest) -> Option<String> {
    let plan = project.floorplan.as_ref()?.padring.as_ref()?;
    (plan.enabled && project.backend_id == "librelane").then(|| {
        format!(
            "The Classic flow of LibreLane has no step for I/O cells, so it builds '{}' without its padring. Use the ORFS backend for the whole chip, or place the generated padring.tcl in a flow of your own.",
            project.top_module.trim()
        )
    })
}

fn check_padring(
    workspace: &Workspace,
    project: &ProjectManifest,
    checks: &mut Checks,
) -> Result<()> {
    if let Some(problem) = padring_problem(project) {
        let title = "The padring is not a part of the flow";
        checks.add(
            DiagnosticSeverity::Warning,
            "padring_not_in_flow",
            title,
            problem,
        );
    }
    let plan = project.floorplan.as_ref().and_then(|f| f.padring.as_ref());
    if project.backend_id != "orfs" || plan.is_none_or(|plan| !plan.enabled) {
        return Ok(());
    }
    let settings = map_setting(project, "extra_mk_vars").unwrap_or_default();
    // The only platform that comes with I/O cells
    let has_cells = project.pdk == "ihp-sg13g2"
        || ["ADDITIONAL_LEFS", "ADDITIONAL_GDS"]
            .iter()
            .all(|name| settings.contains_key(*name));
    if !has_cells {
        let detail = format!(
            "The platform '{}' of ORFS has no I/O cells. Set ADDITIONAL_LEFS, ADDITIONAL_GDS and ADDITIONAL_LIBS in 'extra_mk_vars' to those of the PDK, together with the files of macros.",
            project.pdk
        );
        let title = "I/O cells of the padring are missing";
        checks.add(
            DiagnosticSeverity::Warning,
            "padring_without_io_cells",
            title,
            detail,
        );
    }
    let path = text(project, "custom_sdc_file");
    if !path.is_empty()
        && let Located::Here(Some(constraints)) = locate(workspace, project, &path)?
        && !constraints.contains("_PAD")
    {
        let clock = text(project, "clock_port");
        let detail = format!(
            "'{path}' is for the ports of '{}', but the flow builds the chip around it, whose ports have the names of the signals of the pads with '_PAD', such as '{clock}_PAD'.",
            project.top_module.trim()
        );
        let title = "Constraints do not fit to the chip";
        checks.add(
            DiagnosticSeverity::Warning,
            "padring_constraints",
            title,
            detail,
        );
    }
    Ok(())
}

/// Models of memories are for simulation. Hard macros come as layouts instead.
fn check_models(project: &ProjectManifest, files: &[File], checks: &mut Checks) {
    for model in behavioral_models(&project.macros, files) {
        let (path, module) = (model.path, model.module);
        let advice = match model.is_registered {
            true => {
                "Remove the file from the sources: the flow takes the macro from its LEF, GDS and Liberty files, and makes an empty module for it where one is needed."
            }
            false => "Register the memory as a macro with its LEF, GDS and Liberty files instead.",
        };
        let detail = format!(
            "'{path}' describes how the memory '{module}' behaves, which is for simulation. Synthesis stops at such code, or builds the memory of flip-flops. {advice}"
        );
        let issue = checks.add(
            DiagnosticSeverity::Warning,
            "behavioral_macro_model",
            "Simulation model of a macro among the sources",
            detail,
        );
        issue.quick_fix = Some(QuickFix {
            id: "open-macro-model".into(),
            label: "Open the model".into(),
            description: format!("Opens '{path}'."),
            action: QuickFixAction::OpenFile {
                path: path.into(),
                line: None,
            },
        });
    }
}

/// ORFS makes the modules of macros from their Liberty files, which know no parameters. Yosys then stops at
/// instances that set some, as those of memories from OpenRAM often do. slang does not mind.
fn check_macro_parameters(
    project: &ProjectManifest,
    sources: &[(String, String)],
    checks: &mut Checks,
) {
    const KEY: &str = "hdl_frontend";
    let extra = map_setting(project, "extra_mk_vars").unwrap_or_default();
    let uses_slang = match text(project, KEY).as_str() {
        "" | "auto" => project.source_files.iter().any(|f| is_systemverilog(f)),
        frontend => frontend == "slang",
    };
    if project.backend_id != "orfs" || uses_slang || extra.contains_key("SYNTH_HDL_FRONTEND") {
        return;
    }
    for reference in &project.macros {
        let name = &reference.name;
        let has_library = reference
            .lib_path
            .as_ref()
            .is_some_and(|path| !path.trim().is_empty());
        if !has_library || sources.iter().any(|(_, text)| defines_module(text, name)) {
            continue;
        }
        let parameters = given_parameters(name, sources);
        if parameters.is_empty() {
            continue;
        }
        let detail = format!(
            "The RTL sets {} of the macro '{name}', but ORFS knows it from its Liberty file, which has no parameters. Yosys stops at this. Read the sources with slang, or remove the parameters.",
            parameters.join(", ")
        );
        let issue = checks.add(
            DiagnosticSeverity::Error,
            "macro_parameters",
            "Macro has no parameters",
            detail,
        );
        issue.quick_fix = Some(QuickFix {
            id: "use_slang_frontend".into(),
            label: "Read the sources with slang".into(),
            description: format!("Sets '{KEY}' to 'slang'."),
            action: QuickFixAction::SetConfig {
                key: KEY.into(),
                value: json!("slang"),
                rerun_from_node: None,
            },
        });
    }
}

/// With macros of these PDKs, Magic writes a GDSII file with several top cells, which the next step of
/// LibreLane cannot handle. KLayout does not, and is the default for the other PDKs already.
fn check_macro_streamout(project: &ProjectManifest, checks: &mut Checks) {
    const KEY: &str = "extra_json";
    const TOOL: &str = "PRIMARY_GDSII_STREAMOUT_TOOL";
    let is_affected = ["sky130", "gf180mcu"]
        .iter()
        .any(|pdk| project.pdk.starts_with(pdk));
    if !is_affected || project.macros.is_empty() {
        return;
    }
    let settings = map_setting(project, KEY);
    if settings.as_ref().is_some_and(|map| map.contains_key(TOOL)) {
        return;
    }
    let detail = format!(
        "By default, LibreLane takes the GDSII file that Magic writes. With macros in '{}', that file can have several top cells, and the flow then stops in KLayout.Render, after routing is done. Setting {TOOL} to 'klayout' in '{KEY}' avoids this.",
        project.pdk
    );
    let issue = checks.add(
        DiagnosticSeverity::Warning,
        "librelane_macro_streamout_tool",
        "LibreLane macro streamout may stall KLayout.Render with default Magic GDSII",
        detail,
    );
    // What cannot be read cannot be kept either.
    issue.quick_fix = settings.map(|mut settings| {
        settings.insert(TOOL.into(), json!("klayout"));
        let value = match project.config.get(KEY) {
            Some(Value::String(text)) if !text.trim().is_empty() => {
                json!(Value::Object(settings).to_string())
            }
            _ => Value::Object(settings),
        };
        QuickFix {
            id: "set_librelane_klayout_streamout".into(),
            label: "Use KLayout as Primary GDSII Streamout".into(),
            description: format!("Adds {TOOL} = klayout to '{KEY}', and keeps the rest of it."),
            action: QuickFixAction::SetConfig {
                key: KEY.into(),
                value,
                rerun_from_node: None,
            },
        }
    });
}

/// `WIDTH=32 DEPTH=4`
pub(crate) fn overrides(project: &ProjectManifest, key: Option<&str>) -> HashMap<String, i64> {
    let text = key.map(|key| text(project, key)).unwrap_or_default();
    let pairs = text
        .split_whitespace()
        .filter_map(|word| word.split_once('='));
    let numbers = pairs.filter_map(|(name, value)| Some((name.to_string(), value.parse().ok()?)));
    numbers.collect()
}
