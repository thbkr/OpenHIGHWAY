//! Mixed-signal co-simulation: compiles RTL with Verilator into a library that ngspice loads, and
//! simulates it together with a circuit. Both are connected by bridges between voltages and logic
//! levels, and all waveforms are in the same file.

use openhighway_core::{
    BridgePinDirection, CoreError, ExecutionTargetConfig, LogSeverity, MixedSignalBridgePin,
    MixedSignalCosimRequest, MixedSignalCosimResult, MixedSignalCosimSetup, NetlistPortInfo,
    Result,
};
use openhighway_reports::ngspice::{failed_measurement, is_fatal, measurement, root_cause};
use openhighway_rtl::lexer::is_identifier;
use openhighway_rtl::{defines_module, module_ports, output_widths, refuse_filelists};
use openhighway_runtime::{ExecutionRuntime, build_runtime};
use openhighway_workspace::{
    Workspace, cosim_fingerprint, is_plain_path, is_verilog, is_verilog_header, work_dir,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use crate::live_log::LiveLog;
use crate::lvs::{MAGIC, WRITABLE_DIR};
use crate::pdk::{foundry_name, pdk_names};
use crate::post_layout::{self, extracted_netlist};
use crate::run::blocking;
use crate::schematic::{FIND_XSCHEMRC, drawings, missing_symbols};
use crate::script::{self, Finished, IMAGES, Progress, Script, TOOL_MISSING};
use crate::spice::{analog_top, subcircuits};
use crate::{DeviceModels, ExecutableBackend, RtlOptions};

mod bridge;
mod library;
mod netlist;
mod outputs;
#[cfg(test)]
mod tests;

use bridge::{Bridge, Levels, Pin};
use library::{Definition, Library, exported_cell, find_definition, without_cells};
use netlist::{Changes, Contents, check_node, path_from};
use outputs::{Outputs, lost_ports};

/// Name of the log.
pub(crate) const NODE: &str = "cosim";
const DIR: &str = "cosim";
const ENGINE: &str = "ngspice_d_cosim";
const DECK: &str = "cosim_wrapper.spice";
const RAW: &str = "cosim.raw";
const LOG: &str = "ngspice.log";
/// The circuit, if it is exported from a schematic or has to be changed.
const ANALOG: &str = "analog.spice";
/// The extracted netlist of a layout, in the form that the circuit needs.
const EXTRACTED: &str = "post_layout.spice";
/// Link to the PDK next to the netlist.
const PDK_LINK: &str = "pdk";

/// Transistors take long. Whoever started it can cancel it.
const TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const DEFAULT_CORNER: &str = "tt_25c";
const DEFAULT_EDGE_NS: f64 = 0.1;
/// More samples would not fit into memory.
const MAX_STEPS: f64 = 1e7;
const MAX_WIDTH: u32 = 1024;
/// Larger files are models or extracted netlists, of which the start is enough.
const MAX_CIRCUIT_BYTES: u64 = 64 << 20;
const MAX_VOLTS: f64 = 1e3;

const SIMULATE: &str = include_str!("cosim.sh");
const NO_PDK: i32 = 94;
const NOT_COMPILED: i32 = 95;
const NOT_SIMULATED: i32 = 96;

/// Exports a schematic. Arguments: the directory for the netlist, its name, the schematic, and those of
/// `find_xschemrc`.
const EXPORT: &str = r#"
has xschem || exit 93
XSCHEM_DIR=$(cd "$1" && pwd) || exit 1
netlist=$2; schematic=$3; shift 3
find_xschemrc "$@"
rm -f -- "${XSCHEM_DIR:?}/${netlist:?}"
# Symbols are searched in the current directory.
cd "$(dirname "$schematic")" || exit 1
set -- --no_x --netlist --spice --quit --no_readline --netlist_path "$XSCHEM_DIR" --netlist_filename "$netlist" "./$(basename "$schematic")"
if [ -n "$rcfile" ]; then set -- --rcfile "$rcfile" "$@"; fi
xschem "$@" 2>&1 </dev/null
[ -s "$XSCHEM_DIR/$netlist" ]
"#;

/// When the devices of the PDK are loaded.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Load {
    Always,
    /// Only if the circuit uses devices that it does not define, because loading them takes seconds.
    IfNeeded,
    Never,
}

/// A checked request.
pub(crate) struct Cosim {
    request: MixedSignalCosimRequest,
    workspace_root: PathBuf,
    /// Relative to the workspace, like the other paths.
    dir: String,
    /// The Verilog files that are compiled.
    sources: Vec<String>,
    /// Files that the simulation needs in addition to the circuit.
    inputs: Vec<String>,
    /// Arguments of Verilator besides the sources.
    options: Vec<String>,
    parameters: Vec<(String, String)>,
    /// Ports of the RTL. Empty if they cannot be told.
    ports: Vec<NetlistPortInfo>,
    /// Number of bits of its outputs, as far as they can be recorded.
    widths: BTreeMap<String, u32>,
    /// The netlist or schematic of the circuit.
    analog: String,
    /// The extracted netlist that takes the place of a schematic.
    extracted: Option<String>,
    load: Load,
    models: DeviceModels,
    /// The state of all inputs when it was started.
    fingerprint: Option<String>,
}

/// The fingerprint that a project has which is set up for a request.
fn fingerprint(workspace_root: &Path, request: &MixedSignalCosimRequest) -> Option<String> {
    let request = request.clone();
    let mut project = request.project;
    project.cosim_setup = Some(MixedSignalCosimSetup {
        digital_top: Some(request.digital_top),
        digital_sources: request.digital_sources,
        analog_netlist: Some(request.analog_netlist),
        bridges: request.bridges,
        vdd_v: Some(request.vdd_v),
        v_il_v: request.v_il_v,
        v_ih_v: request.v_ih_v,
        t_rise_ns: request.t_rise_ns,
        t_fall_ns: request.t_fall_ns,
        tran_step_ns: Some(request.tran_step_ns),
        tran_stop_ns: Some(request.tran_stop_ns),
        corner: request.corner,
    });
    cosim_fingerprint(workspace_root, &project).ok().flatten()
}

fn invalid(problem: impl Into<String>) -> CoreError {
    CoreError::Config(problem.into())
}

fn has_extension(path: &str, extensions: &[&str]) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|e| extensions.iter().any(|other| e.eq_ignore_ascii_case(other)))
}

/// Checks a path of the request, and that there is such a file.
fn file(workspace: &Workspace, path: &str) -> Result<String> {
    let path = workspace.relative_path(path.trim())?;
    if !is_plain_path(&path) {
        return Err(invalid(format!(
            "'{path}' cannot be used: the tools do not support spaces and special characters in paths"
        )));
    }
    workspace.read_start(&path, 1)?;
    Ok(path)
}

/// Fails unless a number is in a range.
fn check(value: f64, range: std::ops::RangeInclusive<f64>, what: &str, unit: &str) -> Result<f64> {
    if range.contains(&value) {
        return Ok(value);
    }
    let (min, max) = range.into_inner();
    Err(invalid(format!(
        "{what} must be between {min} and {max} {unit}, not {value}"
    )))
}

fn check_supply(volts: f64, what: &str) -> Result<f64> {
    if volts > 0.0 && volts <= MAX_VOLTS {
        return Ok(volts);
    }
    Err(invalid(format!(
        "{what} must be positive (> 0 V) and at most {MAX_VOLTS} V, not {volts} V"
    )))
}

impl Cosim {
    /// Looks into the workspace, so it blocks. `rtl` is how the backend of the project reads its
    /// sources, if it has any. `simulator` knows the devices of PDKs.
    pub(crate) fn new(
        request: MixedSignalCosimRequest,
        rtl: Option<RtlOptions>,
        simulator: Option<&dyn ExecutableBackend>,
        workspace_root: PathBuf,
    ) -> Result<Self> {
        let project = &request.project;
        let workspace = Workspace::open(&workspace_root)?;
        // Those of the project also if others were chosen: the desktop app fills in the Verilog files of the
        // project, so nothing would tell that its lists are left out.
        let mut rtl_files = project.source_files.clone();
        for path in &request.digital_sources {
            rtl_files.push(workspace.relative_path(path.trim())?);
        }
        refuse_filelists(&workspace, project, &rtl_files)?;
        let top = request.digital_top.trim().to_string();
        // Names with `$` are not possible in netlists.
        if !is_identifier(&top) || top.contains('$') {
            return Err(invalid(format!("invalid digital top module '{top}'")));
        }

        let given = request.digital_sources.iter();
        let mut files: Vec<String> = given
            .map(|path| file(&workspace, path))
            .collect::<Result<_>>()?;
        let own = project.source_files.iter();
        let own = own.filter(|path| is_verilog(path) || is_verilog_header(path));
        for path in own {
            // Headers of the project may be needed in any case.
            if !files.contains(path) && (request.digital_sources.is_empty() || !is_verilog(path)) {
                if !is_plain_path(path) {
                    return Err(invalid(format!("invalid path '{path}'")));
                }
                files.push(path.clone());
            }
        }
        let (sources, headers): (Vec<String>, Vec<String>) =
            files.iter().cloned().partition(|path| is_verilog(path));
        if sources.is_empty() {
            return Err(invalid(
                "there is no RTL to simulate: add Verilog files to the project, or choose them as digital sources",
            ));
        }
        let texts = sources.iter().map(|path| {
            let text = match path.starts_with('/') {
                true => String::from_utf8_lossy(&std::fs::read(path)?).into_owned(),
                false => workspace.read_lossy(path)?,
            };
            Ok((path.clone(), text))
        });
        let texts: Vec<(String, String)> = texts.collect::<Result<_>>()?;
        if !texts.iter().any(|(_, text)| defines_module(text, &top)) {
            return Err(invalid(format!(
                "there is no module '{top}' in {}",
                sources.join(", ")
            )));
        }

        // The project may synthesize another module than the one that is simulated.
        let rtl = rtl.unwrap_or_default();
        let is_top = top == project.top_module.trim();
        let parameters = match is_top {
            true => rtl.parameters.clone(),
            false => vec![],
        };
        // As if every file started with the defines of the project.
        let defines = rtl.defines.iter().map(|define| {
            let (name, value) = define.split_once('=').unwrap_or((define, "1"));
            format!("`define {name} {value}\n")
        });
        let defines: String = defines.collect();
        let mut texts = texts;
        texts
            .iter_mut()
            .for_each(|(_, text)| text.insert_str(0, &defines));
        let mut ports = module_ports(&texts, &top);
        // Constants of headers tell more sizes. Bridges are not checked with these, because several headers
        // may define the same name, and a mistake would be an error there.
        let included = rtl.headers(&workspace_root);
        let all = headers.iter().chain(&included);
        texts.extend(all.filter_map(|path| Some((path.clone(), workspace.read_lossy(path).ok()?))));
        let widths = output_widths(&texts, &top, &parameters);
        if !parameters.is_empty() {
            // The parameters may change them.
            ports.iter_mut().for_each(|port| port.width = 1);
        }

        let mut options = vec![format!("--top-module openhighway_cosim_{top}")];
        let parents = files.iter().map(|path| match path.rsplit_once('/') {
            Some((parent, _)) => parent,
            None => ".",
        });
        let mut dirs = BTreeSet::new();
        for dir in parents.chain(rtl.include_dirs.iter().map(String::as_str)) {
            if dirs.insert(dir.to_string()) {
                options.push(format!("-I{}", in_scratch(dir)));
            }
        }
        for define in &rtl.defines {
            if define
                .contains(|c: char| c.is_whitespace() || c.is_control() || "\"'$\\".contains(c))
            {
                return Err(invalid(format!(
                    "the define '{define}' cannot be passed to Verilator because of its characters"
                )));
            }
            options.push(format!("-D{define}"));
        }

        let mut inputs = files;
        inputs.extend(included);
        inputs.extend(headers);
        inputs.sort();
        inputs.dedup();

        let analog = file(&workspace, &request.analog_netlist)?;
        if !has_extension(&analog, &["spice", "sp", "cir", "ckt", "net", "sch"]) {
            return Err(invalid(format!(
                "'{analog}' is neither a SPICE netlist (.spice, .sp, .cir) nor a schematic of Xschem (.sch)"
            )));
        }
        let extracted = extracted_netlist(project)?;
        if let Some(path) = &extracted {
            post_layout::check_file(&workspace, path)?;
        }

        check_supply(request.vdd_v, "the supply (vdd_v)")?;
        for (value, what) in [
            (request.t_rise_ns, "the rise time (t_rise_ns)"),
            (request.t_fall_ns, "the fall time (t_fall_ns)"),
        ] {
            if let Some(value) = value {
                check(value, 1e-6..=1e9, what, "ns")?;
            }
        }
        let step = check(request.tran_step_ns, 1e-6..=1e12, "the time step", "ns")?;
        let stop = check(
            request.tran_stop_ns,
            1e-6..=1e12,
            "the end of the simulation",
            "ns",
        )?;
        if step > stop || stop / step > MAX_STEPS {
            return Err(invalid(format!(
                "the simulation cannot have steps of {step} ns until {stop} ns: there must be between 1 and {MAX_STEPS} of them"
            )));
        }

        let foundry = foundry_name(&project.pdk).unwrap_or(project.pdk.trim());
        let corner = request.corner.as_deref().map(str::trim);
        let corner = corner.filter(|c| !c.is_empty()).unwrap_or(DEFAULT_CORNER);
        let models = simulator.map(|s| s.device_models(foundry, corner, PDK_LINK));
        let models = models.transpose()?.flatten().unwrap_or(DeviceModels {
            temperature_c: 25.0,
            ..DeviceModels::default()
        });
        let load = match project
            .config
            .get("load_pdk_models")
            .and_then(|v| v.as_bool())
        {
            Some(false) => Load::Never,
            Some(true) if models.cards.is_empty() => {
                return Err(invalid(format!(
                    "no ngspice models are known for PDK '{}'; turn off 'Load PDK Models' if the netlist includes its own",
                    project.pdk
                )));
            }
            Some(true) => Load::Always,
            None => Load::IfNeeded,
        };
        let cosim = Self {
            fingerprint: fingerprint(&workspace_root, &request),
            dir: format!("{}/{DIR}", work_dir(&project.id)),
            request: MixedSignalCosimRequest {
                digital_top: top,
                ..request
            },
            workspace_root,
            sources,
            inputs,
            options,
            parameters,
            ports,
            widths,
            analog,
            extracted,
            load,
            models,
        };
        cosim.check_bridges()?;
        Ok(cosim)
    }

    /// In V. The corner may have one of its own.
    fn supply(&self) -> f64 {
        self.models.supply_v.unwrap_or(self.request.vdd_v)
    }

    fn levels(&self, pin: &MixedSignalBridgePin) -> Result<Levels> {
        let supply = match pin.vdd_v {
            Some(volts) => {
                let what = format!("the supply of '{}'", pin.name);
                check_supply(volts, &what)?
            }
            None => self.supply(),
        };
        // Given thresholds are those of the nominal supply.
        let scale = supply / self.request.vdd_v;
        let low = self.request.v_il_v.map_or(0.3 * supply, |v| v * scale);
        let high = self.request.v_ih_v.map_or(0.7 * supply, |v| v * scale);
        if !low.is_finite() || !high.is_finite() || low >= high {
            return Err(invalid(format!(
                "the threshold for 0 (v_il_v, {low} V) must be below the one for 1 (v_ih_v, {high} V)"
            )));
        }
        // Without the noise of the calculation.
        let round = |volts: f64| (volts * 1e9).round() / 1e9;
        Ok(Levels {
            low: round(low),
            high: round(high),
            supply,
        })
    }

    /// Everything that can be told without the circuit.
    fn check_bridges(&self) -> Result<()> {
        let bridges = &self.request.bridges;
        if bridges.is_empty() {
            return Err(invalid(
                "at least one bridge is needed between the ports of the RTL and nodes of the circuit",
            ));
        }
        let mut names = BTreeSet::new();
        for bridge in bridges {
            let name = &bridge.name;
            if !is_identifier(name) || name.contains('$') {
                return Err(invalid(format!("'{name}' is not the name of a port")));
            }
            check_node(&bridge.analog_node, name)?;
            self.levels(bridge)?;
            let width = bridge.bit_width;
            if !(1..=MAX_WIDTH).contains(&width) {
                return Err(invalid(format!(
                    "the bridge of '{name}' must have between 1 and {MAX_WIDTH} bits, not {width}"
                )));
            }
            // SPICE ignores the case, and the bits of buses have a number.
            let mut own: Vec<String> = match width {
                1 => vec![name.clone()],
                _ => (0..width).map(|bit| format!("{name}_{bit}")).collect(),
            };
            own.iter_mut().for_each(|name| name.make_ascii_lowercase());
            if let Some(twice) = own.into_iter().find(|name| !names.insert(name.clone())) {
                return Err(invalid(format!(
                    "the port '{name}' has two bridges, or its bit '{twice}' is called like another port, which SPICE cannot tell apart"
                )));
            }
            if self.ports.is_empty() {
                continue;
            }
            let Some(port) = self.ports.iter().find(|port| port.name == *name) else {
                let all: Vec<&str> = self.ports.iter().map(|p| p.name.as_str()).collect();
                return Err(invalid(format!(
                    "'{}' has no port '{name}', but {}",
                    self.request.digital_top,
                    all.join(", ")
                )));
            };
            let (needed, wanted) = match bridge.direction {
                BridgePinDirection::AnalogToDigital => ("input", "analog_to_digital"),
                BridgePinDirection::DigitalToAnalog => ("output", "digital_to_analog"),
            };
            if port.direction != needed {
                return Err(invalid(format!(
                    "the bridge of '{name}' is {wanted}, but the port is an {}, not an {needed}",
                    port.direction
                )));
            }
            // Those whose width cannot be told have one bit, too.
            if port.width > 1 && port.width != width {
                return Err(invalid(format!(
                    "the port '{name}' has {} bits, but its bridge has {width}",
                    port.width
                )));
            }
        }
        Ok(())
    }

    /// Connects the ports to nodes of the circuit. The second value is what the user should know.
    fn bridge(&self, contents: &Contents) -> Result<(Bridge, Vec<String>)> {
        let mut warnings = Vec::new();
        let (mut pins, mut driven) = (Vec::new(), BTreeSet::new());
        for bridge in &self.request.bridges {
            let nodes = contents.nodes(&bridge.analog_node, bridge.bit_width);
            let missing: Vec<&str> = nodes
                .iter()
                .filter(|node| !contents.may_have(node))
                .map(String::as_str)
                .collect();
            match bridge.direction {
                BridgePinDirection::AnalogToDigital if !missing.is_empty() => {
                    return Err(invalid(format!(
                        "the circuit has no node {}, which is supposed to drive the port '{}'. Only nodes outside of subcircuits can be connected",
                        missing.join(", "),
                        bridge.name
                    )));
                }
                BridgePinDirection::DigitalToAnalog => {
                    if !missing.is_empty() {
                        warnings.push(format!(
                            "The port '{}' drives nothing: the circuit has no node {}.",
                            bridge.name,
                            missing.join(", ")
                        ));
                    }
                    let mut nodes = nodes.iter().map(|node| node.to_ascii_lowercase());
                    if let Some(twice) = nodes.find(|node| !driven.insert(node.clone())) {
                        return Err(invalid(format!(
                            "the node '{twice}' is driven by several ports, one of them '{}'",
                            bridge.name
                        )));
                    }
                }
                BridgePinDirection::AnalogToDigital => {}
            }
            pins.push(Pin {
                port: bridge.name.clone(),
                direction: bridge.direction,
                nodes,
                levels: self.levels(bridge)?,
            });
        }
        let is_open = |port: &&NetlistPortInfo| !pins.iter().any(|pin| pin.port == port.name);
        let inputs = self.ports.iter().filter(|port| port.direction == "input");
        let open_inputs = inputs.filter(is_open).map(|port| port.name.clone());
        let open_inputs: Vec<String> = open_inputs.collect();
        if !open_inputs.is_empty() {
            warnings.push(format!(
                "Inputs of '{}' without a bridge are always 0: {}.",
                self.request.digital_top,
                open_inputs.join(", ")
            ));
        }
        let steps = self.request.tran_stop_ns / self.request.tran_step_ns;
        let outputs = Outputs::of(&self.ports, &self.widths, &pins, steps);
        warnings.extend(outputs.warning(&self.request.digital_top));
        let mut prefixes =
            std::iter::once("dig_".to_string()).chain((2..).map(|n| format!("dig{n}_")));
        let is_free = |prefix: &String| !contents.names.iter().any(|name| name.starts_with(prefix));
        let bridge = Bridge {
            top: self.request.digital_top.clone(),
            parameters: self.parameters.clone(),
            pins,
            recorded: outputs.recorded,
            open_inputs,
            open_outputs: outputs.open,
            rise_ns: self.request.t_rise_ns.unwrap_or(DEFAULT_EDGE_NS),
            fall_ns: self.request.t_fall_ns.unwrap_or(DEFAULT_EDGE_NS),
            prefix: prefixes.find(is_free).unwrap_or_default(),
        };
        Ok((bridge, warnings))
    }

    /// The library, the Verilog file around the RTL, and the list of sources have this name.
    fn library(&self) -> String {
        format!("{}_cosim", self.request.digital_top)
    }

    /// The netlist that is simulated.
    fn deck(
        &self,
        bridge: &Bridge,
        contents: &Contents,
        circuits: &[String],
        has_models: bool,
    ) -> String {
        let (top, dir) = (&self.request.digital_top, &self.dir);
        // The waveform viewer finds the signals of the RTL by the first words, which are the title of the
        // raw file, and by their prefix: see `cosim.rs` of openhighway-waveform.
        let mut deck = format!(
            "* Mixed-signal co-simulation of '{top}' and {}\n\
             * Generated by OpenHIGHWAY. To repeat it in the workspace: ngspice -b {dir}/{DECK}\n",
            self.analog
        );
        if has_models {
            for card in &self.models.cards {
                deck += &format!("{card}\n");
            }
        }
        deck += "* The circuit\n";
        for path in circuits {
            deck += &format!(".include \"{}\"\n", path_from(dir, path));
        }
        if !contents.sets_vdd {
            deck += &format!(".param VDD={}\n", self.supply());
        }
        deck += &format!(".temp {0}\n.options temp={0}\n", self.models.temperature_c);
        // From where ngspice is started, which is not the directory of the netlist.
        let library = format!("./{dir}/{}.so", self.library());
        deck += &bridge.netlist(&library);
        if contents.has_save {
            deck += &bridge.save();
        }
        deck += &format!(
            ".control\n\
             tran {}n {}n\n\
             {}{}\
             write {dir}/{RAW}\n\
             if $sim_status\n  quit 1\nend\n\
             quit 0\n\
             .endc\n\
             .end\n",
            self.request.tran_step_ns,
            self.request.tran_stop_ns,
            bridge.bus_values(),
            match contents.has_save {
                true => String::new(),
                false => bridge.cleanup(),
            },
        );
        deck
    }

    /// Runs the co-simulation. Failures of the tools are part of the result, but a mistake in the
    /// request is an error, and so is a cancellation.
    pub(crate) async fn run(
        &self,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<MixedSignalCosimResult> {
        let start = Instant::now();
        let mut result = MixedSignalCosimResult {
            succeeded: false,
            engine: ENGINE.into(),
            duration_ms: 0,
            waveform_path: None,
            bridge_spice_path: None,
            digital_signals: vec![],
            analog_signals: vec![],
            measurements: BTreeMap::new(),
            error: None,
            warnings: vec![],
            sources_fingerprint: self.fingerprint.clone(),
        };
        match self.attempt(&mut result, cancel, log).await {
            Ok(()) => result.succeeded = true,
            Err(CoreError::Runtime(problem)) => result.error = Some(problem),
            Err(CoreError::Io(e)) => result.error = Some(e.to_string()),
            Err(e) => return Err(e),
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        Ok(result)
    }

    async fn attempt(
        &self,
        result: &mut MixedSignalCosimResult,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<()> {
        if self
            .models
            .supply_v
            .is_some_and(|v| v != self.request.vdd_v)
        {
            result.warnings.push(format!(
                "The supply is {} V as the corner says, not {} V.",
                self.supply(),
                self.request.vdd_v
            ));
        }
        let own = format!("{}/{ANALOG}", self.dir);
        let is_schematic = has_extension(&self.analog, &["sch"]);
        let circuit = match is_schematic {
            true => {
                self.export(&self.analog, ANALOG, result, cancel, log)
                    .await?;
                own.clone()
            }
            false => self.analog.clone(),
        };
        let libraries = self.libraries(&circuit, result, cancel, log).await?;
        let prepared = self.prepare(circuit, own, libraries).await?;
        for note in &prepared.notes {
            log.add(vec![(LogSeverity::Info, note.clone())]).await;
        }
        result.warnings.extend(prepared.warnings);
        result.bridge_spice_path = Some(format!("{}/{DECK}", self.dir));
        let warnings = result.warnings.iter().cloned();
        log.add(warnings.map(|text| (LogSeverity::Warning, text)).collect())
            .await;

        let mut env = vec![
            ("COSIM_DIR", self.dir.clone()),
            ("COSIM_LIBRARY", self.library()),
            ("COSIM_DECK", DECK.into()),
            ("COSIM_NGSPICE", self.setting("ngspice_home")),
        ];
        if prepared.has_models {
            env.push(("COSIM_PDKS", pdk_names(&self.request.project.pdk).join(" ")));
            env.push(("COSIM_PDK_ROOT", self.setting("pdk_root")));
        }
        let code = format!("{WRITABLE_DIR}{MAGIC}{SIMULATE}");
        let ran = self.on_target(&code, vec![], &env, &prepared.inputs, cancel, log);
        let (runtime, finished) = ran.await?;
        match finished.exit_code {
            0 | NOT_SIMULATED => {}
            NOT_COMPILED => {
                let output = finished.output.lines();
                let mut errors = output.filter(|line| line.starts_with("%Error"));
                return Err(CoreError::Runtime(format!(
                    "the RTL cannot be compiled: {}",
                    errors.next().unwrap_or(finished.last_line())
                )));
            }
            code => {
                return Err(CoreError::Runtime(format!(
                    "the co-simulation could not be started (exit code {code}): {}",
                    finished.last_line()
                )));
            }
        }
        let wrapper = format!("{}.v", self.library());
        let lost = lost_ports(&finished.output, &wrapper);
        if !lost.is_empty() {
            let warning = format!(
                "Verilator says that some ports of '{}' are not connected, or not with all bits, so that the waveforms lack them: {}.",
                self.request.digital_top,
                lost.into_iter().collect::<Vec<_>>().join(", ")
            );
            log.add(vec![(LogSeverity::Warning, warning.clone())]).await;
            result.warnings.push(warning);
        }
        let traces: BTreeSet<String> = prepared.traces.into_iter().collect();
        self.evaluate(&*runtime, &finished, traces, result).await
    }

    fn setting(&self, name: &str) -> String {
        let value = self.request.project.config.get(name);
        let value = value.and_then(|value| value.as_str()).unwrap_or_default();
        value.trim().into()
    }

    /// Exports a schematic as a netlist with this name.
    async fn export(
        &self,
        schematic: &str,
        name: &str,
        result: &mut MixedSignalCosimResult,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<()> {
        let (root, project) = (self.workspace_root.clone(), self.request.project.clone());
        let netlist = format!("{}/{name}", self.dir);
        let path = schematic.to_string();
        let files = blocking(move || {
            let workspace = Workspace::open(&root)?;
            // So that the target has the directory, too.
            workspace.write(&netlist, "* Exported by Xschem\n", true)?;
            let text = workspace.read_lossy(&path)?;
            let drawings = drawings(&workspace, &root, &project, &path, text)?;
            let files = drawings.into_keys();
            Ok(files.chain([netlist]).collect::<Vec<_>>())
        })
        .await?;
        let step = format!("Exporting the netlist of {schematic} with Xschem...");
        log.add(vec![(LogSeverity::Info, step)]).await;
        let code = format!("{FIND_XSCHEMRC}{EXPORT}");
        let mut args = vec![self.dir.clone(), name.into(), schematic.into()];
        args.push(self.setting("pdk_root"));
        args.extend(pdk_names(&self.request.project.pdk));
        let exported = self.on_target(&code, args, &[], &files, cancel, log);
        let (runtime, finished) = exported.await?;
        if finished.exit_code != 0 {
            return Err(CoreError::Runtime(format!(
                "Xschem could not export '{schematic}' (exit code {}): {}",
                finished.exit_code,
                finished.last_line()
            )));
        }
        let missing: Vec<&str> = missing_symbols(&finished.output).into_iter().collect();
        if !missing.is_empty() {
            result.warnings.push(format!(
                "Symbols of '{schematic}' that were not found, so that their devices are missing: {}.",
                missing.join(", ")
            ));
        }
        self.fetch(&*runtime, name).await
    }

    /// The circuits of the project that define what a netlist uses, but does not define.
    async fn libraries(
        &self,
        circuit: &str,
        result: &mut MixedSignalCosimResult,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<Vec<Library>> {
        let mut libraries: Vec<Library> = Vec::new();
        let mut known = vec![self.analog.clone()];
        // Simulated on request only.
        let setup = self.request.project.analog_setup.as_ref();
        known.extend(setup.and_then(|setup| setup.pex_netlist_path.clone()));
        loop {
            let (root, circuit) = (self.workspace_root.clone(), circuit.to_string());
            let sources = self.request.project.source_files.clone();
            let models = self.models.files.clone();
            let mut found = std::mem::take(&mut libraries);
            let mut all_known = known.clone();
            let schematic;
            (libraries, schematic) = blocking(move || {
                let workspace = Workspace::open(&root)?;
                let text = workspace.read_lossy(&circuit)?;
                let mut contents = Contents::read(&workspace, &circuit, &text, &models);
                for library in &found {
                    contents.add_library(&workspace, &library.path, &library.text, &models);
                }
                all_known.extend(found.iter().map(|library| library.path.clone()));
                loop {
                    let names = contents.undefined();
                    all_known.extend(contents.files.iter().cloned());
                    match find_definition(&workspace, &sources, &names, &all_known) {
                        None => return Ok((found, None)),
                        Some(Definition::Netlist(library)) => {
                            contents.add_library(&workspace, &library.path, &library.text, &models);
                            found.push(library);
                        }
                        Some(Definition::Schematic { path, cell }) => {
                            return Ok((found, Some((path, cell, names))));
                        }
                    }
                }
            })
            .await?;
            let Some((path, cell, names)) = schematic else {
                return Ok(libraries);
            };
            let name = format!("cell_{}.spice", libraries.len() + 1);
            self.export(&path, &name, result, cancel, log).await?;
            let (root, netlist) = (self.workspace_root.clone(), format!("{}/{name}", self.dir));
            let text = blocking(move || Workspace::open(&root)?.read_lossy(&netlist)).await?;
            match Library::of(path.clone(), &exported_cell(&text), &names) {
                Some(library) => libraries.push(library),
                None => result.warnings.push(format!(
                    "The schematic '{path}' has no ports, so that it cannot be used as the subcircuit '{cell}'."
                )),
            }
            known.push(path);
        }
    }

    /// Writes all generated files. `circuit` is a netlist, and `own` where a changed one goes.
    async fn prepare(
        &self,
        circuit: String,
        own: String,
        libraries: Vec<Library>,
    ) -> Result<Prepared> {
        let circuits = CircuitFiles {
            root: self.workspace_root.clone(),
            dir: self.dir.clone(),
            models: self.models.clone(),
            load: self.load,
            top: analog_top(&self.request.project).into(),
            analog: self.analog.clone(),
            extracted: self.extracted.clone(),
        };
        let written = blocking(move || circuits.write(circuit, own, libraries)).await?;
        let (contents, has_models) = (written.contents, written.has_models);
        let mut warnings = written.warnings;
        if contents.names.is_empty() && !contents.is_partial {
            return Err(invalid(format!(
                "'{}' has no devices outside of subcircuits. Choose a testbench that uses the circuit, with its supplies and signal sources",
                self.analog
            )));
        }
        let (bridge, notes) = self.bridge(&contents)?;
        warnings.extend(notes);

        let library = self.library();
        let sources = self.sources.iter().map(|path| in_scratch(path));
        let list: Vec<String> = self.options.iter().cloned().chain(sources).collect();
        let deck = self.deck(&bridge, &contents, &written.paths, has_models);
        let generated = [
            (format!("{library}.v"), bridge.verilog()),
            (format!("{library}.f"), list.join("\n") + "\n"),
            (DECK.to_string(), deck),
        ];
        let generated = generated.map(|(name, text)| (format!("{}/{name}", self.dir), text));
        let mut inputs = self.inputs.clone();
        inputs.extend(contents.files.iter().cloned());
        inputs.extend(written.paths);
        inputs.extend(generated.iter().map(|(path, _)| path.clone()));
        inputs.sort();
        inputs.dedup();
        let root = self.workspace_root.clone();
        blocking(move || {
            let workspace = Workspace::open(&root)?;
            for (path, text) in generated {
                workspace.write(&path, &text, true)?;
            }
            Ok(())
        })
        .await?;
        Ok(Prepared {
            inputs,
            has_models,
            warnings,
            notes: written.notes,
            traces: bridge.traces().signals().collect(),
        })
    }

    /// Runs a script where the tools are.
    async fn on_target(
        &self,
        code: &str,
        args: Vec<String>,
        env: &[(&str, String)],
        inputs: &[String],
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<(Box<dyn ExecutionRuntime>, Finished)> {
        let env = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()));
        let env: BTreeMap<String, String> = env.collect();
        let mut problem = None;
        for target in script::targets(&self.request.project.target) {
            let runtime = build_runtime(&target, self.workspace_root.clone(), IMAGES);
            let script = Script {
                code,
                args: args.clone(),
                env: env.clone(),
                timeout: TIMEOUT,
            };
            let progress = Progress {
                log: &mut *log,
                is_noise,
            };
            let run = async {
                runtime.sync_inputs(inputs).await?;
                let tool_root = script::tool_root(&target);
                script
                    .run_with_progress(&*runtime, tool_root, cancel, progress)
                    .await
            };
            // Another image may have what this one lacks.
            let lacking = match run.await {
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => e,
                Ok(finished) => match finished.exit_code {
                    TOOL_MISSING => CoreError::Runtime(format!(
                        "{} not found on the execution target. Install what is missing, or use the Docker image hpretl/iic-osic-tools",
                        finished.value("missing").unwrap_or("Xschem was")
                    )),
                    NO_PDK => CoreError::Runtime(format!(
                        "the ngspice models of PDK {} were not found on the execution target. Set 'PDK Location' or PDK_ROOT, turn off 'Load PDK Models' if the netlist includes its own, or use the Docker image hpretl/iic-osic-tools",
                        pdk_names(&self.request.project.pdk).join(" or ")
                    )),
                    _ => return Ok((runtime, finished)),
                },
            };
            problem.get_or_insert(lacking);
        }
        Err(problem.unwrap_or(CoreError::Cancelled))
    }

    /// Gets a file that the target has written.
    async fn fetch(&self, runtime: &dyn ExecutionRuntime, name: &str) -> Result<()> {
        if !matches!(
            self.request.project.target,
            ExecutionTargetConfig::SshRemote { .. }
        ) {
            return Ok(()); // It is in the workspace already.
        }
        let path = format!("{}/{name}", self.dir);
        let local = self.workspace_root.join(&path);
        runtime.fetch_artifact_to_local(&path, &local).await
    }

    /// Reads what the simulation has left behind.
    async fn evaluate(
        &self,
        runtime: &dyn ExecutionRuntime,
        finished: &Finished,
        traces: BTreeSet<String>,
        result: &mut MixedSignalCosimResult,
    ) -> Result<()> {
        self.fetch(runtime, LOG).await?;
        // There is none if the netlist has a mistake.
        let _ = self.fetch(runtime, RAW).await;
        let (root, dir) = (self.workspace_root.clone(), self.dir.clone());
        let raw_path = format!("{dir}/{RAW}");
        let path = raw_path.clone();
        let (text, signals) = blocking(move || {
            let workspace = Workspace::open(&root)?;
            let text = workspace.read_lossy(&format!("{dir}/{LOG}"))?;
            let start = workspace.read_start(&path, MAX_HEADER);
            Ok((text, start.ok().and_then(|start| signals(&start))))
        })
        .await?;
        if let Some(signals) = signals {
            result.waveform_path = Some(raw_path);
            (result.digital_signals, result.analog_signals) =
                signals.into_iter().partition(|name| traces.contains(name));
        }
        let report = Report::of(&text);
        result.measurements = report.measurements;
        result.warnings.extend(report.warnings);
        if finished.exit_code != 0 || report.is_fatal || result.waveform_path.is_none() {
            let cause = root_cause(&text).or(report.error);
            let problem = cause.unwrap_or(finished.last_line().into());
            return Err(CoreError::Runtime(format!(
                "the simulation failed: {problem}"
            )));
        }
        Ok(())
    }
}

/// What the simulation needs besides the request.
struct Prepared {
    /// Files on the target.
    inputs: Vec<String>,
    has_models: bool,
    warnings: Vec<String>,
    /// For the log.
    notes: Vec<String>,
    /// Names of the digital waveforms.
    traces: Vec<String>,
}

/// What is needed to write the netlists that the co-simulation includes.
struct CircuitFiles {
    root: PathBuf,
    /// Where they go, relative to the workspace.
    dir: String,
    models: DeviceModels,
    load: Load,
    /// The top cell of the project.
    top: String,
    /// The circuit as the user knows it.
    analog: String,
    extracted: Option<String>,
}

/// The netlists that the co-simulation includes.
struct Circuits {
    /// Relative to the workspace, in the order in which they have to be included. Of several definitions
    /// of a subcircuit, ngspice takes the first one, but of a parameter the last one.
    paths: Vec<String>,
    contents: Contents,
    has_models: bool,
    warnings: Vec<String>,
    notes: Vec<String>,
}

impl CircuitFiles {
    fn write(self, circuit: String, own: String, mut libraries: Vec<Library>) -> Result<Circuits> {
        let workspace = Workspace::open(&self.root)?;
        let files = &self.models.files;
        let text = workspace.read_lossy(&circuit)?;
        let mut contents = Contents::read(&workspace, &circuit, &text, files);
        let (mut paths, mut notes, mut warnings) = (Vec::new(), Vec::new(), Vec::new());
        for library in &mut libraries {
            library.text = without_cells(&library.text, &contents.defined);
            contents.add_library(&workspace, &library.path, &library.text, files);
            notes.push(format!(
                "Using '{}' of {}",
                library.cells.join("', '"),
                library.path
            ));
        }
        // It is there already if the circuit includes it.
        let extracted = self.extracted.as_ref();
        if let Some(path) = extracted.filter(|path| !contents.files.contains(path)) {
            let netlist = workspace.read_lossy(path)?;
            let layout = post_layout::Circuit::of(&netlist, path, &self.top)?;
            let name = &layout.cell.name;
            if contents.used.contains(&name.to_ascii_lowercase()) {
                let others = contents.files.iter().filter(|file| **file != circuit);
                let others = others.filter_map(|file| workspace.read_lossy(file).ok());
                let netlists: Vec<String> = [text.clone()].into_iter().chain(others).collect();
                let mut cells = libraries.iter().map(|library| &library.text);
                let mut cells = netlists
                    .iter()
                    .chain(&mut cells)
                    .flat_map(|t| subcircuits(t));
                let schematic = cells.find(|cell| cell.name.eq_ignore_ascii_case(name));
                let text = layout.netlist(schematic.as_ref(), path)?;
                let written = format!("{}/{EXTRACTED}", self.dir);
                workspace.write(&written, &text, true)?;
                contents.add_library(&workspace, &written, &text, files);
                notes.push(format!(
                    "Simulating '{name}' with the parasitics of its layout from {path}"
                ));
                paths.push(written);
            } else {
                warnings.push(format!(
                    "The project simulates the layout '{path}' in place of its schematic, but this circuit does not use its subcircuit '{name}'. So the schematics were simulated."
                ));
            }
        }

        let is_own = circuit == own;
        let has_models = !self.models.cards.is_empty()
            && match self.load {
                Load::Always => true,
                // Schematics usually load those of one corner.
                Load::IfNeeded if contents.loads_models => is_own,
                Load::IfNeeded => !contents.undefined().is_empty(),
                Load::Never => false,
            };
        let changes = Changes {
            dir: &self.dir,
            replaced: if has_models { files } else { &[] },
        };
        for (index, library) in libraries.iter().enumerate() {
            let (text, ..) = changes.rewrite(&workspace, &library.path, &library.text);
            let path = format!("{}/library_{}.spice", self.dir, index + 1);
            workspace.write(&path, &text, true)?;
            paths.push(path);
        }
        paths.push(match changes.apply(&workspace, &circuit, &text) {
            Some((changed, changes)) => {
                workspace.write(&own, &changed, true)?;
                // Users know the schematic, but not its netlist.
                warnings.extend(changes.iter().map(|text| text.replace(&own, &self.analog)));
                own
            }
            None => circuit,
        });
        Ok(Circuits {
            paths,
            contents,
            has_models,
            warnings,
            notes,
        })
    }
}

/// Path of a file or directory of the workspace from where the RTL is compiled.
fn in_scratch(path: &str) -> String {
    match path {
        "." | "" => "workspace".into(),
        path if path.starts_with('/') => path.into(),
        path => format!("workspace/{path}"),
    }
}

/// Lines that say nothing to anybody.
fn is_noise(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("- Verilator: ")
        || line.starts_with("- V e r i l a t i o n")
        || line.starts_with("Reference value")
        // ngspice looks for them in every case.
        || line.starts_with("Error: no such vector")
}

/// The list of signals in front of the values takes less.
const MAX_HEADER: u64 = 16 << 20;

/// Names of all signals in a raw file but the time. None if it has no values.
fn signals(start: &[u8]) -> Option<Vec<String>> {
    let text = String::from_utf8_lossy(start);
    let mut lines = text.lines();
    let points = lines.find_map(|line| line.strip_prefix("No. Points:"))?;
    if points.trim().parse::<u64>().ok()? < 2 {
        return None;
    }
    lines.find(|line| line.trim_end() == "Variables:")?;
    let variables = lines.take_while(|line| line.starts_with(char::is_whitespace));
    // `\t1\tv(out)\tvoltage`
    let names = variables.filter_map(|line| line.split_whitespace().nth(1));
    Some(names.skip(1).map(String::from).collect())
}

/// What ngspice has printed.
#[derive(Debug, Default, PartialEq)]
struct Report {
    measurements: BTreeMap<String, f64>,
    warnings: Vec<String>,
    /// The first error.
    error: Option<String>,
    /// Whether the simulation itself has failed.
    is_fatal: bool,
}

impl Report {
    fn of(log: &str) -> Self {
        let mut report = Self::default();
        for line in log.lines().map(str::trim).filter(|line| !is_noise(line)) {
            if let Some(name) = failed_measurement(line) {
                report
                    .warnings
                    .push(format!("The measurement '{name}' has no result."));
            } else if let Some((name, value)) = measurement(line) {
                report.measurements.insert(name, value);
            } else if is_fatal(line) {
                report.is_fatal = true;
                report.error.get_or_insert(line.into());
            } else if line.starts_with("%Warning") {
                // Of the compiled RTL, such as a memory file that is missing.
                report.warnings.push(line.into());
            } else if line.starts_with("Error") && !line.starts_with("Error: measure") {
                report.error.get_or_insert(line.into());
            }
        }
        report
    }
}
