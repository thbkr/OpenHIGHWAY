//! Recognizes whether the inputs of a run have changed since.
//!
//! Each kind of result has a fingerprint of its own, so that a change of the analog circuit says nothing
//! about the layout of the digital design, and the other way round.
//!
//! Of the settings, only those of the active backend count (`config`). What the others had when they were
//! active (`backend_configs`) is no input of its results, so choosing another backend and coming back does
//! not make them outdated.
//!
//! What a project says explicitly counts like what it leaves out if a flow does the same: the default of a
//! setting, a blank field, and a floorplan with nothing in it.

use openhighway_core::{
    AnalogAnalysisSpec, AnalogSetupConfig, AnalogSimView, DesignDomain, ExecutionTargetConfig,
    LecTargetStage, MacroReference, MixedSignalCosimSetup, ProjectManifest, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use crate::activity_date::date_in;
use crate::area::chip_wrapper;
use crate::defaults::{effective_settings, is_blank};
use crate::files::Workspace;
use crate::foundry_name;
use crate::history::load_runs;
use crate::latest::dynamic_power_activity;
use crate::maps::map_setting;
use crate::paths::{
    has_extension, include_dirs, included_path, is_circuit, is_filelist, is_verilog,
    is_verilog_header,
};
use crate::pdk::usual_supply_v;
use crate::results::{power_inputs, stage_netlist};

/// Another one would make the results of all earlier runs look outdated.
const VERSION: &str = "openhighway-inputs-1";
/// The same for the checks of analog layouts, and for co-simulations.
const ANALOG_VERIFY_VERSION: &str = "openhighway-analog-verify-1";
const COSIM_VERSION: &str = "openhighway-cosim-1";
const LEC_VERSION: &str = "openhighway-lec-1";
const POWER_VERSION: &str = "openhighway-dynamic-power-1";
const CDC_VERSION: &str = "openhighway-cdc-1";
const SDC_VERSION: &str = "openhighway-sdc-1";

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

/// Settings of ORFS and LibreLane that change how the RTL is read, whether they are fields of their own or
/// among the extra variables.
const RTL_SETTINGS: [&str; 15] = [
    "hdl_frontend",
    "verilog_defines",
    "verilog_top_params",
    "STD_CELL_LIBRARY",
    "SYNTH_HDL_FRONTEND",
    "SYNTH_HIERARCHY_MODE",
    "SYNTH_NO_FLAT",
    "SYNTH_PARAMETERS",
    "SYNTH_SLANG_ARGS",
    "SLANG_ARGUMENTS",
    "USE_SLANG",
    "VERILOG_DEFINES",
    "VERILOG_FILES",
    "VERILOG_INCLUDE_DIRS",
    "VERILOG_TOP_PARAMS",
];
const EXTRA_SETTINGS: [&str; 2] = ["extra_mk_vars", "extra_json"];
/// Settings of both that say how fast a design has to be, by a file or for one clock.
const TIMING_SETTINGS: [&str; 8] = [
    "clock_period_ns",
    "clock_port",
    "custom_sdc_file",
    "CLOCK_PERIOD",
    "CLOCK_PORT",
    "PNR_SDC_FILE",
    "SDC_FILE",
    "SIGNOFF_SDC_FILE",
];

/// Only the names of included files are looked for in there.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Digests of files from this size on are kept: a layout or a waveform may have hundreds of MB, and the UI asks
/// for the fingerprints after every edit.
const LARGE_FILE_BYTES: u64 = 1024 * 1024;
/// The time of a file says little if it was written just now, because another change may get the same one.
const SETTLED: Duration = Duration::from_secs(2);

/// How much of an activity file is searched for its date, which simulators write before anything else.
const MAX_HEADER_BYTES: u64 = 1024 * 1024;

/// Size, time and digest of a file.
type Known = (u64, SystemTime, Vec<u8>);
/// By the path, and by whether the file was read as an activity file.
type KnownFiles = HashMap<(PathBuf, bool), Known>;
static LARGE_FILES: LazyLock<Mutex<KnownFiles>> = LazyLock::new(Mutex::default);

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
    /// Post-synthesis LEC fingerprint (RTL + post-synth netlist + macro stubs, `#148`, v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lec_post_synth_fingerprint: Option<String>,
    /// Post-PnR LEC fingerprint (RTL + post-PnR netlist + macro stubs, `#148`, v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lec_post_pnr_fingerprint: Option<String>,
    /// Dynamic Power fingerprint (digital inputs + active netlist/ODB/SPEF checkpoint, `#154`, v0.9.3, + the
    /// activity file of the last analysis, `#159`, v0.9.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_power_fingerprint: Option<String>,
}

/// Answers a [`FingerprintRequest`].
pub fn fingerprint_now(
    workspace_root: &Path,
    request: &FingerprintRequest,
) -> Result<FingerprintResponse> {
    let project = &request.project;
    let lec = |stage| lec_fingerprint(workspace_root, project, stage);
    Ok(FingerprintResponse {
        sources_fingerprint: sources_fingerprint(workspace_root, project)?,
        analog_verify_fingerprint: analog_verify_fingerprint(workspace_root, project)?,
        cosim_fingerprint: cosim_fingerprint(workspace_root, project)?,
        lec_post_synth_fingerprint: lec(LecTargetStage::PostSynth)?,
        lec_post_pnr_fingerprint: lec(LecTargetStage::PostPnr)?,
        dynamic_power_fingerprint: dynamic_power_fingerprint(workspace_root, project)?,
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
/// Settings that are kept for the other backends make no difference, and neither does whether a default is
/// written down or left out.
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

/// SHA-256 of everything that decides whether the netlist of a stage does the same as the RTL: the RTL and the
/// way to read it, the macros, which are black boxes, and the netlist that the latest run left. None if the
/// project only has circuits. A result of LEC is outdated if it was about another one, wherever it is shown.
pub fn lec_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
    stage: LecTargetStage,
) -> Result<Option<String>> {
    let netlist = stage_netlist(workspace_root, project, stage);
    proof_fingerprint(workspace_root, project, stage, netlist.as_deref())
}

/// Like [`lec_fingerprint`], for a netlist that may also be another one. It counts as missing if it is None.
/// Those of a server are not on this computer, so any run of the flow may have changed them.
pub fn proof_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
    stage: LecTargetStage,
    netlist: Option<&str>,
) -> Result<Option<String>> {
    let is_rtl = |file: &&String| is_verilog(file) || is_verilog_header(file);
    let mut sources: Vec<String> = project
        .source_files
        .iter()
        .filter(is_rtl)
        .cloned()
        .collect();
    if project.domain == DesignDomain::Analog && sources.is_empty() {
        return Ok(None);
    }
    let netlist = netlist.filter(|_| !is_remote(project));
    let wrapper = chip_wrapper(project);
    let settings = json!({
        "backend_id": project.backend_id,
        "pdk": project.pdk.trim(),
        "top_module": project.top_module.trim(),
        "source_files": sources,
        "config": rtl_settings(project),
        "macros": project.macros.iter().map(black_box).collect::<Vec<_>>(),
        // The chip is the RTL with pads around it. The pads of the plan are only in it after the next run, and
        // a plan that the flow does not use changes nothing.
        "padring": wrapper,
        "stage": stage,
        "netlist": netlist,
        "latest_run": latest_remote_run(workspace_root, project),
    });
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    sources.extend(wrapper);
    sources.extend(extra_sources(project));
    let mut inputs = files.with_included(sources, project);
    inputs.extend(project.macros.iter().filter_map(|reference| {
        let views = [stub_of(reference), reference.lib_path.clone()];
        let mut views = views.into_iter().flatten().filter(|path| !path.is_empty());
        let view = views.find(|path| files.open(path).is_some());
        // LEC makes an empty module of it.
        view.or_else(|| Some(reference.lef_path.clone()))
    }));
    inputs.extend(netlist.map(String::from));
    Ok(Some(files.fingerprint(LEC_VERSION, settings, &inputs, &[])))
}

/// SHA-256 of what the audit of clock domains is about: the RTL, the settings that change how it is read, and the names
/// of the macros, which are not missing in the RTL. A filelist among the sources counts as well, because the audit fails
/// with it. The floorplan, the views of the macros and the constraints make no difference, and neither does the backend
/// itself. None if the project has no RTL.
pub fn cdc_fingerprint(workspace_root: &Path, project: &ProjectManifest) -> Result<Option<String>> {
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    Ok(files
        .rtl(project)
        .map(|(settings, inputs)| files.fingerprint(CDC_VERSION, settings, &inputs, &[])))
}

/// SHA-256 of what the audit of the timing constraints is about: the RTL as in [`cdc_fingerprint`], and the
/// constraints with what they include, the settings for them, and the signals of the pads. Where the pads and the
/// macros are makes no difference, and neither does the size of the chip. None if the project has no RTL.
pub fn sdc_fingerprint(workspace_root: &Path, project: &ProjectManifest) -> Result<Option<String>> {
    let workspace = Workspace::open(workspace_root)?;
    let files = Files::of(&workspace, project);
    let Some((rtl, mut inputs)) = files.rtl(project) else {
        return Ok(None);
    };
    let timing = settings_among(project, |key| TIMING_SETTINGS.contains(&key));
    let constraints = files.constraints(timing.values().flat_map(texts_of));
    let texts: Vec<String> = constraints.iter().filter_map(|f| files.text(f)).collect();
    // The flows pass their settings on to the constraints as variables.
    let is_used = |key: &str| {
        let is_variable = !key.is_empty() && !key.chars().any(char::is_lowercase);
        is_variable && texts.iter().any(|text| text.contains(key))
    };
    let settings = json!({
        "rtl": rtl,
        "backend_id": project.backend_id,
        "pdk": project.pdk.trim(),
        "timing": timing,
        "variables": settings_among(project, is_used),
        "pads": pads(project),
    });
    inputs.extend(constraints);
    Ok(Some(files.fingerprint(SDC_VERSION, settings, &inputs, &[])))
}

/// SHA-256 of everything that decides the power of a digital design, as it is now: that of
/// [`dynamic_power_fingerprint_for`] with the activity file of the last analysis, if there was one.
pub fn dynamic_power_fingerprint(
    workspace_root: &Path,
    project: &ProjectManifest,
) -> Result<Option<String>> {
    let activity = dynamic_power_activity(workspace_root, &project.id);
    dynamic_power_fingerprint_for(workspace_root, project, activity.as_deref())
}

/// SHA-256 of everything that decides the power of a digital design: the inputs of the flow, the results that
/// the analysis chooses from, and the activity file. An ECO changes only the results, and another simulation
/// may only change the content of the activity file. The date in there does not count, because simulators write
/// another one each time (`#162`). None if the project only has circuits.
pub fn dynamic_power_fingerprint_for(
    workspace_root: &Path,
    project: &ProjectManifest,
    activity_path: Option<&str>,
) -> Result<Option<String>> {
    let is_rtl = |file: &String| is_verilog(file) || is_verilog_header(file);
    if project.domain == DesignDomain::Analog && !project.source_files.iter().any(is_rtl) {
        return Ok(None);
    }
    let workspace = Workspace::open(workspace_root)?;
    let mut files = Files::of(&workspace, project);
    let mut inputs = match is_remote(project) {
        true => vec![],
        false => power_inputs(workspace_root, project),
    };
    let mut settings = json!({
        "sources": files.digital(project),
        "latest_run": latest_remote_run(workspace_root, project),
    });
    if let Some(path) = activity_path.map(str::trim) {
        // As it is in the result, whichever way it was given.
        let path = workspace.relative_path(path).unwrap_or(path.into());
        // It is always on this computer. A deleted one is not the same as an empty one.
        let is_missing = files.open(&path).is_none();
        settings["activity"] = json!({ "path": path, "is_missing": is_missing });
        files.activity = Some(path.clone());
        inputs.push(path);
    }
    Ok(Some(files.fingerprint(
        POWER_VERSION,
        settings,
        &inputs,
        &[],
    )))
}

fn is_remote(project: &ProjectManifest) -> bool {
    matches!(project.target, ExecutionTargetConfig::SshRemote { .. })
}

/// Stands for the results on a server, which any run may have changed. None for other targets.
fn latest_remote_run(workspace_root: &Path, project: &ProjectManifest) -> Option<String> {
    // Runs that cannot be read say nothing about the results.
    let runs = is_remote(project).then(|| load_runs(workspace_root, &project.id));
    Some(runs?.unwrap_or_default().pop()?.run_id)
}

/// The settings that change how the RTL is read.
fn rtl_settings(project: &ProjectManifest) -> Map<String, Value> {
    settings_among(project, |key| RTL_SETTINGS.contains(&key))
}

/// Files that are read in addition to the sources of a project, by its extra variables.
fn extra_sources(project: &ProjectManifest) -> Vec<String> {
    let files = rtl_settings(project).remove("VERILOG_FILES");
    let files = files.iter().flat_map(texts_of);
    let files = files.flat_map(str::split_whitespace);
    files.map(String::from).collect()
}

/// What the pads of a chip are for. The order in the plan says nothing. Empty without a padring.
fn pads(project: &ProjectManifest) -> Vec<Value> {
    let plan = chip_wrapper(project).and(project.floorplan.as_ref());
    let pads = plan.and_then(|plan| plan.padring.as_ref());
    let mut pads: Vec<_> = pads.iter().flat_map(|padring| &padring.pads).collect();
    pads.sort_by_key(|pad| &pad.instance_name);
    pads.into_iter()
        .map(|pad| {
            json!([
                pad.instance_name,
                pad.role,
                text_of(pad.signal_name.as_ref())
            ])
        })
        .collect()
}

/// Settings of a flow, whether they are fields of their own or among the extra variables. Those that are empty are
/// the same as missing ones, and so are fields with their default.
fn settings_among(
    project: &ProjectManifest,
    is_wanted: impl Fn(&str) -> bool,
) -> Map<String, Value> {
    let extra = EXTRA_SETTINGS.iter();
    let extra = extra.filter_map(|key| map_setting(project, key)).flatten();
    let own = effective_settings(project).map(|(k, v)| (k.clone(), v.clone()));
    // Extra variables come last in both flows.
    let all = own.chain(extra);
    all.filter(|(key, value)| is_wanted(key) && !is_blank(value))
        .map(|(key, value)| (key, plain(&value)))
        .collect()
}

/// The name and the views of a macro that tell its ports.
fn black_box(reference: &MacroReference) -> Value {
    json!([reference.name, reference.lef_path, reference.lib_path])
}

/// The empty module that the packager writes next to the LEF file of a macro.
fn stub_of(reference: &MacroReference) -> Option<String> {
    let lef = reference.lef_path.trim();
    Some(format!("{}.bb.v", lef.strip_suffix(".lef")?))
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
    setup.vdd_v.get_or_insert_with(|| analog_supply_v(project));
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
fn analog_setting<'a>(project: &'a ProjectManifest, key: &str) -> Option<&'a Value> {
    let own = project.backend_configs.get(ANALOG_BACKEND);
    let own = own.filter(|_| project.backend_id != ANALOG_BACKEND);
    own.and_then(|settings| settings.get(key))
        .or_else(|| project.config.get(key))
}

/// The nominal supply in V of the circuits of a project: what its analog backend is set to, or else the usual
/// one of the PDK.
pub fn analog_supply_v(project: &ProjectManifest) -> f64 {
    let configured = analog_setting(project, "vdd_v").and_then(|value| match value {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    });
    configured
        .filter(|volts| (0.1..=100.0).contains(volts))
        .unwrap_or_else(|| usual_supply_v(&project.pdk))
}

/// Those of the settings that a backend knows and that change something.
fn config(project: &ProjectManifest, is_known: impl Fn(&str) -> bool) -> Value {
    let settings = effective_settings(project).filter(|(key, _)| is_known(key));
    settings.map(|(key, value)| (key, plain(value))).collect()
}

/// The texts among the settings that a backend knows, which may be paths of files in the workspace.
fn files_of_settings(
    project: &ProjectManifest,
    is_known: impl Fn(&str) -> bool,
) -> impl Iterator<Item = &str> {
    let settings = effective_settings(project).filter(move |(key, _)| is_known(key));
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
    /// The file with the switching activity, in which the date does not count.
    activity: Option<String>,
}

impl<'a> Files<'a> {
    fn of(workspace: &'a Workspace, project: &ProjectManifest) -> Self {
        Self {
            workspace,
            // Paths of other targets are not on this computer.
            is_local: matches!(project.target, ExecutionTargetConfig::Local { .. }),
            activity: None,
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
            "floorplan": project.floorplan.as_ref().filter(|plan| !plan.is_empty()),
            "analog_setup": null,
        });
        let paths: Vec<&str> = files_of_settings(project, is_known).collect();
        self.fingerprint(VERSION, settings, &inputs, &paths)
    }

    /// The settings and the files that say what the RTL of a project is. None if it has no RTL.
    fn rtl(&self, project: &ProjectManifest) -> Option<(Value, Vec<String>)> {
        let sources = project.source_files.iter();
        let sources = sources.filter(|file| is_verilog(file) || is_verilog_header(file));
        let mut sources: Vec<String> = sources.cloned().collect();
        if sources.is_empty() {
            return None;
        }
        let mut settings = json!({
            "top_module": project.top_module.trim(),
            "source_files": sources,
            "config": rtl_settings(project),
        });
        // Modules that are hard macros need no source. All others that have none are missing.
        let macros: BTreeSet<&str> = project.macros.iter().map(|m| m.name.as_str()).collect();
        if !macros.is_empty() {
            settings["macros"] = json!(macros);
        }
        // No audit is possible with them, so that one from before does not hold any more.
        let lists = project.source_files.iter().filter(|file| is_filelist(file));
        let lists: Vec<&String> = lists.collect();
        if !lists.is_empty() {
            settings["filelists"] = json!(lists);
        }
        sources.extend(extra_sources(project));
        Some((settings, self.with_included(sources, project)))
    }

    /// Those of some paths that are files, and what they read with `source`.
    fn constraints<'s>(&self, paths: impl Iterator<Item = &'s str>) -> Vec<String> {
        // LibreLane marks paths from the directory of the design.
        let paths = paths.map(|path| path.trim().trim_start_matches("dir::").to_string());
        let mut found: Vec<String> = paths.filter(|path| self.open(path).is_some()).collect();
        let mut read = 0;
        while read < found.len() {
            let text = self.text(&found[read]).unwrap_or_default();
            let own = found[read].rsplit_once('/').map_or(".", |(dir, _)| dir);
            let names = text.lines().filter_map(sourced_name);
            let more = names.filter_map(|name| {
                let mut paths = [".", own]
                    .into_iter()
                    .filter_map(|dir| included_path(dir, name));
                paths.find(|path| self.open(path).is_some())
            });
            let more: Vec<String> = more.filter(|path| !found.contains(path)).collect();
            for path in more {
                if !found.contains(&path) {
                    found.push(path);
                }
            }
            read += 1;
        }
        found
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
            if let Some(digest) = file.and_then(|file| self.digest(path, file)) {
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

    /// Of the content of a file that is open.
    fn digest(&self, path: &str, file: File) -> Option<Vec<u8>> {
        let metadata = file.metadata().ok()?;
        let (size, modified) = (metadata.len(), metadata.modified().ok());
        let is_activity = self.activity.as_deref() == Some(path);
        let is_settled = |time: &SystemTime| time.elapsed().is_ok_and(|age| age > SETTLED);
        let modified = modified.filter(|time| size >= LARGE_FILE_BYTES && is_settled(time));
        let Some(modified) = modified else {
            return digest(file, is_activity);
        };
        let known = || LARGE_FILES.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (self.workspace.real_root.join(path), is_activity);
        if let Some((known_size, time, digest)) = known().get(&key)
            && (*known_size, *time) == (size, modified)
        {
            return Some(digest.clone());
        }
        let digest = digest(file, is_activity)?;
        known().insert(key, (size, modified, digest.clone()));
        Some(digest)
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
                let mut paths = candidates.filter_map(|dir| included_path(dir, name));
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

/// The name of the file in `source -echo "io.sdc"`.
fn sourced_name(line: &str) -> Option<&str> {
    let mut words = line.split(';').next()?.split_whitespace();
    words.next().filter(|word| *word == "source")?;
    let name = words.find(|word| !word.starts_with('-'))?;
    Some(name.trim_matches(['"', '{', '}'])).filter(|name| !name.is_empty())
}

/// Of all bytes of a file, except for the date in the header of an activity file.
fn digest(mut file: File, is_activity: bool) -> Option<Vec<u8>> {
    let mut hasher = Sha256::new();
    if is_activity {
        let mut head = Vec::new();
        let mut start = (&mut file).take(MAX_HEADER_BYTES);
        start.read_to_end(&mut head).ok()?;
        let date = date_in(&head).unwrap_or(0..0);
        hasher.update(&head[..date.start]);
        hasher.update(&head[date.end..]);
    }
    std::io::copy(&mut file, &mut hasher).ok()?;
    Some(hasher.finalize().to_vec())
}
