//! Recognizes whether the inputs of a run have changed since.
//!
//! Each kind of result has a fingerprint of its own, so that a change of the analog circuit says nothing
//! about the layout of the digital design, and the other way round.
//!
//! Of the settings, only those of the active backend count (`config`). What the others had when they were
//! active (`backend_configs`) is no input of its results, so choosing another backend and coming back does
//! not make them outdated.

use openhighway_core::{
    AnalogAnalysisSpec, AnalogSetupConfig, AnalogSimView, DesignDomain, ExecutionTargetConfig,
    MixedSignalCosimSetup, ProjectManifest, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::files::Workspace;
use crate::foundry_name;
use crate::paths::{has_extension, include_dirs, is_circuit, is_verilog, is_verilog_header};

/// Another one would make the results of all earlier runs look outdated.
const VERSION: &str = "openhighway-inputs-1";
/// The same for the checks of analog layouts, and for co-simulations.
const ANALOG_VERIFY_VERSION: &str = "openhighway-analog-verify-1";
const COSIM_VERSION: &str = "openhighway-cosim-1";

/// The backend that simulates circuits. All others make digital layouts.
const ANALOG_BACKEND: &str = "spice";

/// Settings of the analog backend. Projects with both kinds of circuits may have them next to those of a
/// digital flow, which does not know them.
pub const ANALOG_SETTINGS: [&str; 9] = [
    "corners",
    "load_cap_pf",
    "load_pdk_models",
    "max_parallel",
    "ngspice_home",
    "output_node",
    "specs",
    "supply_tolerance_pct",
    "vdd_v",
];
/// Settings that digital backends have as well.
pub const SHARED_SETTINGS: [&str; 1] = ["pdk_root"];

/// In V, unless a co-simulation says something else.
const DEFAULT_SUPPLY_V: f64 = 1.8;

/// Only the names of included files are looked for in there.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Asks for the fingerprint of a project as it is now.
#[derive(Debug, Clone, Deserialize)]
pub struct FingerprintRequest {
    /// As a run would get it, with changes that are not saved yet.
    pub project: ProjectManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FingerprintResponse {
    /// Domain-scoped fingerprint for the active backend (`RunRecord.sources_fingerprint`).
    pub sources_fingerprint: String,
    /// Analog DRC/LVS fingerprint (`AnalogVerifyResult.sources_fingerprint`, `#112`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analog_verify_fingerprint: Option<String>,
    /// Mixed-signal Co-Simulation fingerprint (`MixedSignalCosimResult.sources_fingerprint`, `#113`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosim_fingerprint: Option<String>,
}

/// Answers a [`FingerprintRequest`].
pub fn fingerprint_now(
    workspace_root: &Path,
    request: &FingerprintRequest,
) -> Result<FingerprintResponse> {
    let project = &request.project;
    Ok(FingerprintResponse {
        sources_fingerprint: sources_fingerprint(workspace_root, project)?,
        analog_verify_fingerprint: analog_verify_fingerprint(workspace_root, project)?,
        cosim_fingerprint: cosim_fingerprint(workspace_root, project)?,
    })
}

/// SHA-256 of everything that decides the results of a flow of the backend of a project, and of the
/// content of all files that this names or that the sources include. The name of the project, its execution
/// target and its testbenches make no difference. Only local tools can read sources outside of the
/// workspace.
///
/// - Digital backends: the top module, the PDK, the backend, its settings, the sources except circuits, the
///   macros and the floorplan.
/// - `spice`: the top cell, the PDK, the settings of the backend, the circuits, and the analyses.
///
/// Settings that are kept for the other backends make no difference.
///
/// Files that cannot be read count as missing. Blocking: macros may be large.
pub fn sources_fingerprint(workspace_root: &Path, project: &ProjectManifest) -> Result<String> {
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    Ok(match project.backend_id == ANALOG_BACKEND {
        true => files.circuit(project),
        false => files.digital(project),
    })
}

/// SHA-256 of everything that decides the results of DRC and LVS of an analog layout: the PDK, the
/// circuits of the project, the top cell, and the layout. Whatever the backend of the project is. None if
/// the project has neither a circuit nor an analog layout.
pub fn analog_verify_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<String>> {
    let setup = project.analog_setup.as_ref();
    let layout = setup.and_then(|setup| text_of(setup.layout_path.as_ref()));
    let circuits = circuits(project);
    if layout.is_none() && circuits.is_empty() {
        return Ok(None);
    }
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    // The top module of a mixed-signal project is that of its RTL.
    let top = top_cell(project).or_else(|| {
        let is_analog = project.domain == DesignDomain::Analog;
        is_analog.then(|| project.top_module.trim())
    });
    let settings = json!({
        "pdk": pdk(project),
        "source_files": circuits,
        "top_cell": top,
        "layout_path": layout,
    });
    let mut inputs = files.with_included(circuits, project);
    if let Some(layout) = layout {
        inputs.push(layout.into());
        inputs.extend(parts_of_layout(&workspace, layout));
    }
    Ok(Some(files.fingerprint(
        ANALOG_VERIFY_VERSION,
        settings,
        &inputs,
        &[],
    )))
}

/// SHA-256 of everything that decides the results of the co-simulation that a project is set up for: the
/// PDK, the setup, the RTL, the circuit with the circuits of the project that it uses, and the top module.
/// Whatever the backend of the project is. None if it has no co-simulation.
pub fn cosim_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<String>> {
    let Some(setup) = &project.cosim_setup else {
        return Ok(None);
    };
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    let setup = complete(setup, project);
    let mut settings = json!({
        "pdk": pdk(project),
        "top_module": project.top_module.trim(),
        "cosim_setup": setup,
    });
    let mut inputs = files.with_included(setup.digital_sources, project);
    if let Some(netlist) = setup.analog_netlist {
        inputs.extend(files.circuits_of(netlist, project));
    }
    // It takes the place of the circuit in the netlist.
    if let Some((setup, netlist)) = extracted(project) {
        settings["extracted"] = json!([netlist, setup.top_cell]);
        inputs.push(netlist.into());
    }
    Ok(Some(files.fingerprint(
        COSIM_VERSION,
        settings,
        &inputs,
        &[],
    )))
}

/// The RTL that a digital flow reads: the Verilog files of a project, and what they include. Relative to
/// the workspace, except for files outside of it.
pub fn rtl_inputs(workspace_root: &Path, project: &ProjectManifest) -> Result<Vec<String>> {
    let workspace = Workspace::open(workspace_root)?;
    let sources = project.source_files.iter();
    let sources = sources.filter(|file| is_verilog(file) || is_verilog_header(file));
    let files = Files::of(&workspace, project);
    Ok(files.with_included(sources.cloned().collect(), project))
}

fn text_of(value: Option<&String>) -> Option<&str> {
    value
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
}

/// The one of the foundry. Tools for circuits use it also if the project names a platform of ORFS, which it
/// does as soon as its backend is another one.
fn pdk(project: &ProjectManifest) -> &str {
    foundry_name(&project.pdk).unwrap_or(project.pdk.trim())
}

fn top_cell(project: &ProjectManifest) -> Option<&str> {
    text_of(project.analog_setup.as_ref()?.top_cell.as_ref())
}

fn circuits(project: &ProjectManifest) -> Vec<String> {
    let files = project.source_files.iter();
    files.filter(|file| is_circuit(file)).cloned().collect()
}

/// The netlist with parasitics, if it is simulated instead of the schematic.
fn extracted(project: &ProjectManifest) -> Option<(&AnalogSetupConfig, &str)> {
    let setup = project.analog_setup.as_ref()?;
    let is_simulated = setup.sim_view == AnalogSimView::PostLayoutPex;
    let netlist = text_of(setup.pex_netlist_path.as_ref())?;
    is_simulated.then_some((setup, netlist))
}

/// Other layouts of Magic next to one, which may be parts of it.
fn parts_of_layout(workspace: &Workspace, layout: &str) -> Vec<String> {
    const MAX_FILES: usize = 10_000;
    if !has_extension(layout, &["mag"]) {
        return vec![];
    }
    let dir = layout.rsplit_once('/').map_or("", |(dir, _)| dir);
    let entries = match dir {
        "" => workspace.dir.entries(),
        dir => workspace.dir.read_dir(dir),
    };
    let names = entries.into_iter().flatten().take(MAX_FILES).flatten();
    let names = names.filter_map(|entry| entry.file_name().into_string().ok());
    let mut parts: Vec<String> = names
        .filter(|name| name.ends_with(".mag"))
        .map(|name| match dir {
            "" => name,
            dir => format!("{dir}/{name}"),
        })
        .filter(|path| path != layout)
        .collect();
    parts.sort();
    parts
}

/// A setup with the values that a co-simulation has if they are left out, so that the setup of a project
/// is the same as that of the request which is made from it.
fn complete(setup: &MixedSignalCosimSetup, project: &ProjectManifest) -> MixedSignalCosimSetup {
    let mut setup = setup.clone();
    for text in [
        &mut setup.digital_top,
        &mut setup.analog_netlist,
        &mut setup.corner,
    ] {
        *text = text_of(text.as_ref()).map(String::from);
    }
    let top = || project.top_module.trim().to_string();
    setup.digital_top.get_or_insert_with(top);
    if setup.digital_sources.is_empty() {
        let sources = project.source_files.iter();
        setup.digital_sources = sources.filter(|file| is_verilog(file)).cloned().collect();
    }
    for bridge in &mut setup.bridges {
        for name in [&mut bridge.name, &mut bridge.analog_node] {
            *name = name.trim().into();
        }
    }
    let supply = analog_setting(project, "vdd_v").and_then(Value::as_f64);
    setup
        .vdd_v
        .get_or_insert(supply.unwrap_or(DEFAULT_SUPPLY_V));
    let analyses = project.analog_setup.iter().flat_map(|s| &s.analyses);
    let mut times = analyses.filter_map(|analysis| match analysis {
        AnalogAnalysisSpec::Tran {
            step_ns, stop_ns, ..
        } => Some((*step_ns, *stop_ns)),
        _ => None,
    });
    if let Some((step, stop)) = times.next() {
        setup.tran_step_ns.get_or_insert(step);
        setup.tran_stop_ns.get_or_insert(stop);
    }
    setup
}

/// A setting of the analog backend, whichever backend is active: some checks of circuits do not depend on
/// it. A digital backend may still have settings of circuits from before each backend had its own.
pub fn analog_setting<'a>(project: &'a ProjectManifest, key: &str) -> Option<&'a Value> {
    let own = project.backend_configs.get(ANALOG_BACKEND);
    let own = own.filter(|_| project.backend_id != ANALOG_BACKEND);
    own.and_then(|settings| settings.get(key))
        .or_else(|| project.config.get(key))
}

/// Those of the settings that a backend knows.
fn config(project: &ProjectManifest, is_known: impl Fn(&str) -> bool) -> Value {
    let settings = project.config.iter().filter(|(key, _)| is_known(key));
    settings.map(|(key, value)| (key, plain(value))).collect()
}

/// The texts among the settings that a backend knows, which may be paths of files in the workspace.
fn files_of_settings(
    project: &ProjectManifest,
    is_known: impl Fn(&str) -> bool,
) -> impl Iterator<Item = &str> {
    let settings = project.config.iter().filter(move |(key, _)| is_known(key));
    settings.flat_map(|(_, value)| texts_of(value))
}

/// The UI writes `10` for the `10.0` of a project file.
fn plain(value: &Value) -> Value {
    match value.as_f64() {
        // Larger ones are not exact.
        Some(number) if number.fract() == 0.0 && number.abs() < 1e15 => json!(number as i64),
        _ => value.clone(),
    }
}

/// With its length, so that no two lists of parts look the same.
fn add(hasher: &mut Sha256, part: &[u8]) {
    hasher.update((part.len() as u64).to_le_bytes());
    hasher.update(part);
}

/// Every setting that may be the path of a file in the workspace.
fn texts_of(value: &Value) -> impl Iterator<Item = &str> {
    let values = match value {
        Value::Array(items) => items.as_slice(),
        value => std::slice::from_ref(value),
    };
    values.iter().filter_map(Value::as_str)
}

struct Files<'a> {
    workspace: &'a Workspace,
    /// Whether tools may read files outside of the workspace, which projects refer to unless their sources
    /// are copied.
    is_local: bool,
}

impl<'a> Files<'a> {
    fn of(workspace: &'a Workspace, project: &ProjectManifest) -> Self {
        Self {
            workspace,
            // Paths of other targets are not on this computer.
            is_local: matches!(project.target, ExecutionTargetConfig::Local { .. }),
        }
    }

    /// The inputs of a digital flow. Circuits are for other tools.
    fn digital(&self, project: &ProjectManifest) -> String {
        let sources = project.source_files.iter().filter(|file| !is_circuit(file));
        let sources: Vec<String> = sources.cloned().collect();
        let is_known = |key: &str| !ANALOG_SETTINGS.contains(&key);
        let macros = project.macros.iter().flat_map(|reference| {
            let files = [&reference.lef_path, &reference.gds_path];
            files.into_iter().chain(&reference.lib_path)
        });
        let macros = macros.filter(|file| !file.is_empty()).cloned();
        let mut inputs = sources.clone();
        inputs.extend(macros);
        inputs.extend(self.included(&sources, project));
        // Without circuits, it is the same as before there was more than one kind of fingerprint.
        let settings = json!({
            "backend_id": project.backend_id,
            "pdk": project.pdk,
            "top_module": project.top_module,
            "source_files": sources,
            "config": config(project, is_known),
            "macros": project.macros,
            "floorplan": project.floorplan,
            "analog_setup": null,
        });
        let paths: Vec<&str> = files_of_settings(project, is_known).collect();
        self.fingerprint(VERSION, settings, &inputs, &paths)
    }

    /// The inputs of a simulation of a circuit. The RTL and its floorplan are for other tools.
    fn circuit(&self, project: &ProjectManifest) -> String {
        let circuits = circuits(project);
        let is_known = |key: &str| {
            let mut keys = ANALOG_SETTINGS.iter().chain(&SHARED_SETTINGS);
            keys.any(|known| *known == key)
        };
        let extracted = extracted(project).map(|(_, netlist)| netlist);
        // These have no part in it: they are for the checks of the layout and for Monte Carlo analyses.
        let setup = project.analog_setup.clone().map(|setup| AnalogSetupConfig {
            layout_path: None,
            pex_mode: None,
            monte_carlo: None,
            pex_netlist_path: extracted.map(String::from),
            ..setup
        });
        let settings = json!({
            "backend_id": project.backend_id,
            "pdk": project.pdk,
            "top_module": top_cell(project).unwrap_or(&project.top_module),
            "source_files": circuits,
            "config": config(project, is_known),
            "macros": [],
            "floorplan": null,
            "analog_setup": setup,
        });
        let mut inputs = self.with_included(circuits, project);
        inputs.extend(extracted.map(String::from));
        let paths: Vec<&str> = files_of_settings(project, is_known).collect();
        self.fingerprint(VERSION, settings, &inputs, &paths)
    }

    /// Of some settings, and of the content of files. Some of the `settings_paths` may not be paths at all.
    fn fingerprint(
        &self,
        version: &str,
        mut settings: Value,
        inputs: &[String],
        settings_paths: &[&str],
    ) -> String {
        // Whether they are sorted anyway depends on a feature of `serde_json` that the desktop app enables.
        settings.sort_all_objects();
        let mut hasher = Sha256::new();
        add(&mut hasher, version.as_bytes());
        add(&mut hasher, settings.to_string().as_bytes());
        let inputs = inputs.iter().filter(|path| !path.is_empty());
        let inputs = inputs.map(|path| (path.as_str(), self.open(path)));
        let settings = settings_paths.iter();
        let settings = settings.map(|path| (*path, self.workspace.open_file(path).ok()));
        for (path, file) in inputs.chain(settings) {
            // Other settings are not files, so there is no need to tell them from missing ones.
            if let Some(digest) = file.and_then(digest) {
                add(&mut hasher, path.as_bytes());
                add(&mut hasher, &digest);
            }
        }
        format!("{:x}", hasher.finalize())
    }

    /// Sources of a project, and what they include.
    fn with_included(&self, mut sources: Vec<String>, project: &ProjectManifest) -> Vec<String> {
        sources.extend(self.included(&sources, project));
        sources
    }

    /// A netlist or a schematic, the circuits of the project that it uses, and what these include.
    fn circuits_of(&self, netlist: String, project: &ProjectManifest) -> Vec<String> {
        let mut others = circuits(project);
        others.retain(|file| *file != netlist);
        let mut others: Vec<(String, HashSet<String>)> = others
            .into_iter()
            .map(|file| {
                let defined = self.defined_circuits(&file);
                (file, defined)
            })
            .collect();
        let mut used = self.with_included(vec![netlist], project);
        let mut read = 0;
        while read < used.len() {
            let text = self.text(&used[read]).unwrap_or_default();
            read += 1;
            let words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            let words: HashSet<String> = words.map(str::to_ascii_lowercase).collect();
            let (found, rest) = others
                .into_iter()
                .partition(|(_, defined)| !defined.is_disjoint(&words));
            others = rest;
            for (file, _) in found {
                if used.contains(&file) {
                    continue;
                }
                let more = self.with_included(vec![file], project).into_iter();
                let more: Vec<String> = more.filter(|file| !used.contains(file)).collect();
                used.extend(more);
            }
        }
        used
    }

    /// Names of the circuits in a file, in lower case. A schematic is named like its file.
    fn defined_circuits(&self, file: &str) -> HashSet<String> {
        if has_extension(file, &["sch", "sym"]) {
            let name = file.rsplit('/').next().unwrap_or(file);
            let name = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            return HashSet::from([name.to_ascii_lowercase()]);
        }
        let text = self.text(file).unwrap_or_default();
        let names = text.lines().filter_map(|line| {
            let mut words = line.split_whitespace();
            let is_header = words.next()?.eq_ignore_ascii_case(".subckt");
            words.next().filter(|_| is_header)
        });
        names.map(str::to_ascii_lowercase).collect()
    }

    fn open(&self, path: &str) -> Option<File> {
        if let Ok(file) = self.workspace.open_file(path) {
            return Some(file);
        }
        // Opening a pipe could block forever.
        let is_file = || std::fs::metadata(path).is_ok_and(|m| m.is_file());
        let is_outside = self.is_local && Path::new(path).is_absolute() && is_file();
        is_outside.then(|| File::open(path).ok()).flatten()
    }

    fn text(&self, path: &str) -> Option<String> {
        let mut bytes = Vec::new();
        let file = self.open(path)?;
        file.take(MAX_TEXT_BYTES).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Files that the sources read, although the project does not list them. The tools find headers next to
    /// a source as well.
    fn included(&self, sources: &[String], project: &ProjectManifest) -> Vec<String> {
        let mut dirs = include_dirs(&project.source_files);
        // Tools start there, so that names may be relative to it.
        dirs.push(".".into());
        let mut found: Vec<String> = Vec::new();
        let mut known: HashSet<String> = sources.iter().cloned().collect();
        let mut pending: VecDeque<String> = sources.iter().cloned().collect();
        while let Some(file) = pending.pop_front() {
            if !(is_verilog(&file) || is_verilog_header(&file) || is_circuit(&file)) {
                continue;
            }
            let text = self.text(&file).unwrap_or_default();
            let own = file.rsplit_once('/').map_or(".", |(dir, _)| dir);
            for name in included_names(&text) {
                let candidates = std::iter::once(own).chain(dirs.iter().map(String::as_str));
                let mut paths = candidates.filter_map(|dir| resolve(dir, name));
                if let Some(path) = paths.find(|path| self.open(path).is_some())
                    && known.insert(path.clone())
                {
                    found.push(path.clone());
                    pending.push_back(path);
                }
            }
        }
        found
    }
}

/// The path of a file named in a directory. None if `..` leads out of the workspace.
fn resolve(dir: &str, name: &str) -> Option<String> {
    if name.starts_with('/') {
        return Some(name.into());
    }
    let root = if dir.starts_with('/') { "/" } else { "" };
    let mut parts: Vec<&str> = Vec::new();
    for part in dir.split('/').chain(name.split('/')) {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            part => parts.push(part),
        }
    }
    Some(format!("{root}{}", parts.join("/")))
}

/// The names of files in `` `include "defs.vh" ``, `$readmemh("rom.hex", rom)` and `.include "device.spice"`.
fn included_names(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for line in text.lines() {
        for word in ["`include", "$readmemh", "$readmemb"] {
            let calls = line.split(word).skip(1);
            names.extend(calls.filter_map(|rest| rest.split('"').nth(1)));
        }
        if let Some((card, rest)) = line.trim_start().split_once(char::is_whitespace)
            && [".include", ".inc", ".lib"].contains(&card.to_ascii_lowercase().as_str())
        {
            let rest = rest.trim_start();
            names.extend(match rest.chars().next() {
                Some(quote @ ('"' | '\'')) => rest.split(quote).nth(1),
                _ => rest.split_whitespace().next(),
            });
        }
    }
    names.retain(|name| !name.is_empty());
    names
}

fn digest(mut file: File) -> Option<Vec<u8>> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    Some(hasher.finalize().to_vec())
}
