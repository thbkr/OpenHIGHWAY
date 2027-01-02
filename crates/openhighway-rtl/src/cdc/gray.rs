//! Finds out whether only one bit of a register changes when it counts. Names say nothing about that, so this follows
//! each bit to the logic that makes it: `x ^ (x >> 1)` of one number `x`.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::graph::{Bits, Edge, Function, Graph, Id, Kind};

/// A bit of a node.
type Bit = (Id, u32);
/// What decides about a value, such as the enable of a register.
type Controls = BTreeSet<(Id, Option<Bits>)>;
/// Bits that go to another clock together, by their place in the signal.
pub(super) type Word = BTreeMap<u32, Bit>;

/// Steps while a single bit is traced. Real counters need a few of them.
const MAX_STEPS: usize = 2_000;
/// Flip-flops between the Gray code and the other clock.
const MAX_STAGES: usize = 8;

/// One of the values that a bit of a register may get.
struct Value {
    /// All nets with this value, up to the logic that makes it, with what decides about it until there.
    nets: Vec<(Bit, Controls)>,
    source: Source,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A bit of a node that makes a Gray code.
    Code(Bit),
    /// The exclusive or of two nets, and whether the first or the second one may be that below the other.
    Pair([Bit; 2], [bool; 2]),
    /// Another net.
    Net(Bit),
    /// Always the same.
    Constant,
}

impl Source {
    /// The lower and the higher bit of a number, if it is an exclusive or of two of them.
    fn ways(self) -> [Option<[Bit; 2]>; 2] {
        match self {
            Self::Pair([a, b], [is_first, is_second]) => {
                [is_first.then_some([a, b]), is_second.then_some([b, a])]
            }
            _ => [None, None],
        }
    }
}

impl Value {
    fn controls(&self) -> Option<&Controls> {
        self.nets.last().map(|(_, controls)| controls)
    }
}

/// How an edge gets to a bit.
enum Reach {
    Bit(u32),
    Not,
    Unknown,
}

fn reach(edge: &Edge, bit: u32) -> Reach {
    match (edge.at, edge.from.bits) {
        (Some(at), Some(bits)) => match bit.checked_sub(at) {
            Some(offset) if offset < bits.count => Reach::Bit(bits.start + offset),
            _ => Reach::Not,
        },
        // All of them, however many these are.
        (Some(0), None) => Reach::Bit(bit),
        _ => Reach::Unknown,
    }
}

impl Graph {
    /// Whether at most one bit of a word changes while the number that it encodes counts up or down. `domains` tells the
    /// clock domains of registers, and `is_whole` whether the word has all bits of the signal.
    pub(super) fn is_gray(
        &self,
        word: &Word,
        is_whole: bool,
        domains: &HashMap<Id, usize>,
    ) -> bool {
        self.is_gray_after(word, is_whole, domains, 0)
    }

    fn is_gray_after(
        &self,
        word: &Word,
        is_whole: bool,
        domains: &HashMap<Id, usize>,
        stages: usize,
    ) -> bool {
        // Nothing is known about a bit that seems to get no value.
        let values = word.iter().map(|(place, bit)| {
            let values = self.values_of(*bit).filter(|values| !values.is_empty())?;
            Some((*place, values))
        });
        let Some(mut values) = values.collect::<Option<BTreeMap<u32, Vec<Value>>>>() else {
            return false;
        };
        values.retain(|_, values| {
            values.retain(|value| value.source != Source::Constant);
            !values.is_empty()
        });
        if values.len() < 2 {
            return true;
        }
        let chain = Chain {
            graph: self,
            values: &values,
            is_whole,
            steps: Cell::new(0),
        };
        if chain.is_complete() {
            return true;
        }
        // A copy of a Gray code in the next flip-flops is one as well, unless it skips some of the values.
        if stages >= MAX_STAGES || word.values().any(|bit| self.holds(*bit)) {
            return false;
        }
        let before = values.iter().map(|(place, values)| match &values[..] {
            [
                Value {
                    source: Source::Net(from),
                    ..
                },
            ] => {
                let is_register = self.nodes[from.0].kind == Kind::Register;
                let is_same = domains.get(&from.0) == domains.get(&word[place].0);
                (is_register && is_same).then_some((*place, *from))
            }
            _ => None,
        });
        let before: Option<Word> = before.collect();
        before.is_some_and(|before| self.is_gray_after(&before, is_whole, domains, stages + 1))
    }

    /// The same for a register whose number of bits is not known: everything that it gets has to be a Gray code as a
    /// whole.
    pub(super) fn is_gray_as_a_whole(&self, register: Id) -> bool {
        let mut seen = HashSet::from([register]);
        let mut pending = vec![register];
        let mut found = HashSet::new();
        while let Some(id) = pending.pop() {
            for edge in self.nodes[id].inputs.iter().filter(|e| !e.is_control) {
                let from = edge.from.id;
                let node = &self.nodes[from];
                let is_whole = edge
                    .from
                    .bits
                    .is_none_or(|bits| bits.start == 0 && Some(bits.count) == node.width);
                if edge.at != Some(0) || edge.is_logic || !is_whole {
                    return false;
                }
                // It keeps its value.
                if from == register && !edge.is_inverted {
                    continue;
                }
                if node.function == Function::Gray {
                    found.insert(from);
                } else if node.kind != Kind::Wire || node.inputs.is_empty() {
                    return false;
                } else if seen.insert(from) {
                    pending.push(from);
                }
            }
        }
        !found.is_empty()
    }

    /// Edges that bring data to a bit, and the bits that they bring. None if it is not clear which ones do.
    fn drivers(&self, (id, bit): Bit) -> Option<Vec<(&Edge, Bit)>> {
        let mut drivers = Vec::new();
        for edge in self.nodes[id].inputs.iter().filter(|e| !e.is_control) {
            match reach(edge, bit) {
                Reach::Bit(from) => drivers.push((edge, (edge.from.id, from))),
                Reach::Not => {}
                Reach::Unknown => return None,
            }
        }
        Some(drivers)
    }

    /// The same net on the other side of all wires and inverters in front of it.
    fn first_net(&self, bit: Bit) -> Bit {
        let mut bit = bit;
        for _ in 0..self.nodes.len() {
            let node = &self.nodes[bit.0];
            let has_controls = node.inputs.iter().any(|edge| edge.is_control);
            if node.kind != Kind::Wire || node.function == Function::Gray || has_controls {
                break;
            }
            match self.drivers(bit).as_deref() {
                Some([(edge, from)]) if !edge.is_logic || node.function == Function::Xor => {
                    bit = *from;
                }
                _ => break,
            }
        }
        bit
    }

    /// Everything that a bit of a register may get, apart from constants and its own value. None if that cannot be told.
    fn values_of(&self, register: Bit) -> Option<Vec<Value>> {
        struct Path {
            at: Bit,
            nets: Vec<(Bit, Controls)>,
            controls: Controls,
            is_inverted: bool,
        }
        let mut found = Vec::new();
        let mut pending = vec![Path {
            at: register,
            nets: vec![],
            controls: Controls::new(),
            is_inverted: false,
        }];
        let mut steps = 0;
        while let Some(path) = pending.pop() {
            steps += 1;
            if steps > MAX_STEPS {
                return None;
            }
            let node = &self.nodes[path.at.0];
            let mut controls = path.controls;
            let of_node = node.inputs.iter().filter(|edge| edge.is_control);
            controls.extend(of_node.map(|edge| (edge.from.id, edge.from.bits)));
            let is_xor = node.function == Function::Xor;
            for (edge, from) in self.drivers(path.at)? {
                if edge.is_logic && !is_xor {
                    return None;
                }
                // The other side of the exclusive or may be 1.
                let is_inverted = path.is_inverted ^ edge.is_inverted || is_xor;
                if from == register && !is_inverted {
                    continue;
                }
                let first = self.first_net(from);
                let mut nets = path.nets.clone();
                nets.push((from, controls.clone()));
                if first != from {
                    nets.push((first, controls.clone()));
                }
                let node = &self.nodes[from.0];
                let source = match (node.kind, node.function) {
                    (Kind::Wire, Function::Gray) => Some(Source::Code(from)),
                    (Kind::Wire, Function::Xor) => {
                        let drivers = self.drivers(from)?;
                        match drivers[..] {
                            [(_, a), (_, b)] => {
                                let nets = [a, b].map(|net| self.first_net(net));
                                // Neither the wires nor what is behind them may tell that it is the other way.
                                let may_rise = |low: usize, high: usize| {
                                    let of_wires = self.is_above([a, b][low], [a, b][high], 1);
                                    let of_nets = self.is_above(nets[low], nets[high], 1);
                                    let known = of_wires.into_iter().chain(of_nets);
                                    known.reduce(|a, b| a && b) == Some(true)
                                };
                                Some(Source::Pair(nets, [may_rise(0, 1), may_rise(1, 0)]))
                            }
                            [_] => None,
                            [] => Some(Source::Constant),
                            _ => return None,
                        }
                    }
                    (Kind::Wire, Function::Other) => {
                        let drivers = self.drivers(from);
                        let is_wire = drivers
                            .is_some_and(|drivers| drivers.iter().all(|(edge, _)| !edge.is_logic));
                        (!is_wire || node.inputs.is_empty()).then_some(Source::Net(first))
                    }
                    _ => Some(Source::Net(first)),
                };
                match source {
                    Some(source) => found.push(Value { nets, source }),
                    None => pending.push(Path {
                        at: from,
                        nets,
                        controls: controls.clone(),
                        is_inverted,
                    }),
                }
            }
        }
        Some(found)
    }

    /// Whether a bit of a register may keep its value although there is a clock edge.
    fn holds(&self, (id, bit): Bit) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![(id, bit)];
        while let Some(at) = pending.pop() {
            if self.nodes[at.0].inputs.iter().any(|edge| edge.is_control) {
                return true;
            }
            for (_, from) in self.drivers(at).unwrap_or_default() {
                if from == (id, bit) {
                    return true;
                }
                if self.nodes[from.0].kind == Kind::Wire && seen.insert(from) {
                    pending.push(from);
                }
            }
        }
        false
    }

    /// Whether a net is at least some bits above another one in all signals with both. None if there is none.
    fn is_above(&self, low: Bit, high: Bit, bits: u32) -> Option<bool> {
        if low.0 == high.0 {
            return Some(high.1 >= low.1.saturating_add(bits));
        }
        let mut is_above = None;
        for bus in &self.nodes[low.0].buses {
            for other in &self.nodes[high.0].buses {
                if bus.name == other.name {
                    let (low, high) = (bus.start + low.1, other.start + high.1);
                    *is_above.get_or_insert(true) &= high >= low.saturating_add(bits);
                }
            }
        }
        is_above
    }
}

/// The bits of a word, and the values that each of them may get.
///
/// Bit `i` of a Gray code is `x[i] ^ x[i + 1]`, and the highest one is that of `x`. So any two neighbors share a net.
struct Chain<'g> {
    graph: &'g Graph,
    values: &'g BTreeMap<u32, Vec<Value>>,
    /// Whether the highest one of these bits has to be the highest one of the number, too.
    is_whole: bool,
    steps: Cell<usize>,
}

/// A value of a bit, by its place and number.
type Known = HashSet<(u32, usize)>;

impl Chain<'_> {
    /// Whether every value of every bit belongs to a Gray code.
    fn is_complete(&self) -> bool {
        let mut known = Known::new();
        for (place, values) in self.values {
            for (i, value) in values.iter().enumerate() {
                if let Source::Code(code) = value.source
                    && self.others_have(*place, code, value.controls())
                    && (!self.is_last(*place) || self.is_end(code))
                {
                    known.insert((*place, i));
                }
            }
        }
        if let Some((lowest, values)) = self.values.first_key_value() {
            for (i, value) in values.iter().enumerate() {
                let Some(controls) = value.controls() else {
                    continue;
                };
                for mut number in value.source.ways().into_iter().flatten().map(Vec::from) {
                    if self.goes_up(*lowest, &mut number, controls, &mut known) {
                        known.insert((*lowest, i));
                    }
                }
            }
        }
        let all = self.values.iter();
        let mut all = all.flat_map(|(place, values)| (0..values.len()).map(|i| (*place, i)));
        all.all(|value| known.contains(&value))
    }

    fn is_last(&self, place: u32) -> bool {
        self.values.keys().next_back() == Some(&place)
    }

    /// Whether the highest bit of a code may be the last one of the word.
    fn is_end(&self, (node, bit): Bit) -> bool {
        let width = self.graph.nodes[node].width;
        !self.is_whole || width.is_none_or(|width| bit + 1 == width)
    }

    /// Whether all other bits may get another bit of the same code.
    fn others_have(&self, place: u32, (node, bit): Bit, controls: Option<&Controls>) -> bool {
        let mut others = self.values.iter().filter(|(other, _)| **other != place);
        others.all(|(_, values)| {
            values.iter().any(|value| {
                let is_same = matches!(value.source, Source::Code((n, b)) if n == node && b != bit);
                is_same && value.controls() == controls
            })
        })
    }

    /// Whether the bits above `place` go on with a number, of which the nets so far are known from the lowest one on.
    /// Collects the values that do.
    fn goes_up(
        &self,
        place: u32,
        number: &mut Vec<Bit>,
        controls: &Controls,
        known: &mut Known,
    ) -> bool {
        let [below @ .., high] = &number[..] else {
            return false;
        };
        let high = *high;
        self.steps.set(self.steps.get() + 1);
        // Every bit of a number is there once.
        if below.contains(&high) || self.steps.get() > MAX_STEPS {
            return false;
        }
        let Some((next, values)) = self.values.range(place + 1..).next() else {
            // The number goes on above the word, and may change there alone.
            return !self.is_whole;
        };
        // Bits between may be left out only if the nets tell their places in the number.
        let fits = |net: Bit| match *next == place + 1 {
            true => net == high,
            false => self.graph.is_above(high, net, 0) == Some(true),
        };
        let is_last = self.is_last(*next);
        let mut goes = false;
        for (i, value) in values.iter().enumerate() {
            let is_end = || {
                value
                    .nets
                    .iter()
                    .any(|(net, c)| fits(*net) && c == controls)
            };
            let mut goes_on = false;
            if value.controls() == Some(controls) {
                for [low, next_high] in value.source.ways().into_iter().flatten() {
                    if fits(low) {
                        let length = number.len();
                        number.extend((low != high).then_some(low));
                        number.push(next_high);
                        goes_on |= self.goes_up(*next, number, controls, known);
                        number.truncate(length);
                    }
                }
            }
            if goes_on || (is_last && is_end()) {
                known.insert((*next, i));
                goes = true;
            }
        }
        goes
    }
}
