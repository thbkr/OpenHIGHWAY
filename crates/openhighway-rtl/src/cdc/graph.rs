//! The registers of a design, and the wires and logic between them. Both readers build one of these,
//! and the rules only know this form.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(super) type Id = usize;

/// Bits of a node in a row. Bit 0 is the rightmost one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Bits {
    pub(super) start: u32,
    pub(super) count: u32,
}

impl Bits {
    pub(super) fn new(start: u32, count: u32) -> Self {
        Self { start, count }
    }

    pub(super) fn end(self) -> u32 {
        self.start.saturating_add(self.count)
    }

    fn common(self, other: Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let count = self.end().min(other.end()).checked_sub(start)?;
        (count > 0).then_some(Self { start, count })
    }
}

/// Unknown bits may be any.
pub(super) fn overlap(a: Option<Bits>, b: Option<Bits>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.common(b).is_some(),
        _ => true,
    }
}

/// Some bits of a node. All if they are not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Net {
    pub(super) id: Id,
    pub(super) bits: Option<Bits>,
}

/// How a node gets bits of another one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Edge {
    pub(super) from: Net,
    /// Where the first of these bits ends up. None if every bit may depend on all of them.
    pub(super) at: Option<u32>,
    /// There is more than a wire or an inverter in between.
    pub(super) is_logic: bool,
    /// Decides which value is taken, like an enable or an address, but is not part of the value.
    pub(super) is_control: bool,
    /// There is an inverter in between.
    pub(super) is_inverted: bool,
}

impl Edge {
    /// If nobody knows how many bits `from` has, `at` is 0 for all of them, and None for a part.
    pub(super) fn wire(from: Net, at: Option<u32>) -> Self {
        Self {
            from,
            at,
            is_logic: false,
            is_control: false,
            is_inverted: false,
        }
    }

    /// Bits that it drives.
    fn target(&self) -> Option<Bits> {
        Some(Bits::new(self.at?, self.from.bits?.count))
    }

    /// Which of the bits it reads end up in `wanted`. The outer None means that there are none.
    fn sources_of(&self, wanted: Option<Bits>) -> Option<Option<Bits>> {
        let (Some(wanted), Some(target), Some(bits)) = (wanted, self.target(), self.from.bits)
        else {
            return Some(self.from.bits);
        };
        let common = wanted.common(target)?;
        let start = bits.start + (common.start - target.start);
        Some(Some(Bits::new(start, common.count)))
    }

    /// Where `read` ends up. The outer None means that it is not read here.
    fn targets_of(&self, read: Option<Bits>) -> Option<Option<Bits>> {
        if !overlap(self.from.bits, read) {
            return None;
        }
        let (Some(read), Some(at), Some(bits)) = (read, self.at, self.from.bits) else {
            return Some(self.target());
        };
        let common = read.common(bits)?;
        Some(Some(Bits::new(
            at + (common.start - bits.start),
            common.count,
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Wires and logic. Without inputs, nothing is known about where the value comes from.
    Wire,
    /// Of the top module.
    Input,
    Register,
    Memory,
    /// Output of a module without code that seems to be a synchronizer.
    Synchronized,
}

/// What some logic computes, as far as it matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Function {
    Other,
    /// Every bit is the exclusive or of those that drive it. A constant one is not among them.
    Xor,
    /// The Gray code `x ^ (x >> 1)` of a single number.
    Gray,
}

/// A signal that has the bits of a node, maybe next to those of others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bus {
    pub(super) name: Rc<str>,
    /// Where the bits of the node begin.
    pub(super) start: u32,
    pub(super) width: Option<u32>,
    /// Whether the other bits may be those of the same register in the sources.
    pub(super) is_register: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Location {
    pub(super) path: String,
    pub(super) line: Option<u32>,
}

#[derive(Debug)]
pub(super) struct Node {
    /// With the path of its instance.
    pub(super) name: String,
    pub(super) kind: Kind,
    pub(super) width: Option<u32>,
    /// Width of one word of a memory.
    pub(super) word: Option<u32>,
    pub(super) inputs: Vec<Edge>,
    /// Of registers and memories.
    pub(super) clock: Option<Net>,
    /// Asynchronous ones.
    pub(super) resets: Vec<Net>,
    pub(super) location: Option<Location>,
    pub(super) function: Function,
    /// Synthesis may split a signal, and so may the sources.
    pub(super) buses: Vec<Bus>,
}

impl Node {
    pub(super) fn new(name: String, kind: Kind, width: Option<u32>) -> Self {
        Self {
            name,
            kind,
            width,
            word: None,
            inputs: vec![],
            clock: None,
            resets: vec![],
            location: None,
            function: Function::Other,
            buses: vec![],
        }
    }

    pub(super) fn is_register(&self) -> bool {
        matches!(self.kind, Kind::Register | Kind::Memory)
    }

    fn is_logic(&self) -> bool {
        self.kind == Kind::Wire && !self.inputs.is_empty()
    }
}

/// What a value depends on, behind all wires and logic.
#[derive(Debug, Clone, Copy)]
pub(super) struct Origin {
    pub(super) from: Net,
    /// Bits of the register that it ends up in. None if it may be any.
    pub(super) to: Option<Bits>,
    pub(super) is_logic: bool,
    pub(super) is_control: bool,
}

/// What becomes of the first flip-flop behind a clock domain crossing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settling {
    /// There is a second one, and nothing else uses the first one.
    Settles,
    /// Logic uses it before the second one.
    UsedEarly,
    Alone,
}

/// Steps while a single value is traced. Only enormous logic needs more.
const MAX_STEPS: usize = 100_000;

/// A set of nodes.
#[derive(Debug, Clone)]
pub(super) struct NodeSet(Vec<bool>);

impl NodeSet {
    pub(super) fn contains(&self, id: Id) -> bool {
        self.0[id]
    }
}

#[derive(Debug, Default)]
pub(super) struct Graph {
    pub(super) nodes: Vec<Node>,
    /// For each node, those that read it, with the index of their input.
    readers: Vec<Vec<(Id, usize)>>,
    /// Whether some value depends on too much to look at all of it.
    is_cut: Cell<bool>,
}

impl Graph {
    pub(super) fn new(nodes: Vec<Node>) -> Self {
        let mut readers = vec![vec![]; nodes.len()];
        for (id, node) in nodes.iter().enumerate() {
            for (i, edge) in node.inputs.iter().enumerate() {
                readers[edge.from.id].push((id, i));
            }
        }
        Self {
            nodes,
            readers,
            is_cut: Cell::new(false),
        }
    }

    pub(super) fn is_cut(&self) -> bool {
        self.is_cut.get()
    }

    pub(super) fn registers(&self) -> impl Iterator<Item = Id> {
        (0..self.nodes.len()).filter(|id| self.nodes[*id].is_register())
    }

    /// `name[3]` for a part of a node.
    pub(super) fn name(&self, net: Net) -> String {
        let node = &self.nodes[net.id];
        match net.bits {
            Some(bits) if node.width.is_some_and(|width| bits.count < width) => match bits.count {
                1 => format!("{}[{}]", node.name, bits.start),
                _ => format!("{}[{}:{}]", node.name, bits.end() - 1, bits.start),
            },
            _ => node.name.clone(),
        }
    }

    /// What the inputs of a register depend on.
    pub(super) fn origins(&self, register: Id) -> Vec<Origin> {
        self.trace(&self.nodes[register].inputs, None)
    }

    /// Those of its origins that are among some nodes, which has to include all wires behind them.
    pub(super) fn origins_among(&self, register: Id, nodes: &NodeSet) -> Vec<Origin> {
        self.trace(&self.nodes[register].inputs, Some(nodes))
    }

    /// What a net depends on. Itself if it is a register or an input.
    pub(super) fn origins_of(&self, net: Net) -> Vec<Origin> {
        self.trace(&[Edge::wire(net, Some(0))], None)
    }

    /// The first net with this value: that at the other end of all wires between.
    pub(super) fn behind_wires(&self, net: Net) -> Net {
        let mut net = net;
        for _ in 0..self.nodes.len() {
            let node = &self.nodes[net.id];
            let [edge] = node.inputs[..] else {
                break;
            };
            if node.kind != Kind::Wire || edge.is_logic || edge.is_control {
                break;
            }
            let Some(bits) = edge.sources_of(net.bits) else {
                break;
            };
            let id = edge.from.id;
            net = Net { id, bits };
        }
        net
    }

    fn trace(&self, edges: &[Edge], among: Option<&NodeSet>) -> Vec<Origin> {
        let start = edges.iter().map(|edge| Origin {
            from: edge.from,
            to: edge.target(),
            is_logic: edge.is_logic,
            is_control: edge.is_control,
        });
        let mut pending: Vec<Origin> = start.collect();
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        while let Some(at) = pending.pop() {
            if among.is_some_and(|nodes| !nodes.contains(at.from.id)) {
                continue;
            }
            let to = at.to.map(|to| (to.start, to.count));
            if seen.len() > MAX_STEPS {
                self.is_cut.set(true);
                break;
            }
            if !seen.insert((at.from, to, at.is_logic, at.is_control)) {
                continue;
            }
            let node = &self.nodes[at.from.id];
            if !node.is_logic() {
                found.push(at);
                continue;
            }
            for edge in &node.inputs {
                let Some(bits) = edge.sources_of(at.from.bits) else {
                    continue;
                };
                let to = match (at.to, at.from.bits, edge.target()) {
                    // Part of the bits that are wanted.
                    (Some(to), Some(wanted), Some(target)) => {
                        wanted.common(target).map_or(at.to, |common| {
                            Some(Bits::new(
                                to.start + (common.start - wanted.start),
                                common.count,
                            ))
                        })
                    }
                    _ => at.to,
                };
                pending.push(Origin {
                    from: Net {
                        id: edge.from.id,
                        bits,
                    },
                    to,
                    is_logic: at.is_logic || edge.is_logic,
                    is_control: at.is_control || edge.is_control,
                });
            }
        }
        found.reverse();
        found
    }

    /// Whether some bits of a register are only passed on to a further register with the same clock.
    /// `domain` tells the clock domains of registers.
    pub(super) fn settling(
        &self,
        register: Id,
        bits: Option<Bits>,
        domains: &HashMap<Id, usize>,
    ) -> Settling {
        let own = domains.get(&register);
        let mut pending = vec![(register, bits)];
        let mut seen = HashSet::new();
        let mut settling = Settling::Alone;
        while let Some((id, bits)) = pending.pop() {
            if !seen.insert((id, bits)) {
                continue;
            }
            for (reader, input) in &self.readers[id] {
                let node = &self.nodes[*reader];
                let edge = &node.inputs[*input];
                let Some(to) = edge.targets_of(bits) else {
                    continue;
                };
                let is_foreign = node.is_register() && domains.get(reader) != own;
                // A flip-flop that keeps its value.
                let is_held = *reader == register && to.is_some() && to == bits;
                if is_foreign || is_held {
                    continue;
                }
                if edge.is_logic || edge.is_control || node.kind == Kind::Memory {
                    return Settling::UsedEarly;
                }
                match node.is_register() {
                    true => settling = Settling::Settles,
                    false => pending.push((*reader, to)),
                }
            }
        }
        settling
    }

    /// Some registers, everything that depends on them without another register in between, and
    /// everything behind those further registers that `passes` lets through.
    pub(super) fn reached_from(
        &self,
        registers: impl Iterator<Item = Id>,
        passes: impl Fn(Id) -> bool,
    ) -> NodeSet {
        let mut reached = NodeSet(vec![false; self.nodes.len()]);
        let mut pending: Vec<Id> = registers.collect();
        pending.iter().for_each(|id| reached.0[*id] = true);
        while let Some(id) = pending.pop() {
            for (reader, _) in &self.readers[id] {
                let is_end = self.nodes[*reader].is_register() && !passes(*reader);
                if !reached.0[*reader] && !is_end {
                    reached.0[*reader] = true;
                    pending.push(*reader);
                }
            }
        }
        reached
    }

    /// Whether one of the inputs of a node is among some others.
    pub(super) fn reads(&self, id: Id, nodes: &NodeSet) -> bool {
        let inputs = &self.nodes[id].inputs;
        inputs.iter().any(|edge| nodes.contains(edge.from.id))
    }
}
