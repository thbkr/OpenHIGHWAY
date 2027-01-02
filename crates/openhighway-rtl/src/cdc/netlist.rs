//! Reads a design from the JSON netlist of Yosys, as it is before its logic is mapped to cells.

use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};

use super::graph::{Bits, Edge, Graph, Id, Kind, Location, Net, Node};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(from = "RawBit")]
struct Bit(Option<u64>);

#[derive(Deserialize)]
#[serde(untagged)]
enum RawBit {
    Net(u64),
    Constant(serde::de::IgnoredAny),
}

impl From<RawBit> for Bit {
    fn from(bit: RawBit) -> Self {
        match bit {
            RawBit::Net(net) => Self(Some(net)),
            RawBit::Constant(_) => Self(None),
        }
    }
}

/// How a cell uses the bits of an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Bit by bit, without change.
    Wire,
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
}

impl<'m, 'n> Reader<'m, 'n> {
    fn new(module: &'m Module<'n>) -> Self {
        let mut names: HashMap<u64, Vec<(&str, u32)>> = HashMap::new();
        for (name, net) in module.netnames.iter().filter(|(_, net)| net.hide_name == 0) {
            for (at, bit) in (0..).zip(&net.bits) {
                if let Some(bit) = bit.0 {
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
        for (id, cell, part) in parts {
            self.connect(id, cell, part);
        }
        Graph::new(self.nodes)
    }

    fn add(&mut self, name: String, kind: Kind, bits: &[Bit]) -> Id {
        let id = self.nodes.len();
        let width = u32::try_from(bits.len()).ok();
        self.nodes.push(Node::new(name, kind, width));
        for (at, bit) in (0..).zip(bits) {
            if let Some(bit) = bit.0 {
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
            let id = self.add(self.register_name(name, bits), Kind::Register, bits);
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
            let id = self.add(self.register_name("", bits), kind, bits);
            let part = Part::MemoryRead {
                memory,
                port,
                is_clocked,
            };
            parts.push((id, cell, part));
        }
    }

    /// The name that the sources give to some bits. Cells have made up names, but these begin with the
    /// instance that they come from.
    fn register_name(&self, cell: &str, bits: &[Bit]) -> String {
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
        let first = bits.iter().find_map(|bit| bit.0);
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
            return cell;
        };
        match (bits.len(), width) {
            (count, width) if count == width => name.into(),
            (1, _) => format!("{name}[{start}]"),
            (count, _) => format!("{name}[{}:{start}]", start + count - 1),
        }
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
                for (pin, bits) in &cell.connections {
                    if !cell.is_output(pin) {
                        self.read(bits, cell.use_of(pin), &mut edges);
                    }
                }
                self.nodes[id].is_gray = cell.is_gray();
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
        let (id, at) = self.drivers.get(&bits.first()?.0?)?;
        let bits = Some(Bits::new(*at, 1));
        Some(Net { id: *id, bits })
    }

    /// Adds an edge for all bits in a row that come from the same node.
    fn read(&self, bits: &[Bit], used: Use, edges: &mut Vec<Edge>) {
        let mut runs: Vec<(Id, Bits, u32)> = Vec::new();
        for (at, bit) in (0..).zip(bits) {
            let Some((id, start)) = bit.0.and_then(|bit| self.drivers.get(&bit)) else {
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
        edges.extend(runs.into_iter().map(|(id, bits, at)| Edge {
            from: Net {
                id,
                bits: Some(bits),
            },
            at: [Use::Wire, Use::Bitwise].contains(&used).then_some(at),
            is_logic: [Use::Bitwise, Use::Logic].contains(&used),
            is_control: used == Use::Control,
        }));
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
            ("mux" | "nmux" | "tribuf" | "bwmux", "A" | "B") => Use::Wire,
            ("pmux", "A") => Use::Wire,
            ("pmux" | "bmux", _) | ("shiftx" | "shift", "A") => Use::Selected,
            ("shiftx" | "shift", _) => Use::Control,
            ("not" | "pos" | "buf" | "buf_if", "A") => Use::Wire,
            ("dlatch" | "adlatch" | "dlatchsr", "D") => Use::Wire,
            ("dlatch" | "adlatch" | "dlatchsr", _) => Use::Control,
            ("and" | "or" | "xor" | "xnor" | "bwmux", _) => Use::Bitwise,
            _ => Use::Logic,
        }
    }

    /// `x ^ (x >> 1)`
    fn is_gray(&self) -> bool {
        let (a, b) = (self.pins("A"), self.pins("B"));
        let is_shifted = |shifted: &[Bit], plain: &[Bit]| {
            let next = plain.get(1..).unwrap_or_default();
            !next.is_empty() && shifted.get(..next.len()) == Some(next)
        };
        self.kind == "$xor" && (is_shifted(a, b) || is_shifted(b, a))
    }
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
