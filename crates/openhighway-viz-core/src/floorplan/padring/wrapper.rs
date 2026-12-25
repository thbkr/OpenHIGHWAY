//! The top level of the chip: the core with all cells of the ring.

use openhighway_core::{NetlistPortInfo, PadRole};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use super::super::validate::Issues;
use super::cells::{Cell, Kind, Library, Pin};
use super::ring::{Pad, Ring, is_supply, signal, split};

pub(super) const CORNERS: [&str; 4] = ["NORTH_WEST", "NORTH_EAST", "SOUTH_WEST", "SOUTH_EAST"];
pub(super) const CORE: &str = "u_core";

/// Ports of the core that belong to a bidirectional pad, by the end of their names.
const INPUTS: [&str; 4] = ["_in", "_i", "_di", "_din"];
const OUTPUTS: [&str; 4] = ["_out", "_o", "_do", "_dout"];
const ENABLES: [&str; 5] = ["_oe", "_en", "_oe_o", "_out_en", "_output_en"];
const ENABLES_N: [&str; 4] = ["_oe_n", "_oen", "_oeb", "_oe_b"];

/// Names that OpenROAD gives to the cells in the corners.
pub(super) fn corner_instance(corner: &str) -> String {
    format!("IO_CORNER_{corner}_INST")
}

/// What is connected to one port of the core.
struct CorePort {
    name: String,
    /// None if the RTL does not tell it.
    direction: Option<String>,
    /// Zero if it is not known.
    width: u32,
    bits: BTreeMap<u32, String>,
}

/// How pads are connected to the core.
#[derive(Default)]
struct Wiring {
    ports: Vec<CorePort>,
    /// Whether the ports are those of the RTL.
    is_exact: bool,
    /// Declarations: number of bits, or none for scalars.
    wires: BTreeMap<String, Option<u32>>,
    taken: HashSet<String>,
    /// Names of the wires of ports.
    names: HashMap<String, String>,
}

impl Wiring {
    fn fresh(&mut self, wanted: &str) -> String {
        let candidates = std::iter::once(wanted.to_string());
        let mut candidates = candidates.chain((1..).map(|n| format!("{wanted}_{n}")));
        let free = candidates.find(|name| !self.taken.contains(name));
        let name = free.unwrap_or_default();
        self.taken.insert(name.clone());
        name
    }

    fn port(&self, name: &str) -> Option<&CorePort> {
        self.ports.iter().find(|port| port.name == name)
    }

    /// The port among some with one of the given endings.
    fn with_ending(&self, base: &str, endings: &[&str], direction: &str) -> Option<String> {
        let names = endings.iter().map(|ending| format!("{base}{ending}"));
        let mut ports = names.filter_map(|name| {
            let mut ports = self.ports.iter();
            ports.find(|port| port.name.eq_ignore_ascii_case(&name))
        });
        let port = ports.find(|port| port.direction.as_deref() == Some(direction));
        port.map(|port| port.name.clone())
    }

    /// The wire of a bit of a port, which is declared if necessary.
    fn wire(&mut self, port: &str, bit: Option<u32>) -> String {
        let wire = match self.names.get(port) {
            Some(wire) => wire.clone(),
            None => {
                let wire = self.fresh(port);
                self.names.insert(port.into(), wire.clone());
                wire
            }
        };
        let width = self.port(port).map_or(0, |port| port.width);
        let bits = match (bit, width) {
            (None, 0 | 1) => None,
            (None, width) => Some(width),
            (Some(bit), width) => Some(width.max(bit + 1)),
        };
        let declared = self.wires.entry(wire.clone()).or_insert(bits);
        *declared = (*declared).max(bits);
        match bit {
            Some(bit) => format!("{wire}[{bit}]"),
            None => wire,
        }
    }

    /// Connects a bit of a port to a net. Adds the port if the RTL is not known.
    fn connect(&mut self, name: &str, bit: Option<u32>, net: String) {
        if self.port(name).is_none() {
            self.ports.push(CorePort {
                name: name.into(),
                direction: None,
                width: 0,
                bits: BTreeMap::new(),
            });
        }
        let port = self.ports.iter_mut().find(|port| port.name == name);
        if let Some(port) = port {
            port.bits.insert(bit.unwrap_or(0), net);
        }
    }

    /// Connects a bit to a wire of its own.
    fn attach(&mut self, name: &str, bit: Option<u32>) -> String {
        let wire = self.wire(name, bit);
        self.connect(name, bit, wire.clone());
        wire
    }
}

/// Nets of the core side of a pad.
#[derive(Default)]
struct Nets {
    to_core: Option<String>,
    from_core: Option<String>,
    enable: Option<String>,
    enable_n: Option<String>,
}

/// The wrapper, and what the pin map says about each pad.
pub(super) struct Wrapper {
    pub(super) verilog: String,
    pub(super) module: String,
    /// Ports of the chip or supply nets, one for each pad of the ring.
    pub(super) nets: Vec<Option<String>>,
}

pub(super) struct Core<'a> {
    pub(super) top: &'a str,
    /// Empty if they are not known.
    pub(super) ports: Vec<NetlistPortInfo>,
    /// Names and values of those that differ from the defaults.
    pub(super) parameters: &'a [(String, String)],
}

fn default_signal(role: PadRole) -> &'static str {
    match role {
        PadRole::Avdd => "AVDD",
        _ => "AVSS",
    }
}

/// Finds out what the signal of a pad is on the side of the core.
fn wire_up(wiring: &mut Wiring, pad: &Pad, chip_net: &str, issues: &mut Issues) -> Nets {
    let mut nets = Nets::default();
    let (role, instance) = (pad.plan.role, pad.plan.instance_name.as_str());
    let given = signal(pad.plan).or(is_supply(role).then_some(default_signal(role)));
    let Some((base, bit)) = given.and_then(split) else {
        return nets;
    };
    let Some(cell) = pad.cell.map(|cell| cell.model) else {
        return nets;
    };
    // Cells without protection have the same net on both sides.
    let is_direct =
        !cell.pins.iter().any(|(_, pin)| *pin == Pin::ToCore) && pad.kind == Kind::Analog;
    if !wiring.is_exact {
        match pad.kind {
            Kind::InOut => {
                nets.to_core = Some(wiring.attach(&format!("{base}_in"), bit));
                nets.from_core = Some(wiring.attach(&format!("{base}_out"), bit));
                nets.enable = Some(wiring.attach(&format!("{base}_oe"), bit));
            }
            Kind::Output => nets.from_core = Some(wiring.attach(base, bit)),
            _ if is_direct => wiring.connect(base, bit, chip_net.into()),
            _ => nets.to_core = Some(wiring.attach(base, bit)),
        }
        return nets;
    }

    let mut problem = |code: &str, is_error: bool, message: String| match is_error {
        true => issues.error(code, Some(instance), message),
        false => issues.warning(code, Some(instance), message),
    };
    // Whether a bit is one of a port.
    let fits = |wiring: &Wiring, name: &str, bit: Option<u32>| {
        let width = wiring.port(name).map_or(0, |port| port.width);
        // A width of one may be one that cannot be told.
        width <= 1 || bit.is_some_and(|bit| bit < width)
    };
    if pad.kind == Kind::InOut {
        let input = wiring.with_ending(base, &INPUTS, "input");
        let output = wiring.with_ending(base, &OUTPUTS, "output");
        let enable = wiring.with_ending(base, &ENABLES, "output");
        let enable_n = wiring.with_ending(base, &ENABLES_N, "output");
        if input.is_some() || output.is_some() {
            let mut named = input.iter().chain(&output);
            if let Some(name) = named.find(|name| !fits(wiring, name, bit)) {
                let message = format!(
                    "'{given}' is not one bit of the port '{name}'",
                    given = given.unwrap_or_default()
                );
                problem("pad_width_mismatch", true, message);
                return nets;
            }
            if output.is_some() && enable.is_none() && enable_n.is_none() {
                let message = format!(
                    "There is no port like '{base}_oe' that turns the output of '{instance}' on, so it always drives the pad"
                );
                problem("missing_output_enable", false, message);
            }
            nets.to_core = input.map(|name| wiring.attach(&name, bit));
            nets.from_core = output.map(|name| wiring.attach(&name, bit));
            // A single one may be for all bits.
            let mut control = |name: Option<String>| {
                name.map(|name| {
                    let is_single = wiring.port(&name).is_none_or(|port| port.width <= 1);
                    wiring.attach(&name, bit.filter(|_| !is_single))
                })
            };
            nets.enable = control(enable);
            nets.enable_n = control(enable_n);
            return nets;
        }
    }
    let Some(direction) = wiring.port(base).map(|port| port.direction.clone()) else {
        // Analog supplies may be connected by the power grid.
        if !is_supply(role) {
            let message = match pad.kind {
                Kind::InOut => format!(
                    "The core has neither a port '{base}' nor ports like '{base}_in', '{base}_out' and '{base}_oe', so the pad '{instance}' is not connected to it"
                ),
                _ => format!(
                    "The core has no port '{base}', so the pad '{instance}' is not connected to it"
                ),
            };
            problem("unknown_core_port", false, message);
        }
        return nets;
    };
    let direction = direction.unwrap_or_default();
    if !fits(wiring, base, bit) {
        let width = wiring.port(base).map_or(0, |port| port.width);
        let message = format!(
            "A pad has one bit, but '{base}' has {width}: the signal must be '{base}[0]' to '{base}[{}]'",
            width - 1
        );
        problem("pad_width_mismatch", true, message);
        return nets;
    }
    match (pad.kind, direction.as_str()) {
        (Kind::Input | Kind::InOut, "input") => nets.to_core = Some(wiring.attach(base, bit)),
        (Kind::Output | Kind::InOut, "output") => nets.from_core = Some(wiring.attach(base, bit)),
        (Kind::InOut, _) => {
            let message = format!(
                "'{base}' is an inout port, but a digital pad needs separate ports like '{base}_in', '{base}_out' and '{base}_oe', so '{instance}' is not connected to the core"
            );
            problem("inout_core_port", false, message);
        }
        (Kind::Input | Kind::Output, _) => {
            let role = match pad.kind {
                Kind::Input => "input",
                _ => "output",
            };
            let message = format!(
                "The pad '{instance}' is an {role}, but '{base}' is an {direction} of the core"
            );
            problem("pad_direction_mismatch", true, message);
        }
        _ if is_direct => wiring.connect(base, bit, chip_net.into()),
        _ => nets.to_core = Some(wiring.attach(base, bit)),
    }
    nets
}

/// Verilog of what is connected to a port, or nothing.
fn expression(wiring: &mut Wiring, index: usize) -> String {
    let port = &wiring.ports[index];
    let name = port.name.clone();
    let is_input = port.direction.as_deref() == Some("input");
    let highest = port.bits.keys().next_back().map_or(0, |bit| bit + 1);
    let width = port.width.max(highest);
    if port.bits.is_empty() {
        return match (is_input, width) {
            (false, _) => String::new(),
            (true, 0 | 1) => "1'b0".into(),
            (true, width) => format!("{width}'b0"),
        };
    }
    let is_vector = wiring.names.get(&name).is_some_and(|wire| {
        let is_wide = wiring.wires.get(wire).is_some_and(|bits| bits.is_some());
        is_wide || port.width > 1
    });
    if width == 1 && !is_vector {
        return port.bits.values().next().cloned().unwrap_or_default();
    }
    let bits: Vec<Option<String>> = (0..width).map(|bit| port.bits.get(&bit).cloned()).collect();
    let mut nets = Vec::new();
    for (bit, net) in (0..width).zip(bits) {
        nets.push(match net {
            Some(net) => net,
            None if is_input => "1'b0".into(),
            None => wiring.wire(&name, Some(bit)),
        });
    }
    // The whole vector, if it is one.
    let whole = nets[0].strip_suffix("[0]").map(String::from);
    if let Some(whole) = whole
        && nets
            .iter()
            .zip(0..width)
            .all(|(net, bit)| *net == format!("{whole}[{bit}]"))
        && wiring
            .wires
            .get(&whole)
            .is_none_or(|bits| *bits == Some(width))
    {
        return whole;
    }
    nets.reverse();
    match nets.as_slice() {
        [net] => net.clone(),
        nets => format!("{{{}}}", nets.join(", ")),
    }
}

/// Connections of a cell to the rails.
fn rail_pins(library: &Library, nets: &[String], without: &[&str]) -> Vec<(String, String)> {
    let rails = library.rails.iter().zip(nets);
    let pins = rails.flat_map(|(rail, net)| rail.pins.iter().map(move |pin| (*pin, net)));
    let pins = pins.filter(|(pin, _)| !without.contains(pin));
    pins.map(|(pin, net)| (pin.to_string(), net.clone()))
        .collect()
}

/// An instance whose supplies are only connected if the models of the cells have them.
fn instance(
    cell: &str,
    name: &str,
    pins: &[(String, String)],
    rails: &[(String, String)],
) -> String {
    let list = |pins: &[(String, String)]| {
        let pins = pins.iter().map(|(pin, net)| format!(".{pin}({net})"));
        pins.collect::<Vec<_>>().join(",\n        ")
    };
    let mut text = format!("    (* keep *) {cell} {name} (");
    if !pins.is_empty() {
        let _ = write!(text, "\n        {}", list(pins));
    }
    if !rails.is_empty() {
        let comma = if pins.is_empty() { "" } else { ", " };
        let _ = write!(
            text,
            "\n`ifdef USE_POWER_PINS\n        {comma}{}\n`endif\n    ",
            list(rails)
        );
    } else if !pins.is_empty() {
        text += "\n    ";
    }
    text + ");\n"
}

fn pad_pins(
    cell: &Cell,
    chip: Option<&str>,
    nets: &Nets,
    ties: Option<&(String, String)>,
) -> Vec<(String, String)> {
    let has_output = nets.from_core.is_some();
    let mut pins = Vec::new();
    for (name, pin) in cell.pins {
        // Nothing may float.
        let or = |net: &Option<String>, other: &str| net.clone().unwrap_or(other.into());
        let net = match pin {
            Pin::Pad => match chip {
                Some(chip) => chip.to_string(),
                None => continue,
            },
            Pin::ToCore => match &nets.to_core {
                Some(net) => net.clone(),
                None => String::new(),
            },
            Pin::FromCore => or(&nets.from_core, "1'b0"),
            Pin::Enable => match (&nets.enable, &nets.enable_n) {
                (Some(net), _) => net.clone(),
                (None, Some(net)) => format!("~{net}"),
                (None, None) if has_output => "1'b1".into(),
                (None, None) => "1'b0".into(),
            },
            Pin::EnableN => match (&nets.enable, &nets.enable_n) {
                (_, Some(net)) => net.clone(),
                (Some(net), None) => format!("~{net}"),
                (None, None) if has_output => "1'b0".into(),
                (None, None) => "1'b1".into(),
            },
            Pin::Low => "1'b0".into(),
            Pin::High => "1'b1".into(),
            Pin::Value(value) => (*value).into(),
            Pin::OwnHigh => ties.map(|(high, _)| high.clone()).unwrap_or_default(),
            Pin::OwnLow => ties.map(|(_, low)| low.clone()).unwrap_or_default(),
        };
        pins.push((name.to_string(), net));
    }
    if let Some((high, low)) = ties {
        pins.push(("TIE_HI_ESD".into(), high.clone()));
        pins.push(("TIE_LO_ESD".into(), low.clone()));
    }
    pins
}

/// Builds the wrapper, and reports what does not fit to the ports of the core.
pub(super) fn wrapper(
    ring: &Ring,
    core: Core,
    pdk: &str,
    is_known: bool,
    issues: &mut Issues,
) -> Wrapper {
    let library = ring.library;
    let module = format!("{}_chip", core.top);
    let mut wiring = Wiring {
        is_exact: !core.ports.is_empty(),
        ..Wiring::default()
    };
    if wiring.is_exact {
        wiring.ports = core
            .ports
            .into_iter()
            .map(|port| CorePort {
                name: port.name,
                direction: Some(port.direction),
                width: port.width,
                bits: BTreeMap::new(),
            })
            .collect();
    } else {
        let message = format!(
            "The ports of '{}' are not known, because its RTL is not among the sources of the project. They are assumed to be called like the signals of the pads",
            core.top
        );
        issues.warning("unknown_core_ports", None, message);
    }

    // Everything in a module shares its names.
    let instances = ring.pads.iter().map(|pad| pad.plan.instance_name.clone());
    wiring.taken.extend(instances);
    wiring.taken.extend(ring.nets.iter().cloned());
    wiring.taken.extend(CORNERS.map(corner_instance));
    let bridges = ring
        .bridges
        .iter()
        .map(|placed| placed.bridge.instance.to_string());
    wiring.taken.extend(bridges);
    if let Some(pad) = ring.pads.iter().find(|pad| {
        let name = pad.plan.instance_name.as_str();
        name == CORE
            || CORNERS.iter().any(|corner| corner_instance(corner) == name)
            || ring.nets.iter().any(|net| net == name)
    }) {
        let name = pad.plan.instance_name.as_str();
        let message =
            format!("The name '{name}' is already used in the wrapper for something else");
        issues.error("duplicate_pad_instance", Some(name), message);
    }
    wiring.taken.insert(CORE.into());

    // Ports of the chip: lowest and highest bit, or none for scalars.
    let mut chip_ports: BTreeMap<String, Option<(u32, u32)>> = BTreeMap::new();
    let mut nets: Vec<Option<String>> = Vec::new();
    let mut chip_names: HashMap<String, String> = HashMap::new();
    for pad in &ring.pads {
        let net = match (pad.kind, pad.cell) {
            (_, None) | (Kind::Passive, _) => None,
            (Kind::Supply(rail), _) => Some(ring.nets[rail].clone()),
            _ => {
                let role = pad.plan.role;
                let given = signal(pad.plan).or(is_supply(role).then_some(default_signal(role)));
                let (base, bit) = given
                    .and_then(split)
                    .unwrap_or((&pad.plan.instance_name, None));
                let name = match chip_names.get(base) {
                    Some(name) => name.clone(),
                    None => {
                        let name = wiring.fresh(&format!("{base}_PAD"));
                        chip_names.insert(base.into(), name.clone());
                        name
                    }
                };
                let range = chip_ports
                    .entry(name.clone())
                    .or_insert(bit.map(|bit| (bit, bit)));
                if let (Some((low, high)), Some(bit)) = (range, bit) {
                    *low = bit.min(*low);
                    *high = bit.max(*high);
                }
                Some(match bit {
                    Some(bit) => format!("{name}[{bit}]"),
                    None => name,
                })
            }
        };
        nets.push(net);
    }

    let mut cells = String::new();
    let mut ties = Vec::new();
    let mut connected = HashSet::new();
    for (pad, chip) in ring.pads.iter().zip(&nets) {
        let Some(cell) = pad.cell else {
            continue;
        };
        let is_signal = !matches!(pad.kind, Kind::Supply(_) | Kind::Passive);
        // Two pads with the same signal are an error, unless it is a supply.
        let is_first = connected.insert(chip.clone());
        let inside = match (is_signal, chip) {
            (true, Some(chip)) if is_first => wire_up(&mut wiring, pad, chip, issues),
            (true, Some(_)) if is_supply(pad.plan.role) => Nets {
                to_core: signal(pad.plan)
                    .or(Some(default_signal(pad.plan.role)))
                    .and_then(|name| wiring.names.get(name).cloned()),
                ..Nets::default()
            },
            _ => Nets::default(),
        };
        let has_ties = cell.model.pins.iter().any(|(_, pin)| *pin == Pin::OwnHigh);
        let own = has_ties.then(|| {
            let name = &pad.plan.instance_name;
            let own = (
                wiring.fresh(&format!("{name}_one")),
                wiring.fresh(&format!("{name}_zero")),
            );
            ties.extend([own.0.clone(), own.1.clone()]);
            own
        });
        let chip = chip.as_deref().filter(|_| is_signal);
        let mut pins = pad_pins(cell.model, chip, &inside, own.as_ref());
        let mut rails = rail_pins(library, &ring.nets, cell.model.without);
        if let Kind::Supply(rail) = pad.kind {
            // The pin for the bond wire belongs to the rail.
            let own = cell.model.pins.iter().filter(|(_, pin)| *pin == Pin::Pad);
            rails.extend(own.map(|(pin, _)| (pin.to_string(), ring.nets[rail].clone())));
            pins.clear();
        }
        cells += &instance(cell.name, &pad.plan.instance_name, &pins, &rails);
    }
    for placed in &ring.bridges {
        let mut rails = rail_pins(library, &ring.nets, &[]);
        rails.retain(|(pin, _)| placed.bridge.pins.contains(&pin.as_str()));
        cells += &instance(placed.bridge.cell, placed.bridge.instance, &[], &rails);
    }
    for corner in CORNERS {
        let rails = rail_pins(library, &ring.nets, &[]);
        cells += &instance(ring.corner, &corner_instance(corner), &[], &rails);
    }

    let mut core_pins = Vec::new();
    let mut core_rails = Vec::new();
    let mut open: [Vec<String>; 2] = [vec![], vec![]];
    for i in 0..wiring.ports.len() {
        let port = &wiring.ports[i];
        let name = port.name.clone();
        if port.bits.is_empty() && ring.nets.contains(&name) {
            core_rails.push((name.clone(), name));
            continue;
        }
        if wiring.is_exact && (port.bits.len() as u32) < port.width.max(1) {
            let is_input = port.direction.as_deref() == Some("input");
            open[usize::from(!is_input)].push(name.clone());
        }
        let net = expression(&mut wiring, i);
        core_pins.push((name, net));
    }
    let [inputs, outputs] = open;
    if !inputs.is_empty() {
        let message = format!(
            "Inputs of '{}' without a pad for all bits are always 0 there: {}",
            core.top,
            inputs.join(", ")
        );
        issues.warning("unconnected_core_input", None, message);
    }
    if !outputs.is_empty() {
        let message = format!(
            "Outputs of '{}' without a pad for all bits: {}",
            core.top,
            outputs.join(", ")
        );
        issues.warning("unconnected_core_output", None, message);
    }

    let mut supplies: Vec<&String> = Vec::new();
    for net in &ring.nets {
        if !supplies.contains(&net) {
            supplies.push(net);
        }
    }
    let ports: Vec<String> = chip_ports
        .iter()
        .map(|(name, range)| match range {
            Some((low, high)) => format!("    inout wire [{high}:{low}] {name}"),
            None => format!("    inout wire {name}"),
        })
        .collect();
    let supplies: Vec<String> = supplies
        .iter()
        .map(|net| format!("inout wire {net}"))
        .collect();
    let comma = if ports.is_empty() { "" } else { ", " };
    let mut verilog = format!(
        "// {} The chip: '{top}' with its I/O padring of {} for {pdk}.\n\
         // Changes are lost when it is generated again. Define USE_POWER_PINS to connect the supplies.\n\
         module {module} (\n{}\n`ifdef USE_POWER_PINS\n    {comma}{}\n`endif\n);\n",
        super::GENERATED,
        library.name,
        ports.join(",\n"),
        supplies.join(",\n    "),
        top = core.top,
    );
    for (wire, bits) in &wiring.wires {
        let _ = match bits {
            Some(bits) => writeln!(verilog, "    wire [{}:0] {wire};", bits - 1),
            None => writeln!(verilog, "    wire {wire};"),
        };
    }
    for tie in &ties {
        let _ = writeln!(verilog, "    wire {tie};");
    }
    verilog += "\n";
    // The core may be a macro, whose name has nothing to do with this file.
    let parameters = core.parameters.iter();
    let parameters: Vec<String> = parameters
        .map(|(name, value)| format!(".{name}({value})"))
        .collect();
    let module_name = match parameters.is_empty() {
        true => core.top.to_string(),
        false => format!("{} #({})", core.top, parameters.join(", ")),
    };
    let core_instance = instance(&module_name, CORE, &core_pins, &core_rails);
    verilog += &core_instance.replacen("(* keep *) ", "", 1);
    verilog += "\n";
    verilog += &cells;
    verilog += "endmodule\n";
    if !is_known {
        verilog += &stand_ins(ring);
    }
    Wrapper {
        verilog,
        module,
        nets,
    }
}

/// Simple models of the cells of an unknown library, so that the wrapper can be simulated.
fn stand_ins(ring: &Ring) -> String {
    let library = ring.library;
    let rails = library.rails.iter().flat_map(|rail| rail.pins);
    let rails: Vec<String> = rails.map(|pin| format!("inout wire {pin}")).collect();
    let mut text = String::from(
        "\n// Stand-ins for the I/O cells. Replace them by those of the PDK, and define HAS_IO_CELLS.\n`ifndef HAS_IO_CELLS\n",
    );
    let mut add = |name: &str, ports: &[&str], body: &str| {
        let ports: Vec<String> = ports.iter().map(|port| format!("    {port}")).collect();
        let comma = if ports.is_empty() { "" } else { ", " };
        let _ = write!(
            text,
            "module {name} (\n{}\n`ifdef USE_POWER_PINS\n    {comma}{}\n`endif\n);\n{body}endmodule\n",
            ports.join(",\n"),
            rails.join(", ")
        );
    };
    let mut names = HashSet::new();
    for pad in &ring.pads {
        let Some(cell) = pad.cell else {
            continue;
        };
        // Those that the user names exist somewhere.
        if cell.name != cell.model.name || !names.insert(cell.name) {
            continue;
        }
        match cell.model.kind {
            Kind::Input => add(
                cell.name,
                &["inout wire PAD", "output wire Y"],
                "    assign Y = PAD;\n",
            ),
            Kind::Output => add(
                cell.name,
                &["inout wire PAD", "input wire A"],
                "    assign PAD = A;\n",
            ),
            Kind::InOut => add(
                cell.name,
                &[
                    "inout wire PAD",
                    "input wire A",
                    "input wire OE",
                    "output wire Y",
                ],
                "    assign PAD = OE ? A : 1'bz;\n    assign Y = PAD;\n",
            ),
            Kind::Analog => add(cell.name, &["inout wire PAD", "inout wire CORE"], ""),
            Kind::Supply(_) | Kind::Passive => add(cell.name, &[], ""),
        }
    }
    if ring.corner == library.corner {
        add(library.corner, &[], "");
    }
    text + "`endif\n"
}
