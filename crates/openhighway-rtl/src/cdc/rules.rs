//! Finds the values that go from one clock or reset domain to another, and those that do so without
//! the usual precautions.

use openhighway_core::{CdcMatrixCell, CdcViolation, DiagnosticSeverity};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::graph::{Bits, Graph, Id, Kind, Net, NodeSet, Origin, Settling, overlap};
use crate::top::clock_names;

/// What the rules say about a design.
#[derive(Debug, Default)]
pub(super) struct Findings {
    pub(super) clocks: Vec<String>,
    pub(super) resets: Vec<String>,
    pub(super) matrix: Vec<CdcMatrixCell>,
    pub(super) violations: Vec<CdcViolation>,
    /// Clocks that registers make from others, with the names of these.
    pub(super) derived: Vec<(String, String)>,
    pub(super) warnings: Vec<String>,
}

/// Different sets of resets. Only broken code has so many, and every one takes time.
const MAX_RESET_DOMAINS: usize = 100;

/// Why a crossing is safe, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    /// Two flip-flops, or data that is only read once its owner has said so.
    Synchronized,
    /// Glitches of the logic may get into the synchronizer.
    BehindLogic,
    /// Bits of a number that arrive at different times.
    NotGray,
    UsedEarly,
    OneStage,
    /// As an enable or address.
    Control,
}

/// All ways of a signal into a clock domain.
#[derive(Debug)]
struct Crossing {
    status: Status,
    /// The register that is to blame for the status.
    register: Id,
    receivers: u32,
    /// Bits that have to arrive together.
    bits: BTreeSet<Option<Bits>>,
    /// Bits without a synchronizer.
    wrong_bits: BTreeSet<Option<Bits>>,
}

pub(super) fn audit(graph: &Graph) -> Findings {
    let mut domains = Domains {
        graph,
        clocks: vec![],
        by_net: HashMap::new(),
        used: graph
            .registers()
            .filter_map(|id| Some(graph.behind_wires(graph.nodes[id].clock?)))
            .collect(),
        derived: BTreeMap::new(),
    };
    let mut clock_of: HashMap<Id, usize> = HashMap::new();
    let mut resets_of: HashMap<Id, BTreeSet<String>> = HashMap::new();
    let mut resets = BTreeSet::new();
    let mut known: HashMap<Net, BTreeSet<String>> = HashMap::new();
    for id in graph.registers() {
        let node = &graph.nodes[id];
        if let Some(clock) = node.clock {
            clock_of.insert(id, domains.of(clock));
        }
        let mut all = BTreeSet::new();
        for reset in &node.resets {
            let reset = graph.behind_wires(*reset);
            let roots = known
                .entry(reset)
                .or_insert_with(|| reset_roots(graph, reset, 0));
            match roots.len() {
                1 => resets.extend(roots.iter().cloned()),
                _ => _ = resets.insert(graph.name(reset)),
            }
            all.extend(roots.iter().cloned());
        }
        resets_of.insert(id, all);
    }
    let derived = std::mem::take(&mut domains.derived).into_iter();
    let derived: Vec<_> = derived.filter(|(name, root)| name != root).collect();
    let warnings = derived.iter().map(|(name, root)| {
        format!("{name} is made from {root}. Registers with these clocks count as one domain")
    });
    let mut findings = Findings {
        clocks: domains.clocks.iter().map(|net| graph.name(*net)).collect(),
        resets: resets.into_iter().collect(),
        warnings: warnings.collect(),
        derived,
        ..Findings::default()
    };
    let rules = Rules {
        graph,
        clock_of,
        resets_of,
    };
    rules.find_crossings(&mut findings);
    rules.find_reset_crossings(&mut findings);

    let rank = |v: &CdcViolation| {
        let is_warning = v.severity != DiagnosticSeverity::Error;
        let place = (v.file_path.clone(), v.line, v.signal.clone());
        (is_warning, place, v.dst_clock.clone())
    };
    findings.violations.sort_by_cached_key(rank);
    for (number, violation) in (1..).zip(&mut findings.violations) {
        violation.id = format!("cdc-{number}");
    }
    // Names are easier to find in order. Crossings refer to them by name.
    findings.clocks.sort();
    findings
}

/// Finds out which clocks are the same.
struct Domains<'g> {
    graph: &'g Graph,
    clocks: Vec<Net>,
    by_net: HashMap<Net, usize>,
    /// Nets at the clock inputs of registers.
    used: HashSet<Net>,
    /// Registers that make a clock from another one, with the name of that one.
    derived: BTreeMap<String, String>,
}

impl Domains<'_> {
    fn of(&mut self, clock: Net) -> usize {
        // The ports of all instances have the clock that they are connected to.
        let clock = self.graph.behind_wires(clock);
        if let Some(domain) = self.by_net.get(&clock) {
            return *domain;
        }
        let root = self.root(clock, &mut vec![]);
        let known = self.clocks.iter().position(|net| *net == root);
        let domain = known.unwrap_or_else(|| {
            self.clocks.push(root);
            self.clocks.len() - 1
        });
        self.by_net.insert(clock, domain);
        domain
    }

    /// The net that a clock comes from, behind buffers, gates and dividers.
    fn root(&mut self, clock: Net, visited: &mut Vec<Net>) -> Net {
        if visited.contains(&clock) {
            return clock;
        }
        visited.push(clock);
        let mut sources = self.graph.origins_of(clock);
        // Enables of gates and selections of multiplexers are no clocks.
        let is_clock = |origin: &Origin| {
            let name = &self.graph.nodes[origin.from.id].name;
            let name = name.rsplit('.').next().unwrap_or(name);
            self.used.contains(&origin.from) || !clock_names([name].into_iter()).is_empty()
        };
        if sources.iter().any(is_clock) {
            sources.retain(is_clock);
        } else if sources.iter().any(|origin| !origin.is_control) {
            sources.retain(|origin| !origin.is_control);
        }
        let mut roots: Vec<Net> = Vec::new();
        for source in sources {
            let node = &self.graph.nodes[source.from.id];
            let own = node.clock.map(|own| self.graph.behind_wires(own));
            let root = match own {
                Some(own) if own != clock => {
                    let root = self.root(own, visited);
                    let name = self.graph.name(root);
                    self.derived.insert(self.graph.name(source.from), name);
                    root
                }
                _ => source.from,
            };
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        match roots[..] {
            [root] => root,
            // Chosen by a multiplexer.
            _ => clock,
        }
    }
}

/// Names of what can start a reset. That of a synchronizer for the end of a reset is the reset that
/// it gets: both start at the same time.
fn reset_roots(graph: &Graph, reset: Net, depth: u32) -> BTreeSet<String> {
    let mut roots = BTreeSet::new();
    for origin in graph.origins_of(reset) {
        let node = &graph.nodes[origin.from.id];
        match node.resets.is_empty() || depth > 4 || !shifts_constant(graph, origin.from.id) {
            true => _ = roots.insert(graph.name(origin.from)),
            false => {
                let resets = node.resets.iter();
                roots.extend(resets.flat_map(|reset| reset_roots(graph, *reset, depth + 1)));
            }
        }
    }
    roots
}

/// Whether a constant is all that ever gets into a chain of flip-flops.
fn shifts_constant(graph: &Graph, register: Id) -> bool {
    let mut seen = HashSet::from([register]);
    let mut pending = vec![register];
    while let Some(id) = pending.pop() {
        for origin in graph.origins(id) {
            let from = origin.from.id;
            if origin.is_logic
                || origin.is_control
                || graph.nodes[from].kind != Kind::Register
                || seen.len() > 16
            {
                return false;
            }
            if seen.insert(from) {
                pending.push(from);
            }
        }
    }
    true
}

struct Rules<'g> {
    graph: &'g Graph,
    clock_of: HashMap<Id, usize>,
    resets_of: HashMap<Id, BTreeSet<String>>,
}

impl Rules<'_> {
    fn registers_of(&self, clock: usize) -> impl Iterator<Item = Id> {
        let registers = self.graph.registers();
        registers.filter(move |id| self.clock_of.get(id) == Some(&clock))
    }

    fn find_crossings(&self, findings: &mut Findings) {
        let mut crossings: BTreeMap<(Id, usize), Crossing> = BTreeMap::new();
        let clocks = 0..findings.clocks.len();
        for own in clocks.clone().filter(|_| clocks.len() > 1) {
            // Only what depends on other clocks is of interest, which is little in most designs.
            let is_foreign = |id: &Id| self.clock_of.get(id).is_some_and(|clock| *clock != own);
            let others = self.graph.registers().filter(is_foreign);
            let foreign = self.graph.reached_from(others, |_| false);
            let mut uses = Vec::new();
            for register in self.registers_of(own) {
                if !self.graph.reads(register, &foreign) {
                    continue;
                }
                let origins = self.graph.origins_among(register, &foreign);
                let mut sources: Vec<Id> = origins.iter().map(|o| o.from.id).collect();
                sources.retain(|id| self.graph.nodes[*id].is_register());
                sources.sort_unstable();
                sources.dedup();
                for source in sources {
                    let used = origins.iter().filter(|o| o.from.id == source).copied();
                    let used: Vec<Origin> = used.collect();
                    let status = self.status(register, &used);
                    uses.push((source, register, status, used));
                }
            }
            // Handshakes need to know all synchronizers.
            let informed: BTreeMap<usize, NodeSet> = clocks
                .clone()
                .filter(|from| *from != own)
                .map(|from| (from, self.informed(&uses, from, own)))
                .collect();
            for (source, register, mut status, used) in uses {
                let is_told = |nodes: &NodeSet| self.is_enabled_by(register, nodes);
                let bits: BTreeSet<Option<Bits>> = used.iter().map(|o| o.from.bits).collect();
                // A bus that is compared with something, such as an address, is held as well. A
                // single bit in front of an enable is more likely to be a forgotten flag.
                let is_flag = || self.width_of(source, &bits) == 1;
                let is_stable = (status != Status::Control || !is_flag())
                    && informed.get(&self.clock_of[&source]).is_some_and(is_told);
                if is_stable {
                    status = Status::Synchronized;
                }
                let crossing = crossings.entry((source, own)).or_insert(Crossing {
                    status,
                    register,
                    receivers: 0,
                    bits: BTreeSet::new(),
                    wrong_bits: BTreeSet::new(),
                });
                crossing.receivers += 1;
                if status > crossing.status {
                    (crossing.status, crossing.register) = (status, register);
                }
                // Data may have as many bits as it likes if it does not change while it is read.
                if status > Status::BehindLogic {
                    crossing.wrong_bits.extend(&bits);
                }
                if !is_stable {
                    crossing.bits.extend(bits);
                }
            }
        }

        let mut cells: BTreeMap<(usize, usize), CdcMatrixCell> = BTreeMap::new();
        for ((source, to), mut crossing) in crossings {
            let from = self.clock_of[&source];
            // Of a struct, some fields may be fine and others not.
            let is_synchronized = crossing.wrong_bits.is_empty();
            let bits = match is_synchronized {
                true => &crossing.bits,
                false => &crossing.wrong_bits,
            };
            let net = self.used_bits(source, bits);
            let width = self.width_of(source, bits);
            if is_synchronized && !crossing.bits.is_empty() && width > 1 && !self.is_gray(source) {
                crossing.status = Status::NotGray;
            }
            let [src_clock, dst_clock] = [from, to].map(|clock| findings.clocks[clock].clone());
            let cell = cells.entry((from, to)).or_insert_with(|| CdcMatrixCell {
                src_clock: src_clock.clone(),
                dst_clock: dst_clock.clone(),
                crossing_count: 0,
                synced_count: 0,
                violation_count: 0,
            });
            cell.crossing_count += 1;
            if crossing.status == Status::Synchronized {
                cell.synced_count += 1;
                continue;
            }
            cell.violation_count += 1;
            let signal = self.graph.name(net);
            findings.violations.push(self.describe(
                &crossing,
                signal,
                width,
                [src_clock, dst_clock],
            ));
        }
        findings.matrix = cells.into_values().collect();
        let names = |cell: &CdcMatrixCell| (cell.src_clock.clone(), cell.dst_clock.clone());
        findings.matrix.sort_by_cached_key(names);
    }

    /// Everything that depends on what a synchronizer brought from another clock.
    fn informed(&self, uses: &[(Id, Id, Status, Vec<Origin>)], from: usize, own: usize) -> NodeSet {
        let first_stages = uses.iter().filter(|(source, _, status, _)| {
            self.clock_of[source] == from && *status <= Status::BehindLogic
        });
        let nodes = self.graph.nodes.iter().enumerate();
        // Modules without code that are named like synchronizers.
        let others = nodes.filter(|(_, node)| node.kind == Kind::Synchronized);
        let start = first_stages.map(|(_, register, ..)| *register);
        let start = start.chain(others.map(|(id, _)| id));
        let is_own = |id: Id| self.clock_of.get(&id) == Some(&own);
        self.graph.reached_from(start, is_own)
    }

    /// Whether a register only takes a value if some others allow it.
    fn is_enabled_by(&self, register: Id, nodes: &NodeSet) -> bool {
        let is_enable = |origin: &Origin| {
            let kind = self.graph.nodes[origin.from.id].kind;
            origin.is_control && origin.from.id != register && kind != Kind::Wire
        };
        self.graph.reads(register, nodes)
            && self
                .graph
                .origins_among(register, nodes)
                .iter()
                .any(is_enable)
    }

    /// What is wrong with the way from a register to one with another clock, without regard to the
    /// number of bits.
    fn status(&self, register: Id, uses: &[Origin]) -> Status {
        let data: Vec<&Origin> = uses.iter().filter(|o| !o.is_control).collect();
        let Some(source) = data.first().map(|used| used.from.id) else {
            return Status::Control;
        };
        if self.graph.nodes[register].kind == Kind::Memory {
            return Status::OneStage;
        }
        let settling = data
            .iter()
            .map(|used| self.graph.settling(register, used.to, &self.clock_of));
        let worst = settling.map(|settling| match settling {
            Settling::Settles => Status::Synchronized,
            Settling::UsedEarly => Status::UsedEarly,
            Settling::Alone => Status::OneStage,
        });
        match worst.max() {
            Some(Status::Synchronized) => {}
            worst => return worst.unwrap_or(Status::OneStage),
        }
        // Resets, enables and stages of the synchronizer itself are fine in front of it.
        let own = self.clock_of.get(&register);
        let origins = self.graph.origins(register);
        let mixes = |other: &Origin| {
            let is_own = self.clock_of.get(&other.from.id) == own;
            let is_register = self.graph.nodes[other.from.id].is_register();
            let is_same = data.iter().any(|used| overlap(other.to, used.to));
            other.from.id != source
                && other.from.id != register
                && is_same
                && (!other.is_control || (is_register && !is_own))
        };
        match data.iter().any(|used| used.is_logic) || origins.iter().any(mixes) {
            true => Status::BehindLogic,
            false => Status::Synchronized,
        }
    }

    /// Whether only one bit of a register changes at a time.
    fn is_gray(&self, register: Id) -> bool {
        let node = &self.graph.nodes[register];
        let name = node.name.to_ascii_lowercase();
        if ["gray", "grey"].iter().any(|word| name.contains(word)) {
            return true;
        }
        // The logic in front of it, behind wires.
        let mut seen = HashSet::new();
        let edges = node.inputs.iter();
        let mut pending: Vec<Id> = edges.filter(|e| !e.is_control).map(|e| e.from.id).collect();
        let mut found = node.is_gray;
        while let Some(id) = pending.pop() {
            let node = &self.graph.nodes[id];
            if !seen.insert(id) || node.is_register() {
                continue;
            }
            if node.is_gray {
                found = true;
                continue;
            }
            let wires = node.inputs.iter().filter(|e| !e.is_logic && !e.is_control);
            pending.extend(wires.map(|e| e.from.id));
        }
        found
    }

    /// Number of bits of a register that are used. Of a memory, those of one word.
    fn width_of(&self, id: Id, all: &BTreeSet<Option<Bits>>) -> u32 {
        let node = &self.graph.nodes[id];
        match all.contains(&None) || all.is_empty() {
            _ if node.kind == Kind::Memory => node.word.unwrap_or(1),
            true => node.width.unwrap_or(1),
            false => count(all),
        }
    }

    /// The bits of a register that are used, if they are in a row.
    fn used_bits(&self, id: Id, all: &BTreeSet<Option<Bits>>) -> Net {
        let known: Option<Vec<Bits>> = all.iter().copied().collect();
        let bits = known.filter(|known| !known.is_empty()).map(|known| {
            let start = known.iter().map(|bits| bits.start).min().unwrap_or(0);
            let end = known.iter().map(|bits| bits.end()).max().unwrap_or(0);
            Bits::new(start, end - start)
        });
        Net { id, bits }
    }

    fn describe(
        &self,
        crossing: &Crossing,
        signal: String,
        bit_width: u32,
        [src_clock, dst_clock]: [String; 2],
    ) -> CdcViolation {
        let node = &self.graph.nodes[crossing.register];
        let receiver = &node.name;
        let is_bus = bit_width > 1;
        let mut message = match crossing.status {
            Status::Synchronized | Status::BehindLogic => format!(
                "Logic between {signal} and the synchronizer {receiver} may produce glitches, which the synchronizer can catch"
            ),
            Status::NotGray => format!(
                "Every bit of {signal} has a synchronizer of its own at {receiver}. After a change, the bits may arrive in different cycles of {dst_clock}"
            ),
            Status::UsedEarly => format!(
                "{receiver} takes {signal}, but logic uses it before a second flip-flop. It may not be stable yet"
            ),
            Status::OneStage => {
                format!("{receiver} takes {signal} of {src_clock} without a synchronizer")
            }
            Status::Control => format!(
                "{signal} of {src_clock} decides what {receiver} does, without a synchronizer"
            ),
        };
        if crossing.receivers > 1 {
            message += &format!(
                ". It goes to {} registers of {dst_clock}",
                crossing.receivers
            );
        }
        let (rule_id, severity, recommendation) = match (crossing.status, is_bus) {
            (Status::Synchronized | Status::BehindLogic, _) => (
                "cdc_combo_before_sync",
                DiagnosticSeverity::Warning,
                format!(
                    "Store the result of the logic in a register of {src_clock}, and synchronize that register."
                ),
            ),
            (_, true) => (
                "cdc_unsync_multi_bit",
                DiagnosticSeverity::Error,
                "Use an asynchronous FIFO, a request and acknowledge handshake with synchronized control signals, or a Gray code for counters.".into(),
            ),
            (_, false) => (
                "cdc_unsync_single_bit",
                DiagnosticSeverity::Error,
                format!(
                    "Pass the signal through at least two flip-flops of {dst_clock}, and use only the last one."
                ),
            ),
        };
        let location = node.location.as_ref();
        CdcViolation {
            id: String::new(),
            severity,
            rule_id: rule_id.into(),
            src_clock,
            dst_clock,
            signal,
            bit_width,
            file_path: location.map(|l| l.path.clone()),
            line: location.and_then(|l| l.line),
            message,
            recommendation,
        }
    }

    /// Values of registers that a reset changes while their readers go on.
    fn find_reset_crossings(&self, findings: &mut Findings) {
        // Everything between clocks has been checked, and synchronizers cope with resets.
        let mut domains: BTreeMap<(usize, &BTreeSet<String>), Vec<Id>> = BTreeMap::new();
        for id in self.graph.registers() {
            if let (Some(clock), Some(resets)) = (self.clock_of.get(&id), self.resets_of.get(&id))
                && !resets.is_empty()
            {
                domains.entry((*clock, resets)).or_default().push(id);
            }
        }
        if domains.len() > MAX_RESET_DOMAINS {
            findings.warnings.push(format!(
                "There are {} combinations of clocks and resets. Those between resets were not checked",
                domains.len()
            ));
            return;
        }
        for ((clock, own), registers) in &domains {
            let others = domains
                .iter()
                .filter(|((other, resets), _)| other == clock && !resets.is_subset(own));
            let others: Vec<Id> = others
                .flat_map(|(_, registers)| registers)
                .copied()
                .collect();
            if others.is_empty() {
                continue;
            }
            let foreign = self.graph.reached_from(others.into_iter(), |_| false);
            let mut found = HashSet::new();
            for register in registers {
                if !self.graph.reads(*register, &foreign) {
                    continue;
                }
                let origins = self.graph.origins_among(*register, &foreign);
                for origin in &origins {
                    let source = origin.from.id;
                    if !self.graph.nodes[source].is_register() || found.contains(&source) {
                        continue;
                    }
                    let used = origins.iter().filter(|o| o.from.id == source).copied();
                    if self.status(*register, &used.collect::<Vec<_>>()) == Status::Synchronized {
                        continue;
                    }
                    found.insert(source);
                    let clock = &findings.clocks[*clock];
                    let violation = self.describe_reset(*register, origin.from, clock);
                    findings.violations.push(violation);
                }
            }
        }
    }

    fn describe_reset(&self, register: Id, source: Net, clock: &str) -> CdcViolation {
        let own = &self.resets_of[&register];
        let from = self.resets_of[&source.id].difference(own).cloned();
        let from = from.collect::<Vec<_>>().join(", ");
        let to = own.iter().cloned().collect::<Vec<_>>().join(", ");
        let node = &self.graph.nodes[register];
        let signal = self.graph.name(source);
        let bits = source.bits.map(|bits| bits.count);
        CdcViolation {
            id: String::new(),
            severity: DiagnosticSeverity::Warning,
            rule_id: "rdc_async_reset_crossing".into(),
            src_clock: clock.into(),
            dst_clock: clock.into(),
            bit_width: bits.or(self.graph.nodes[source.id].width).unwrap_or(1),
            file_path: node.location.as_ref().map(|l| l.path.clone()),
            line: node.location.as_ref().and_then(|l| l.line),
            message: format!(
                "{from} can reset {signal} at any time, but not its reader {}, which only has the reset {to}. The reader may become unstable",
                node.name
            ),
            recommendation: format!(
                "Reset both registers with the same signal, or hold the value of {signal} back with an enable while {from} is active."
            ),
            signal,
        }
    }
}

/// Number of different bits.
fn count(all: &BTreeSet<Option<Bits>>) -> u32 {
    let mut end = 0;
    let mut sum = 0;
    // Sorted by their start.
    for bits in all.iter().flatten() {
        sum += bits.end().saturating_sub(bits.start.max(end));
        end = end.max(bits.end());
    }
    sum
}
