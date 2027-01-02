//! Finds the lines that matter in a log.

use aho_corasick::AhoCorasick;
use openhighway_core::LogLine;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use crate::schematics::is_message;

/// What a line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Signal {
    SshNoClient,
    SshNoHost,
    SshRefused,
    SshTimeout,
    /// The server has another key than the last time.
    SshChangedKey,
    SshUnknownKey,
    SshDenied,
    SshLost,
    NoShell,
    NoDocker,
    NoImage,
    NoTool,
    NoPdk,
    /// Position in a Verilog file. Counts only together with an error.
    Position,
    NoModule,
    NoPort,
    Convergence,
    /// The same if the simulation failed. ngspice may recover from these.
    MaybeConvergence,
    NoModel,
    /// A file that a netlist loads does not exist.
    NoInclude,
    /// A netlist uses a subcircuit that none of them defines, ...
    NoSubcircuit,
    /// ... or connects it to another number of nodes.
    SubcircuitPorts,
    /// `.subckt` and `.ends` do not come in pairs.
    UnbalancedSubcircuit,
    /// What ngspice did not understand.
    NetlistSyntax,
    /// Only where that is. The lines after it have the reason.
    NetlistLine,
    /// An analysis or a device names a voltage or current source that does not exist. ngspice may call that a
    /// warning, and stops nevertheless.
    UnknownSource,
    /// The netlists have neither a testbench nor a circuit that one could be made for.
    NoTestbench,
    /// There is a circuit, but nothing tells what to simulate.
    NoAnalysis,
    /// The same in the words of ngspice, which may also be a consequence of other errors.
    NoCircuit,
    NoMeasurement,
    /// Xschem found nodes that are not connected, or shorted ones.
    Schematic,
    /// It wrote no netlist, or ended with an error.
    NoExport,
    Congestion,
    /// The core area is too small for the cells or the power grid.
    Overfull,
    SetupViolation,
    /// The last line about them counts, because later stages repair what earlier ones report.
    HoldViolation,
    SlewViolation,
    CapacitanceViolation,
    /// OpenROAD has stopped to repair short paths, because it has put in too many buffers.
    HoldRepairLimit,
    /// It cannot make the edges of a net as fast as a limit asks for, but goes on with the others.
    SlewBudget,
    Slack,
    Drc,
    Lvs,
    /// The floorplan has a place for an instance that the design does not have.
    UnknownInstance,
    /// An instance of a macro has no place.
    UnplacedMacro,
    /// The macros do not fit into the core.
    NoMacroSpace,
    /// Straps could not be connected.
    BrokenGrid,
    /// The power grid does not reach something.
    Unpowered,
    /// A Liberty file asks for faster edges than any cell can drive.
    FastEdges,
    /// Repair after routing did not understand a net.
    BrokenRepair,
    /// Magic wrote a GDSII file with several designs.
    ManyTopCells,
    /// What OpenROAD itself says about an error in the script of an ECO.
    EcoScript,
    /// Two netlists of the flow do not do the same.
    NotEquivalent,
}

impl Signal {
    /// Failed connections to a server. A changed host key also causes the message about unknown ones.
    pub(crate) const SSH: [Self; 8] = [
        Self::SshNoClient,
        Self::SshNoHost,
        Self::SshRefused,
        Self::SshTimeout,
        Self::SshChangedKey,
        Self::SshUnknownKey,
        Self::SshDenied,
        Self::SshLost,
    ];

    /// Problems with macros and power. What else the log says is then a consequence of them.
    pub(crate) const MACROS: [Self; 8] = [
        Self::UnknownInstance,
        Self::UnplacedMacro,
        Self::NoMacroSpace,
        Self::BrokenGrid,
        Self::Unpowered,
        Self::FastEdges,
        Self::BrokenRepair,
        Self::ManyTopCells,
    ];
}

/// Has two meanings: there is no such file, or it has no such section.
const LIBRARY: &str = "error, library file";

/// Case does not matter.
const PATTERNS: &[(&str, Signal)] = &[
    ("failed to run ssh", Signal::SshNoClient),
    ("could not resolve hostname", Signal::SshNoHost),
    ("connection refused", Signal::SshRefused),
    ("connection timed out", Signal::SshTimeout),
    ("operation timed out", Signal::SshTimeout),
    ("no route to host", Signal::SshTimeout),
    ("network is unreachable", Signal::SshTimeout),
    (
        "remote host identification has changed",
        Signal::SshChangedKey,
    ),
    ("host key verification failed", Signal::SshUnknownKey),
    // Followed by the kinds of login that are possible. Files have no such list.
    ("permission denied (publickey", Signal::SshDenied),
    ("permission denied (password", Signal::SshDenied),
    ("permission denied (keyboard", Signal::SshDenied),
    ("permission denied (gssapi", Signal::SshDenied),
    ("permission denied (hostbased", Signal::SshDenied),
    ("too many authentication failures", Signal::SshDenied),
    ("connection to the server was lost", Signal::SshLost),
    ("failed to spawn 'sh'", Signal::NoShell),
    ("failed to spawn 'docker'", Signal::NoDocker),
    ("cannot connect to the docker daemon", Signal::NoDocker),
    ("failed to connect to the docker api", Signal::NoDocker),
    ("docker daemon is not running", Signal::NoDocker),
    ("open //./pipe/docker", Signal::NoDocker),
    ("no docker image with the tools", Signal::NoImage),
    ("run `docker pull", Signal::NoImage),
    ("unable to find image", Signal::NoImage),
    ("pull access denied", Signal::NoImage),
    ("no such image", Signal::NoImage),
    ("librelane not found", Signal::NoTool),
    ("openroad-flow-scripts not found", Signal::NoTool),
    ("ngspice not found", Signal::NoTool),
    ("xschem not found", Signal::NoTool),
    ("verilator were not found", Signal::NoTool),
    ("icarus verilog was not found", Signal::NoTool),
    ("verilator was not found", Signal::NoTool),
    ("command not found", Signal::NoTool),
    ("sh: 1: ", Signal::NoTool),
    (
        "is not recognized as an internal or external command",
        Signal::NoTool,
    ),
    ("no module named 'librelane'", Signal::NoTool),
    ("pdk ", Signal::NoPdk),
    (".v:", Signal::Position),
    (".sv:", Signal::Position),
    (".vh:", Signal::Position),
    (".svh:", Signal::Position),
    ("' not found!", Signal::NoModule),
    ("is not part of the design", Signal::NoModule),
    ("cannot find file containing module", Signal::NoModule),
    ("can't open input file", Signal::NoModule),
    ("port '", Signal::NoPort),
    ("timestep too small", Signal::Convergence),
    ("iteration limit reached", Signal::MaybeConvergence),
    ("no convergence", Signal::MaybeConvergence),
    ("singular matrix", Signal::MaybeConvergence),
    ("could not find a valid modelname", Signal::NoModel),
    ("can't find model", Signal::NoModel),
    ("unable to find definition of model", Signal::NoModel),
    ("could not find a model for device", Signal::NoModel),
    (LIBRARY, Signal::NoModel),
    ("could not find include file", Signal::NoInclude),
    ("could not find library file", Signal::NoInclude),
    (LIBRARY, Signal::NoInclude),
    ("no such parameter on this device", Signal::NoModel),
    ("unknown subckt", Signal::NoSubcircuit),
    ("cannot find called subcircuit", Signal::NoSubcircuit),
    (
        "too few parameters for subcircuit type",
        Signal::SubcircuitPorts,
    ),
    (
        "too many nodes connected to instance",
        Signal::SubcircuitPorts,
    ),
    ("mismatch of .subckt", Signal::UnbalancedSubcircuit),
    (".subckt/.ends not balanced", Signal::UnbalancedSubcircuit),
    ("unimplemented dot command", Signal::NetlistSyntax),
    ("undefined parameter [", Signal::NetlistSyntax),
    ("expression err: ", Signal::NetlistSyntax),
    ("bad sytax in netlist line", Signal::NetlistSyntax),
    ("instance line, ignored", Signal::NetlistSyntax),
    ("error on line ", Signal::NetlistLine),
    ("error in netlist line ", Signal::NetlistLine),
    (" not in circuit", Signal::UnknownSource),
    (" is not in the circuit", Signal::UnknownSource),
    ("unknown controlling source ", Signal::UnknownSource),
    ("can't find source ", Signal::UnknownSource),
    ("cannot find source ", Signal::UnknownSource),
    ("no such source ", Signal::UnknownSource),
    ("no analysis is enabled", Signal::NoAnalysis),
    ("nothing to simulate", Signal::NoTestbench),
    ("the simulation measured nothing", Signal::NoTestbench),
    ("cannot generate a testbench", Signal::NoTestbench),
    ("circuit to simulate is not clear", Signal::NoTestbench),
    ("there aren't any circuits loaded", Signal::NoCircuit),
    ("no circuit loaded", Signal::NoCircuit),
    ("incomplete or empty netlist", Signal::NoCircuit),
    ("failed measurements: ", Signal::NoMeasurement),
    ("undriven node:", Signal::Schematic),
    ("floating node:", Signal::Schematic),
    ("shorted:", Signal::Schematic),
    ("shorted output node:", Signal::Schematic),
    ("open net:", Signal::Schematic),
    ("goes nowhere", Signal::Schematic),
    ("overlapped instance found:", Signal::Schematic),
    ("not in symbol", Signal::Schematic),
    ("not in schematic", Signal::Schematic),
    ("xschem could not export '", Signal::NoExport),
    ("finished with congestion", Signal::Congestion),
    ("finished with overflow", Signal::Congestion),
    ("congestion too high", Signal::Congestion),
    ("grt-0116", Signal::Congestion),
    ("grt-0118", Signal::Congestion),
    ("grt-0119", Signal::Congestion),
    ("exceeds 100%", Signal::Overfull),
    ("utilization is probably too high", Signal::Overfull),
    ("utilization greater than 100%", Signal::Overfull),
    ("pdn-0185", Signal::Overfull),
    ("gpl-0301", Signal::Overfull),
    ("gpl-0302", Signal::Overfull),
    ("dpl-0036", Signal::Overfull),
    ("detailed placement failed", Signal::Overfull),
    ("setup violation", Signal::SetupViolation),
    // OpenROAD-flow-scripts count them after each stage, and LibreLane lists their corners at the end. OpenROAD
    // also tells how many it is going to repair, in other words.
    ("hold violation count ", Signal::HoldViolation),
    ("hold violations found", Signal::HoldViolation),
    (
        "unable to repair all hold violations",
        Signal::HoldRepairLimit,
    ),
    ("exceeds the slew budget", Signal::SlewBudget),
    ("max slew violation count ", Signal::SlewViolation),
    ("max slew violations found", Signal::SlewViolation),
    ("max cap violation count ", Signal::CapacitanceViolation),
    ("max cap violations found", Signal::CapacitanceViolation),
    ("worst slack", Signal::Slack),
    ("wns ", Signal::Slack),
    ("drc errors found", Signal::Drc),
    ("lvs errors found", Signal::Lvs),
    ("netlists do not match", Signal::Lvs),
    ("mpl-0020", Signal::UnknownInstance),
    ("no macro instance ", Signal::UnknownInstance),
    ("pdn-0235", Signal::UnplacedMacro),
    ("mpl-0004", Signal::NoMacroSpace),
    ("mpl-0040", Signal::NoMacroSpace),
    ("mpl-0048", Signal::NoMacroSpace),
    ("macro that does not fit in the core", Signal::NoMacroSpace),
    (
        "cells area is larger than the outline area",
        Signal::NoMacroSpace,
    ),
    (
        "cells do not fit in the macro placement area",
        Signal::NoMacroSpace,
    ),
    ("pdn-0233", Signal::BrokenGrid),
    ("psm-0069", Signal::Unpowered),
    ("power grid does not reach the macros", Signal::Unpowered),
    ("rsz-0090", Signal::FastEdges),
    ("rsz-0074", Signal::BrokenRepair),
    ("multiple top cells", Signal::ManyTopCells),
    ("eco.tcl, ", Signal::EcoScript),
    ("output failed lec test", Signal::NotEquivalent),
    ("output failed sec test", Signal::NotEquivalent),
    // Older versions of ORFS, with eqy and Yosys.
    ("output failed equivalence test", Signal::NotEquivalent),
    ("failed to prove equivalence", Signal::NotEquivalent),
    ("equivalence check failed", Signal::NotEquivalent),
    ("equivalence successfully proven: 0", Signal::NotEquivalent),
    ("unproven $equiv cells in", Signal::NotEquivalent),
];

static MATCHER: LazyLock<AhoCorasick> = LazyLock::new(|| {
    let patterns = PATTERNS.iter().map(|(text, _)| text);
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .build(patterns)
        .expect("valid patterns")
});

/// Only the end of longer logs is read, to stay within a few milliseconds. The reason of a failure
/// is there.
const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINE_BYTES: usize = 1000;
/// Evidence is shown in one line.
const MAX_EVIDENCE_CHARS: usize = 300;
/// How far apart lines may be that belong to the same message.
const MAX_BETWEEN: usize = 100;
/// Syntax errors tend to cause others.
const MAX_POSITIONS: usize = 5;

#[derive(Debug, Clone)]
pub(crate) struct Evidence {
    pub(crate) text: String,
    pub(crate) node_id: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Found {
    /// First line with each signal. The last one of those that later stages repair.
    first: BTreeMap<Signal, Evidence>,
    /// Errors at a position in a Verilog file.
    pub(crate) positions: Vec<(Position, Evidence)>,
    /// Last worst setup slack that was printed.
    pub(crate) slack: Option<(f64, Evidence)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Position {
    pub(crate) path: String,
    pub(crate) line: u32,
}

impl Found {
    pub(crate) fn get(&self, signal: Signal) -> Option<&Evidence> {
        self.first.get(&signal)
    }
}

pub(crate) fn scan(logs: &[LogLine]) -> Found {
    let mut bytes = 0;
    let recent = logs.iter().rev().take_while(|line| {
        bytes += line.text.len().min(MAX_LINE_BYTES);
        bytes <= MAX_BYTES
    });
    let start = logs.len() - recent.count();

    let mut found = Found::default();
    let mut positions = HashSet::new();
    for (index, line) in logs.iter().enumerate().skip(start) {
        let text = truncated(&line.text, MAX_LINE_BYTES);
        let evidence = || evidence_of(line);
        for hit in MATCHER.find_overlapping_iter(text) {
            let signal = PATTERNS[hit.pattern().as_usize()].1;
            match signal {
                Signal::Position => {
                    if found.positions.len() < MAX_POSITIONS
                        && is_error(text)
                        && let Some(position) = position(text, hit.end())
                        && positions.insert(position.clone())
                    {
                        found.positions.push((position, evidence()));
                    }
                }
                Signal::Slack => {
                    if let Some(slack) = setup_slack(text) {
                        found.slack = Some((slack, evidence()));
                    }
                }
                Signal::HoldViolation | Signal::SlewViolation | Signal::CapacitanceViolation => {
                    match has_violations(text, hit.start()) {
                        true => found.first.insert(signal, evidence()),
                        false => found.first.remove(&signal),
                    };
                }
                _ if found.first.contains_key(&signal) => {}
                Signal::NetlistLine => {
                    let mut evidence = evidence();
                    // Lines of other corners may be between them.
                    let lines = logs[index + 1..].iter().take(MAX_BETWEEN);
                    let lines = lines.filter(|other| other.node_id == line.node_id);
                    for line in lines.take(2) {
                        evidence.text.push(' ');
                        evidence.text += truncated(line.text.trim(), MAX_EVIDENCE_CHARS);
                    }
                    found.first.insert(signal, evidence);
                }
                _ if is_meant(signal, text, hit.start()) => {
                    found.first.insert(signal, evidence());
                }
                _ => {}
            }
        }
    }
    found
}

pub(crate) fn evidence_of(line: &LogLine) -> Evidence {
    let text = truncated(&line.text, MAX_LINE_BYTES).trim();
    Evidence {
        text: text.chars().take(MAX_EVIDENCE_CHARS).collect(),
        node_id: line.node_id.clone(),
    }
}

fn truncated(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

pub(crate) fn contains(text: &str, part: &str) -> bool {
    let (text, part) = (text.as_bytes(), part.as_bytes());
    text.windows(part.len())
        .any(|window| window.eq_ignore_ascii_case(part))
}

fn is_error(text: &str) -> bool {
    contains(text, "error") && !contains(text, "warning")
}

/// The voltage or current source that a line says is missing.
pub(crate) fn missing_source(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let name_after = |start: usize| {
        let rest =
            text[start..].trim_start_matches(|c: char| c.is_whitespace() || ":\"'`".contains(c));
        let is_end = |c: char| c.is_whitespace() || "\"'`,;:".contains(c);
        let name = &rest[..rest.find(is_end).unwrap_or(rest.len())];
        name.trim_end_matches('.')
    };
    // `Voltage source, current source, or resistor named "vin" is not in the circuit`
    // `f1: unknown controlling source vsense`
    for before in ["resistor named ", "unknown controlling source "] {
        if let Some(at) = lower.find(before) {
            return Some(name_after(at + before.len())).filter(|name| !name.is_empty());
        }
    }
    let at = lower.rfind("source ")? + "source ".len();
    let name = name_after(at);
    let rest = &lower[at + lower[at..].find(&name.to_ascii_lowercase())? + name.len()..];
    let rest = rest.trim_start_matches(['"', '\'', '`', ' ']);
    // `Noise input source vin not in circuit`
    let is_missing = ["not in ", "is not in "]
        .iter()
        .any(|end| rest.starts_with(end));
    // Other tools use these words as well: `cannot find source file a.c`
    let is_source = name.to_ascii_lowercase().starts_with(['v', 'i']) && !name.contains('/');
    (!name.is_empty() && (is_missing || is_source)).then_some(name)
}

/// Patterns that are too general by themselves.
fn is_meant(signal: Signal, text: &str, start: usize) -> bool {
    match signal {
        // `ssh: connect to host lab port 22: Connection refused`. Tools have connections of their own.
        Signal::SshRefused | Signal::SshTimeout => {
            contains(text, "connect to host") || contains(text, "banner exchange")
        }
        // `sh: 1: yosys: not found`
        Signal::NoTool if text[start..].starts_with("sh: 1: ") => text.ends_with("not found"),
        Signal::NoPdk => contains(text, "not found") && is_error(text),
        // `ERROR, library file a.lib, section definition tt not found`
        Signal::NoModel | Signal::NoInclude
            if text[start..].len() >= LIBRARY.len()
                && text[start..start + LIBRARY.len()].eq_ignore_ascii_case(LIBRARY) =>
        {
            contains(text, "section definition") == (signal == Signal::NoModel)
        }
        Signal::UnknownSource => missing_source(text).is_some(),
        Signal::Schematic => is_message(text),
        // `port 'clk' not found`
        Signal::NoPort => contains(&text[start..], "' not found"),
        // `ERROR: Module `top' not found!`
        Signal::NoModule => is_error(text),
        // `Error: eco.tcl, 3 invalid command name "foo"`
        Signal::EcoScript => contains(&text[..start], "error: "),
        // `ERROR: Found 3 unproven $equiv cells in 'equiv_status -assert'.`
        Signal::NotEquivalent if text[start..].starts_with("unproven") => is_error(text),
        Signal::SetupViolation => has_violations(text, start),
        Signal::Drc | Signal::Lvs => {
            let mut words = text[..start].split_whitespace().rev();
            words.find_map(|word| word.parse::<u64>().ok()) != Some(0)
        }
        _ => true,
    }
}

/// Not `setup violation count 0`, and not `No setup violations found`.
fn has_violations(text: &str, start: usize) -> bool {
    let last = text.split_whitespace().next_back().unwrap_or_default();
    last.parse() != Ok(0) && !contains(&text[..start], "no ")
}

/// The position around `.v:`, which ends at `end`.
fn position(text: &str, end: usize) -> Option<Position> {
    let digits = text[end..].bytes().take_while(u8::is_ascii_digit).count();
    let line = text[end..end + digits].parse().ok()?;
    let head = &text[..end - 1];
    let separators = |c: char| c.is_whitespace() || "\"'`([<".contains(c);
    let start = head.rfind(separators).map_or(0, |i| {
        i + head[i..].chars().next().map_or(1, char::len_utf8)
    });
    let path = head[start..].trim_start_matches("./");
    (!path.is_empty() && line > 0).then(|| Position {
        path: path.into(),
        line,
    })
}

/// From lines such as `wns max -0.35` and `worst slack -0.35`.
fn setup_slack(text: &str) -> Option<f64> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let (value, name) = words.split_last()?;
    let name: Vec<&str> = name.iter().map(String::as_str).collect();
    let is_setup = matches!(
        name[..],
        ["wns"] | ["wns", "max"] | ["worst", "slack"] | ["worst", "slack", "max"]
    );
    let slack = value.parse().ok().filter(|_| is_setup);
    // OpenSTA prints a huge number if there are no paths.
    slack.filter(|slack: &f64| slack.abs() < 1e29)
}
