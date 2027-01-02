//! Reads a design from the JSON netlist of Yosys, as it is before its logic is mapped to cells.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::graph::{Bits, Bus, Edge, Function, Graph, Id, Kind, Location, Net, Node};

#[derive(Debug, Deserialize)]
struct Netlist<'n> {
    #[serde(borrow)]
    modules: HashMap<&'n str, Module<'n>>,
}

#[derive(Debug, Deserialize)]
struct Module<'n> {
    #[serde(default)]
    attributes: Attributes,
    #[serde(default, borrow)]
    ports: HashMap<&'n str, Port>,
    // Names may have escaped backslashes.
    #[serde(default, borrow)]
    cells: HashMap<String, Cell<'n>>,
    #[serde(default)]
    netnames: HashMap<String, NetName>,
}

type Attributes = HashMap<String, serde_json::Value>;

#[derive(Debug, Deserialize)]
struct Port {
    direction: String,
    bits: Vec<Bit>,
}

#[derive(Debug, Deserialize)]
struct Cell<'n> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    parameters: Attributes,
    #[serde(default)]
    attributes: Attributes,
    #[serde(default)]
    port_directions: HashMap<String, String>,
    #[serde(default, borrow)]
    connections: HashMap<&'n str, Vec<Bit>>,
}

#[derive(Debug, Deserialize)]
struct NetName {
    #[serde(default)]
    hide_name: u8,
    bits: Vec<Bit>,
    #[serde(default)]
    attributes: Attributes,
}

/// Number of a net, or a constant such as `"x"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(untagged)]
enum Bit {
    Net(u64),
    Constant(char),
}

impl Bit {
    fn net(self) -> Option<u64> {
        match self {
            Self::Net(net) => Some(net),
            Self::Constant(_) => None,
        }
    }
}

/// How a cell uses the bits of an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Bit by bit, without change.
    Wire,
    /// Bit by bit, with the opposite value.
    Inverter,
    /// Bit by bit, together with others.
    Bitwise,
    /// Every bit of the result depends on all of them.
    Logic,
    /// Data of which some bits are chosen.
    Selected,
    Control,
}

/// The module `top`, or the one that Yosys took for the top one.
fn top_module<'a, 'n>(netlist: &'a Netlist<'n>, top: &str) -> Option<&'a Module<'n>> {
    netlist.modules.get(top).or_else(|| {
        let mut modules = netlist.modules.values();
        modules.find(|module| is_set(module.attributes.get("top")))
    })
}

/// Reads the module `top`. None if this is no such netlist, or if it has not been flattened.
pub(super) fn read(text: &str, top: &str) -> Option<Graph> {
    let netlist: Netlist = serde_json::from_str(text).ok()?;
    let module = top_module(&netlist, top)?;
    // Library cells are boxes. Everything else has registers of its own.
    let is_part = |cell: &Cell| {
        let module = netlist.modules.get(cell.kind.as_str());
        module.is_some_and(|module| {
            let boxes = ["blackbox", "whitebox", "abc9_box", "liberty_cell"];
            !boxes
                .iter()
                .any(|name| is_set(module.attributes.get(*name)))
        })
    };
    if module.cells.values().any(is_part) {
        return None;
    }
    Some(Reader::new(module).graph())
}

/// The files that the module `top` was made of, as far as its cells and signals tell. Empty if it cannot be read.
pub(super) fn source_files(text: &str, top: &str) -> BTreeSet<String> {
    let Ok(netlist) = serde_json::from_str::<Netlist>(text) else {
        return BTreeSet::new();
    };
    let Some(module) = top_module(&netlist, top) else {
        return BTreeSet::new();
    };
    let cells = module.cells.values().map(|cell| &cell.attributes);
    let signals = module.netnames.values().map(|net| &net.attributes);
    let all = cells.chain(signals).chain([&module.attributes]);
    let places = all.filter_map(|attributes| attributes.get("src")?.as_str());
    let places = places.flat_map(|places| places.split('|'));
    let files = places.filter_map(|place| Some(place.rsplit_once(':')?.0.replace('\\', "/")));
    files.collect()
}

/// Numbers are written as text in binary.
fn number(value: Option<&serde_json::Value>) -> Option<u64> {
    match value? {
        serde_json::Value::String(text) => u64::from_str_radix(text, 2).ok(),
        value => value.as_u64(),
    }
}

fn is_set(value: Option<&serde_json::Value>) -> bool {
    number(value).is_some_and(|number| number != 0)
}

/// The part of a cell that a node stands for.
#[derive(Debug, Clone, Copy)]
enum Part {
    Register,
    Logic,
    /// Reading a memory without a clock is logic, and with one it is a register.
    MemoryRead {
        memory: Id,
        port: usize,
        is_clocked: bool,
    },
    MemoryWrite,
}

struct Reader<'m, 'n> {
    module: &'m Module<'n>,
    nodes: Vec<Node>,
    /// The node that sets a net, and which of its bits.
    drivers: HashMap<u64, (Id, u32)>,
    /// Names of nets that are not hidden, with the position of the net in each.
    names: HashMap<u64, Vec<(&'m str, u32)>>,
    /// Memories by name. Several cells read and write them.
    memories: HashMap<String, Id>,
    /// Registers with a single bit that the sources may not know.
    gates: HashSet<Id>,
    /// The first of all cells that do the same with the same nets.
    twins: HashMap<Logic<'m>, &'m Cell<'n>>,
}

/// Kind, inputs and parameters of a cell.
type Logic<'m> = (&'m str, Vec<(&'m str, &'m [Bit])>, String);

impl<'m, 'n> Reader<'m, 'n> {
    fn new(module: &'m Module<'n>) -> Self {
        let mut names: HashMap<u64, Vec<(&str, u32)>> = HashMap::new();
        for (name, net) in module.netnames.iter().filter(|(_, net)| net.hide_name == 0) {
            for (at, bit) in (0..).zip(&net.bits) {
                if let Some(bit) = bit.net() {
                    names.entry(bit).or_default().push((name, at));
                }
            }
        }
        Self {
            module,
            nodes: vec![],
            drivers: HashMap::new(),
            names,
            memories: HashMap::new(),
            gates: HashSet::new(),
            twins: HashMap::new(),
        }
    }

    fn graph(mut self) -> Graph {
        let mut ports: Vec<_> = self.module.ports.iter().collect();
        ports.sort_by_key(|(name, _)| **name);
        for (name, port) in ports {
            if port.direction != "output" {
                self.add(name.to_string(), Kind::Input, &port.bits);
            }
        }
        // Everything has to be there before the inputs are connected.
        let mut cells: Vec<_> = self.module.cells.iter().collect();
        cells.sort_by_key(|(name, _)| *name);
        let mut parts = Vec::new();
        for (name, cell) in cells {
            let count = parts.len();
            self.add_cell(name, cell, &mut parts);
            for (id, _, _) in &parts[count..] {
                self.nodes[*id].location = location(cell);
            }
        }
        self.find_buses();
        for (id, cell, part) in parts {
            self.connect(id, cell, part);
        }
        Graph::new(self.nodes)
    }

    /// Finds the signals with bits of several nodes.
    fn find_buses(&mut self) {
        let mut nets: Vec<_> = self.module.netnames.iter().collect();
        nets.sort_by_key(|(name, _)| *name);
        for (name, net) in nets {
            let runs = self.runs(&net.bits);
            if let ([(id, bits, _)], Some((name, at))) = (&runs[..], split_name(name, net)) {
                let bus = Bus {
                    name: name.into(),
                    start: at.saturating_sub(bits.start),
                    width: None,
                    is_register: self.gates.contains(id) && net.hide_name == 0,
                };
                self.nodes[*id].buses.push(bus);
                continue;
            }
            if runs.iter().all(|(id, ..)| *id == runs[0].0) {
                continue;
            }
            let name: Rc<str> = name.as_str().into();
            for (id, bits, at) in runs {
                // Synthesis splits registers into bits, and nothing tells which ones were together.
                let is_register = self.gates.contains(&id) && net.hide_name == 0;
                let known = self.nodes[id].buses.iter().any(|bus| bus.name == name);
                let Some(start) = at.checked_sub(bits.start).filter(|_| !known) else {
                    continue;
                };
                self.nodes[id].buses.push(Bus {
                    name: name.clone(),
                    start,
                    width: u32::try_from(net.bits.len()).ok(),
                    is_register,
                });
            }
        }
    }

    fn add(&mut self, name: String, kind: Kind, bits: &[Bit]) -> Id {
        let id = self.nodes.len();
        let width = u32::try_from(bits.len()).ok();
        self.nodes.push(Node::new(name, kind, width));
        for (at, bit) in (0..).zip(bits) {
            if let Some(bit) = bit.net() {
                self.drivers.insert(bit, (id, at));
            }
        }
        id
    }

    fn add_cell(
        &mut self,
        name: &str,
        cell: &'m Cell<'n>,
        parts: &mut Vec<(Id, &'m Cell<'n>, Part)>,
    ) {
        let kind = cell.kind.as_str();
        if kind.starts_with("$mem") {
            self.add_memory(cell, parts);
            return;
        }
        if is_register(kind) {
            let bits = cell.pins("Q");
            let id = self.add_register(name, Kind::Register, bits);
            self.gates.extend(cell.is_gate().then_some(id));
            parts.push((id, cell, Part::Register));
            return;
        }
        let word = kind.to_ascii_lowercase();
        let is_synchronizer = !kind.starts_with('$')
            && ["sync", "cdc", "fifo"]
                .iter()
                .any(|part| word.contains(part));
        let node_kind = if is_synchronizer {
            Kind::Synchronized
        } else {
            Kind::Wire
        };
        // `(a + b) ^ ((a + b) >> 1)` has the same sum twice.
        if kind.starts_with('$') && !cell.is_gate() {
            let twin = self.twins.entry(cell.logic()).or_insert(cell);
            if !std::ptr::eq(*twin, cell) {
                for (own, other) in cell.pins("Y").iter().zip(twin.pins("Y")) {
                    let driver = other.net().and_then(|net| self.drivers.get(&net)).copied();
                    if let (Some(net), Some(driver)) = (own.net(), driver) {
                        self.drivers.insert(net, driver);
                    }
                }
                return;
            }
        }
        // Prints, assertions and the like have none.
        for (pin, bits) in &cell.connections {
            if cell.is_output(pin) {
                let id = self.add(name.into(), node_kind, bits);
                parts.push((id, cell, Part::Logic));
            }
        }
    }

    fn add_memory(&mut self, cell: &'m Cell<'n>, parts: &mut Vec<(Id, &'m Cell<'n>, Part)>) {
        if cell.kind.starts_with("$meminit") {
            return;
        }
        let name = cell.parameters.get("MEMID").and_then(|name| name.as_str());
        let name = name
            .unwrap_or("memory")
            .trim_start_matches('\\')
            .to_string();
        let memory = match self.memories.get(&name) {
            Some(id) => *id,
            None => {
                let id = self.add(name.clone(), Kind::Memory, &[]);
                self.nodes[id].width = None;
                self.nodes[id].word = cell.size("WIDTH").and_then(|w| u32::try_from(w).ok());
                self.memories.insert(name.clone(), id);
                id
            }
        };
        if !cell.kind.starts_with("$memrd") {
            parts.push((memory, cell, Part::MemoryWrite));
        }
        if cell.kind.starts_with("$memwr") {
            return;
        }
        let word = cell.size("WIDTH").unwrap_or(1).max(1);
        let clocked = cell.parameters.get(cell.read("CLK_ENABLE").as_str());
        let clocked = clocked.and_then(|v| v.as_str()).unwrap_or_default();
        for (port, bits) in cell.pins(&cell.read("DATA")).chunks(word).enumerate() {
            // The first port is on the right.
            let is_clocked = clocked.bytes().rev().nth(port) == Some(b'1');
            let kind = if is_clocked {
                Kind::Register
            } else {
                Kind::Wire
            };
            let id = self.add_register("", kind, bits);
            let part = Part::MemoryRead {
                memory,
                port,
                is_clocked,
            };
            parts.push((id, cell, part));
        }
    }

    fn add_register(&mut self, cell: &str, kind: Kind, bits: &[Bit]) -> Id {
        let (name, bus) = self.register_name(cell, bits);
        let id = self.add(name, kind, bits);
        self.nodes[id].buses.extend(bus);
        id
    }

    /// The name that the sources give to some bits, and the signal that they belong to. Cells have made up names, but
    /// these begin with the instance that they come from.
    fn register_name(&self, cell: &str, bits: &[Bit]) -> (String, Option<Bus>) {
        let mut cell = cell
            .strip_prefix("$flatten")
            .unwrap_or(cell)
            .replace('\\', "");
        // The slang frontend names its cells after the register: `u_fifo.$driver$rptr`.
        let own = cell
            .split_once("$driver$")
            .map(|(scope, name)| format!("{scope}{name}"));
        let scope = match own {
            Some(name) => {
                cell = name;
                cell.rsplit_once('.').map_or("", |(scope, _)| scope)
            }
            None => cell.split_once(".$").map_or("", |(scope, _)| scope),
        };
        let first = bits.iter().find_map(|bit| bit.net());
        let names = first
            .and_then(|bit| self.names.get(&bit))
            .into_iter()
            .flatten();
        let ranked = names.filter_map(|(name, at)| {
            let net = &self.module.netnames[*name];
            let start = *at as usize;
            let is_same = net.bits.get(start..start + bits.len()) == Some(bits);
            let is_own = name.rsplit_once('.').map_or("", |(scope, _)| scope) == scope;
            let rank = (*name != cell, !is_own, net.bits.len(), name.len(), *name);
            is_same.then_some((rank, start, net.bits.len()))
        });
        let Some(((.., name), start, width)) = ranked.min() else {
            return (cell, None);
        };
        let bus = Bus {
            name: name.into(),
            start: u32::try_from(start).unwrap_or(0),
            width: u32::try_from(width).ok(),
            is_register: true,
        };
        let name = match (bits.len(), width) {
            (count, width) if count == width => name.into(),
            (1, _) => format!("{name}[{start}]"),
            (count, _) => format!("{name}[{}:{start}]", start + count - 1),
        };
        (name, Some(bus))
    }

    fn connect(&mut self, id: Id, cell: &Cell, part: Part) {
        let mut edges = Vec::new();
        match part {
            Part::Register => {
                // Gates have one letter for each: C, D, E, R, S, L.
                let is_gate = cell.kind.starts_with("$_");
                let is_synchronous = cell.kind.contains("sdff") || cell.kind.starts_with("$_SDFF");
                self.read(cell.pins("D"), Use::Wire, &mut edges);
                self.read(cell.pins("AD"), Use::Wire, &mut edges);
                for pin in ["EN", "E", "SRST"] {
                    self.read(cell.pins(pin), Use::Control, &mut edges);
                }
                if is_synchronous {
                    self.read(cell.pins("R"), Use::Control, &mut edges);
                }
                let clock = if is_gate { "C" } else { "CLK" };
                self.nodes[id].clock = self.net(cell.pins(clock));
                let mut resets = vec!["ARST", "ALOAD", "SET", "CLR", "L", "S"];
                resets.extend((!is_synchronous).then_some("R"));
                let resets = resets
                    .into_iter()
                    .filter_map(|pin| self.net(cell.pins(pin)));
                self.nodes[id].resets = resets.collect();
            }
            Part::Logic => {
                let width = self.nodes[id].width.map_or(0, |width| width as usize);
                let shifted = cell.shifted();
                if let Some(bits) = shifted {
                    self.read(bits, Use::Wire, &mut edges);
                }
                let inputs = cell
                    .connections
                    .iter()
                    .filter(|(pin, _)| !cell.is_output(pin));
                for (pin, bits) in inputs.filter(|_| shifted.is_none()) {
                    let used = cell.use_of(pin);
                    let is_list = ["$pmux", "$bmux"].contains(&cell.kind.as_str());
                    match is_list && used == Use::Wire && width > 0 {
                        // One value after the other.
                        true => bits
                            .chunks(width)
                            .for_each(|bits| self.read(bits, used, &mut edges)),
                        false => self.read(bits, used, &mut edges),
                    }
                }
                self.nodes[id].function = cell.function();
            }
            Part::MemoryRead {
                memory,
                port,
                is_clocked,
            } => {
                let bits = None;
                edges.push(Edge::wire(Net { id: memory, bits }, None));
                let width = cell.size("ABITS").unwrap_or(1).max(1);
                let pin = cell.read("ADDR");
                let address = cell.pins(&pin).chunks(width).nth(port);
                self.read(address.unwrap_or_default(), Use::Control, &mut edges);
                let enable = cell.pins(&cell.read("EN")).get(port).copied();
                self.read(enable.as_slice(), Use::Control, &mut edges);
                let clock = cell.pins(&cell.read("CLK")).get(port).copied();
                if is_clocked {
                    self.nodes[id].clock = self.net(clock.as_slice());
                }
            }
            Part::MemoryWrite => {
                let is_write = cell.kind.starts_with("$memwr");
                let pin = |name: &str| match is_write {
                    true => name.to_string(),
                    false => format!("WR_{name}"),
                };
                self.read(cell.pins(&pin("DATA")), Use::Selected, &mut edges);
                self.read(cell.pins(&pin("ADDR")), Use::Control, &mut edges);
                self.read(cell.pins(&pin("EN")), Use::Control, &mut edges);
                let clock = cell.pins(&pin("CLK")).first().copied();
                let clock = self.net(clock.as_slice());
                self.nodes[id].clock = self.nodes[id].clock.or(clock);
            }
        }
        self.nodes[id].inputs.extend(edges);
    }

    /// The driver of the first bit.
    fn net(&self, bits: &[Bit]) -> Option<Net> {
        let (id, at) = self.drivers.get(&bits.first()?.net()?)?;
        let bits = Some(Bits::new(*at, 1));
        Some(Net { id: *id, bits })
    }

    /// Adds an edge for all bits in a row that come from the same node.
    fn read(&self, bits: &[Bit], used: Use, edges: &mut Vec<Edge>) {
        edges.extend(self.runs(bits).into_iter().map(|(id, bits, at)| {
            Edge {
                from: Net {
                    id,
                    bits: Some(bits),
                },
                at: [Use::Wire, Use::Inverter, Use::Bitwise]
                    .contains(&used)
                    .then_some(at),
                is_logic: [Use::Bitwise, Use::Logic].contains(&used),
                is_control: used == Use::Control,
                is_inverted: used == Use::Inverter,
            }
        }));
    }

    /// Bits in a row that come from the same node, and where they begin among all of them.
    fn runs(&self, bits: &[Bit]) -> Vec<(Id, Bits, u32)> {
        let mut runs: Vec<(Id, Bits, u32)> = Vec::new();
        for (at, bit) in (0..).zip(bits) {
            let Some((id, start)) = bit.net().and_then(|bit| self.drivers.get(&bit)) else {
                continue;
            };
            match runs.last_mut() {
                Some((last, bits, first))
                    if last == id && bits.end() == *start && *first + bits.count == at =>
                {
                    bits.count += 1;
                }
                _ => runs.push((*id, Bits::new(*start, 1), at)),
            }
        }
        runs
    }
}

impl Cell<'_> {
    fn pins(&self, name: &str) -> &[Bit] {
        self.connections.get(name).map_or(&[], Vec::as_slice)
    }

    fn is_output(&self, pin: &str) -> bool {
        match self.port_directions.get(pin) {
            Some(direction) => direction == "output",
            None => ["Y", "Q", "X", "CO"].contains(&pin),
        }
    }

    fn size(&self, name: &str) -> Option<usize> {
        usize::try_from(number(self.parameters.get(name))?).ok()
    }

    /// Name of a pin or parameter for reading a memory. `$mem` cells also write.
    fn read(&self, name: &str) -> String {
        match self.kind.starts_with("$memrd") {
            true => name.into(),
            false => format!("RD_{name}"),
        }
    }

    fn use_of(&self, pin: &str) -> Use {
        // `$_AND_` and `$and` are the same.
        let kind = self.kind.trim_matches(['$', '_']).to_ascii_lowercase();
        match (kind.as_str(), pin) {
            ("mux" | "pmux" | "bmux" | "nmux" | "tribuf", "S" | "EN") => Use::Control,
            ("mux" | "pmux" | "bmux" | "tribuf" | "bwmux", "A" | "B") => Use::Wire,
            ("nmux" | "not", "A" | "B") => Use::Inverter,
            ("shiftx" | "shift", "A") => Use::Selected,
            ("shiftx" | "shift", _) => Use::Control,
            ("pos" | "buf" | "buf_if", "A") => Use::Wire,
            ("dlatch" | "adlatch" | "dlatchsr", "D") => Use::Wire,
            ("dlatch" | "adlatch" | "dlatchsr", _) => Use::Control,
            ("and" | "or" | "xor" | "xnor" | "bwmux", _) => Use::Bitwise,
            _ => Use::Logic,
        }
    }

    /// `$_DFF_P_` and the like have a single bit.
    fn is_gate(&self) -> bool {
        self.kind.starts_with("$_")
    }

    /// Everything that the value of its output depends on.
    fn logic(&self) -> Logic<'_> {
        let inputs = self
            .connections
            .iter()
            .filter(|(pin, _)| !self.is_output(pin));
        let mut inputs: Vec<(&str, &[Bit])> = inputs.map(|(pin, bits)| (*pin, &bits[..])).collect();
        inputs.sort_unstable();
        let parameters: BTreeMap<_, _> = self.parameters.iter().collect();
        let parameters = serde_json::to_string(&parameters).unwrap_or_default();
        (&self.kind, inputs, parameters)
    }

    fn function(&self) -> Function {
        let is_xor = ["$xor", "$xnor", "$_XOR_", "$_XNOR_"].contains(&self.kind.as_str());
        // The sign of a shorter number is repeated in the bits above it.
        let (a, b) = (self.pins("A").len(), self.pins("B").len());
        let has_sign = is_set(self.parameters.get("A_SIGNED")) && a != b;
        match is_xor && !has_sign {
            true => Function::Xor,
            false => Function::Other,
        }
    }

    /// The bits that are left of a number after it was shifted to the right by a constant.
    fn shifted(&self) -> Option<&[Bit]> {
        if !["$shr", "$sshr"].contains(&self.kind.as_str())
            || is_set(self.parameters.get("A_SIGNED"))
        {
            return None;
        }
        let mut count = 0usize;
        for bit in self.pins("B").iter().rev() {
            let Bit::Constant(digit) = bit else {
                return None;
            };
            let digit = usize::try_from(digit.to_digit(2)?).ok()?;
            count = count.checked_mul(2)?.checked_add(digit)?;
        }
        let rest = self.pins("A").get(count..).unwrap_or_default();
        rest.get(..self.pins("Y").len()).or(Some(rest))
    }
}

/// Synthesis may split signals into nets like `name[3]`, which has the third bit of `name`.
fn split_name<'s>(name: &'s str, net: &NetName) -> Option<(&'s str, u32)> {
    let (name, at) = name.strip_suffix(']')?.rsplit_once('[')?;
    let at = at.parse().ok()?;
    (net.bits.len() == 1).then_some((name, at))
}

/// `$dff`, `$aldffe`, `$_SDFF_PP0_` and the like. Latches let their value through, like logic.
fn is_register(kind: &str) -> bool {
    kind.strip_prefix('$')
        .is_some_and(|kind| kind.to_ascii_lowercase().contains("dff"))
}

/// The attribute may name several places. The first one is `rtl/a.sv:16.3` or `rtl/a.sv:16.3-18.6`.
fn location(cell: &Cell) -> Option<Location> {
    let source = cell.attributes.get("src")?.as_str()?;
    let (path, position) = source.split('|').next()?.rsplit_once(':')?;
    let line = position.split(['.', '-']).next()?;
    Some(Location {
        path: path.into(),
        line: line.parse().ok(),
    })
}
