//! Finds out which cells are connected, and in which direction.

use openhighway_core::{GateSymbolKind, ModuleSchematicEdge};
use std::collections::{BTreeSet, HashMap, VecDeque};

use super::verilog::{Contents, Direction};
use crate::gate_symbol;
use crate::gates::is_standard_cell;

/// Outputs of standard cells.
const OUTPUTS: [&str; 20] = [
    "Y", "X", "Q", "QN", "Q_N", "ZN", "Z", "CO", "COUT", "SUM", "O", "OUT", "LO", "HI", "L_LO",
    "L_HI", "H", "L", "GCLK", "GCK",
];
/// Only of adders. Multiplexers have a select input `S`, and flip-flops may have a set input `SN`.
const ADDER_OUTPUTS: [&str; 4] = ["S", "SN", "CON", "COUT_N"];
const SUPPLIES: [&str; 14] = [
    "VPWR",
    "VGND",
    "VPB",
    "VNB",
    "VDD",
    "VSS",
    "VNW",
    "VPW",
    "VDDPE",
    "VDDCE",
    "VSSE",
    "VCCD1",
    "VSSD1",
    "VDDARRAY!",
];
/// Nets with more loads, such as clocks and resets, connect cells that have nothing to do with each other.
const MAX_LOADS: usize = 16;

pub(super) struct Graph<'a> {
    /// Ports first.
    pub(super) nodes: Vec<Node<'a>>,
    nets: Vec<Net>,
    /// Places in the source code by the name of the wire.
    pub(super) sources: &'a HashMap<&'a str, &'a str>,
}

pub(super) struct Node<'a> {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) kind: NodeKind<'a>,
    /// Position among the cells of the module.
    pub(super) cell: Option<usize>,
    /// Without the supplies.
    pub(super) pins: Vec<Pin<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum NodeKind<'a> {
    Input,
    Output,
    Cell(&'a str),
}

pub(super) struct Pin<'a> {
    pub(super) name: &'a str,
    is_driver: bool,
    /// Whether it is certain which way the signal goes.
    is_known: bool,
    /// One for each bit.
    nets: Vec<usize>,
}

#[derive(Default)]
struct Net {
    name: String,
    /// Nodes and the positions of their pins.
    drivers: Vec<(usize, usize)>,
    loads: Vec<(usize, usize)>,
}

/// Wires by their name. Those that `assign` connects are the same.
#[derive(Default)]
struct Wires {
    names: Vec<String>,
    by_name: HashMap<String, usize>,
    same_as: Vec<usize>,
}

impl Wires {
    fn id(&mut self, name: String) -> usize {
        if let Some(id) = self.by_name.get(&name) {
            return *id;
        }
        let id = self.names.len();
        self.by_name.insert(name.clone(), id);
        self.names.push(name);
        self.same_as.push(id);
        id
    }

    fn root(&mut self, mut id: usize) -> usize {
        while self.same_as[id] != id {
            self.same_as[id] = self.same_as[self.same_as[id]];
            id = self.same_as[id];
        }
        id
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.same_as[a] = b;
    }
}

impl<'a> Graph<'a> {
    /// `ports_of` gives the ports of a cell that is a module of the netlist.
    pub(super) fn new(
        contents: &'a Contents<'a>,
        ports_of: impl Fn(&str) -> Option<&'a [(&'a str, Direction)]>,
    ) -> Self {
        let mut wires = Wires::default();
        for (target, value) in &contents.assigns {
            // Aligned to the right, like numbers.
            let target = contents.bits(target).into_iter().rev();
            let value = contents.bits(value).into_iter().rev();
            for pair in target.zip(value) {
                if let (Some(target), Some(value)) = pair {
                    let (target, value) = (wires.id(target), wires.id(value));
                    wires.join(target, value);
                }
            }
        }
        let mut nodes = Vec::new();
        for (name, direction) in contents.ports.iter().filter(|(name, _)| !is_supply(name)) {
            let bits = contents.bits(&[super::verilog::Part::Whole(name)]);
            let nets = bits.into_iter().flatten().map(|bit| wires.id(bit));
            nodes.push(Node {
                id: format!("port:{name}"),
                name: name.to_string(),
                kind: match direction {
                    Direction::Output => NodeKind::Output,
                    _ => NodeKind::Input,
                },
                cell: None,
                pins: vec![Pin {
                    name,
                    is_driver: *direction != Direction::Output,
                    is_known: *direction != Direction::Inout,
                    nets: nets.collect(),
                }],
            });
        }
        for (index, cell) in contents.cells.iter().enumerate() {
            let ports = ports_of(cell.kind);
            let (symbol, is_standard) = (gate_symbol(cell.kind), is_standard_cell(cell.kind));
            let pins = cell.pins.iter().filter(|(name, _)| !is_supply(name));
            let pins = pins.map(|(name, value)| {
                let port = ports.and_then(|p| p.iter().find(|(port, _)| port == name));
                let (is_driver, is_known) = match port {
                    Some((_, direction)) => (
                        *direction == Direction::Output,
                        *direction != Direction::Inout,
                    ),
                    None => output_of(name, symbol, is_standard),
                };
                let bits = contents.bits(value).into_iter().flatten();
                Pin {
                    name,
                    is_driver,
                    is_known,
                    nets: bits.map(|bit| wires.id(bit)).collect(),
                }
            });
            nodes.push(Node {
                id: cell.name.into(),
                name: cell.name.into(),
                kind: NodeKind::Cell(cell.kind),
                cell: Some(index),
                pins: pins.collect(),
            });
        }
        Self::connect(nodes, wires, &contents.sources)
    }

    fn connect(
        mut nodes: Vec<Node<'a>>,
        mut wires: Wires,
        sources: &'a HashMap<&'a str, &'a str>,
    ) -> Self {
        // Of several names, the one that says the most.
        let mut nets: Vec<Net> = (0..wires.names.len()).map(|_| Net::default()).collect();
        for id in 0..wires.names.len() {
            let root = wires.root(id);
            let (name, known) = (&wires.names[id], &nets[root].name);
            let quality = |name: &str| (!is_generated(name), std::cmp::Reverse(name.len()));
            if known.is_empty() || quality(name) > quality(known) {
                nets[root].name = name.clone();
            }
        }
        for (index, node) in nodes.iter_mut().enumerate() {
            for (position, pin) in node.pins.iter_mut().enumerate() {
                for net in &mut pin.nets {
                    *net = wires.root(*net);
                    let net = &mut nets[*net];
                    match pin.is_driver {
                        true => net.drivers.push((index, position)),
                        false => net.loads.push((index, position)),
                    }
                }
            }
        }
        // A port for both directions is an output if something drives it. And where nothing seems to drive a net, it
        // has to be the only pin that may do so.
        let is_open = |nodes: &[Node], (node, pin): (usize, usize)| {
            let pin: &Pin = &nodes[node].pins[pin];
            !pin.is_known
        };
        for net in &mut nets {
            let is_port = |(node, _): &(usize, usize)| nodes[*node].cell.is_none();
            if net.drivers.len() > 1
                && let Some(at) = net
                    .drivers
                    .iter()
                    .position(|driver| is_port(driver) && is_open(&nodes, *driver))
            {
                let port = net.drivers.remove(at);
                net.loads.push(port);
            }
            if net.drivers.is_empty() {
                let mut open = (0..net.loads.len()).filter(|i| is_open(&nodes, net.loads[*i]));
                if let Some(at) = open.next()
                    && open.next().is_none()
                {
                    let driver = net.loads.remove(at);
                    net.drivers.push(driver);
                }
            }
        }
        for (index, node) in nodes.iter_mut().enumerate() {
            let drives = |net: &usize| nets[*net].drivers.iter().any(|(node, _)| *node == index);
            if node.kind == NodeKind::Input && !node.pins.iter().flat_map(|p| &p.nets).any(drives) {
                let is_open = node.pins.iter().any(|pin| !pin.is_known);
                if is_open {
                    node.kind = NodeKind::Output;
                }
            }
        }
        Self {
            nodes,
            nets,
            sources,
        }
    }

    /// A cell or port by its name.
    pub(super) fn find(&self, name: &str) -> Option<usize> {
        let same = |known: &str| known == name || known.replace('\\', "") == name;
        let cell = self.nodes.iter().rposition(|node| same(&node.name));
        cell.or_else(|| self.nodes.iter().position(|node| same(&node.id)))
    }

    /// The name of what a cell drives.
    pub(super) fn driven_net(&self, index: usize) -> Option<&str> {
        let pins = self.nodes[index].pins.iter().enumerate();
        let nets = pins.flat_map(|(position, pin)| pin.nets.iter().map(move |n| (position, n)));
        let mut driven = nets
            .filter(|(position, net)| self.nets[**net].drivers.contains(&(index, *position)))
            .map(|(_, net)| self.nets[*net].name.as_str());
        let first = driven.next()?;
        // `Q` may be connected to a wire without a name, but not `Q_N`.
        match is_generated(first) {
            true => driven.find(|name| !is_generated(name)).or(Some(first)),
            false => Some(first),
        }
    }

    /// As many nodes as wanted: those around the focus, or else the ports and what is close to them. In the order of the
    /// netlist.
    pub(super) fn choose(&self, max_nodes: usize, focus: Option<usize>) -> Vec<usize> {
        if self.nodes.len() <= max_nodes {
            return (0..self.nodes.len()).collect();
        }
        let mut chosen = Chosen {
            graph: self,
            nodes: BTreeSet::new(),
            pending: VecDeque::new(),
            max_nodes,
        };
        if let Some(focus) = focus {
            chosen.add(focus);
            chosen.spread();
            // Even more loads of a clock buffer, if it was asked for.
            let pins = self.nodes[focus].pins.iter().flat_map(|pin| &pin.nets);
            let nets = pins.map(|net| &self.nets[*net]);
            let driven = nets.filter(|net| net.drivers.iter().any(|(node, _)| *node == focus));
            let loads = driven.flat_map(|net| &net.loads);
            loads.for_each(|(node, _)| chosen.add(*node));
            chosen.spread();
            return chosen.nodes.into_iter().collect();
        }
        // A wide interface would leave no room for the cells.
        let ports = self.nodes.iter().filter(|node| node.cell.is_none()).count();
        (0..ports.min(max_nodes / 2)).for_each(|port| chosen.add(port));
        chosen.spread();
        let is_register = |index: &usize| match self.nodes[*index].kind {
            NodeKind::Cell(kind) => {
                let symbol = gate_symbol(kind);
                [GateSymbolKind::Dff, GateSymbolKind::Latch].contains(&symbol)
            }
            _ => false,
        };
        // Some parts may only be connected through clocks and resets.
        let cells = ports..self.nodes.len();
        let others = cells.clone().filter(is_register).chain(cells);
        for other in others {
            chosen.add(other);
            chosen.spread();
        }
        chosen.nodes.into_iter().collect()
    }

    /// Nodes that are connected to a node. Of a net with many loads, only the driver.
    fn neighbors(&self, index: usize) -> Vec<usize> {
        let nets = self.nodes[index].pins.iter().flat_map(|pin| &pin.nets);
        let mut neighbors = Vec::new();
        for net in nets.map(|net| &self.nets[*net]) {
            neighbors.extend(net.drivers.iter().map(|(node, _)| *node));
            if net.loads.len() <= MAX_LOADS {
                neighbors.extend(net.loads.iter().map(|(node, _)| *node));
            }
        }
        neighbors
    }

    /// Connections between nodes. Several bits between the same pins are one.
    pub(super) fn edges(&self, nodes: &[usize]) -> Vec<ModuleSchematicEdge> {
        type Ends = [(usize, usize); 2];
        let is_shown = |node: &usize| nodes.binary_search(node).is_ok();
        let mut positions: HashMap<Ends, usize> = HashMap::new();
        let mut edges: Vec<(Ends, String)> = Vec::new();
        for index in nodes {
            for (position, pin) in self.nodes[*index].pins.iter().enumerate() {
                let from = (*index, position);
                for net in pin.nets.iter().map(|net| &self.nets[*net]) {
                    if !net.drivers.contains(&from) {
                        continue;
                    }
                    for to in net.loads.iter().filter(|(node, _)| is_shown(node)) {
                        let ends = [from, *to];
                        match positions.get(&ends) {
                            Some(known) => {
                                let name = &mut edges[*known].1;
                                *name = common_name(name, &net.name);
                            }
                            None => {
                                positions.insert(ends, edges.len());
                                edges.push((ends, net.name.clone()));
                            }
                        }
                    }
                }
            }
        }
        let edges = edges.into_iter().map(|([from, to], net_name)| {
            let end = |(node, pin): (usize, usize)| {
                let node = &self.nodes[node];
                (node.id.clone(), node.pins[pin].name.to_string())
            };
            let ((from_node, from_pin), (to_node, to_pin)) = (end(from), end(to));
            ModuleSchematicEdge {
                from_node,
                from_pin,
                to_node,
                to_pin,
                net_name,
            }
        });
        edges.collect()
    }
}

/// Nodes that are shown, and those of them whose neighbors are not yet looked at.
struct Chosen<'g, 'a> {
    graph: &'g Graph<'a>,
    nodes: BTreeSet<usize>,
    pending: VecDeque<usize>,
    max_nodes: usize,
}

impl Chosen<'_, '_> {
    fn add(&mut self, node: usize) {
        if self.nodes.len() < self.max_nodes && self.nodes.insert(node) {
            self.pending.push_back(node);
        }
    }

    fn spread(&mut self) {
        while let Some(node) = self.pending.pop_front() {
            if self.nodes.len() >= self.max_nodes {
                break;
            }
            for neighbor in self.graph.neighbors(node) {
                self.add(neighbor);
            }
        }
    }
}

/// Whether a pin of a cell without a description is an output, and whether that is certain.
fn output_of(pin: &str, symbol: GateSymbolKind, is_standard: bool) -> (bool, bool) {
    let is_adder = symbol == GateSymbolKind::Adder;
    if OUTPUTS.contains(&pin) || (is_adder && ADDER_OUTPUTS.contains(&pin)) {
        return (true, true);
    }
    if is_standard {
        return (false, true);
    }
    // Memories and other macros: `dout0`, `rd_out`, `A_DOUT`, `rdata_o`, `DO`
    let pin = pin.to_ascii_lowercase();
    let is_output = ["out", "rdata", "rd_data"]
        .iter()
        .any(|part| pin.contains(part))
        || ["_o", "_q"].iter().any(|end| pin.ends_with(end))
        || ["q", "do"].contains(&pin.trim_end_matches(|c: char| c.is_ascii_digit()));
    (is_output, is_output)
}

fn is_supply(pin: &str) -> bool {
    SUPPLIES
        .iter()
        .any(|supply| pin.eq_ignore_ascii_case(supply))
}

/// Names that tools make up: `_075_`, `net12`
fn is_generated(name: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    name.starts_with('$')
        || name
            .strip_prefix('_')
            .and_then(|n| n.strip_suffix('_'))
            .is_some_and(digits)
        || name.strip_prefix("net").is_some_and(digits)
}

/// `d` for `d[0]` and `d[1]`. Otherwise the first name is as good as the others.
fn common_name(first: &str, second: &str) -> String {
    let bus = |name: &str| {
        name.rsplit_once('[')
            .map_or(name.len(), |(bus, _)| bus.len())
    };
    let (a, b) = (&first[..bus(first)], &second[..bus(second)]);
    if a == b { a.into() } else { first.into() }
}
