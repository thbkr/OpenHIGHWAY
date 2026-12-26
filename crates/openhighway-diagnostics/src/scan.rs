//! Finds the lines that matter in a log.

use aho_corasick::AhoCorasick;
use openhighway_core::LogLine;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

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
    /// The netlists have neither a testbench nor a circuit that one could be made for.
    NoTestbench,
    /// There is a circuit, but nothing tells what to simulate.
    NoAnalysis,
    /// The same in the words of ngspice, which may also be a consequence of other errors.
    NoCircuit,
    NoMeasurement,
    Congestion,
    /// The core area is too small for the cells or the power grid.
    Overfull,
    SetupViolation,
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
    ("no analysis is enabled", Signal::NoAnalysis),
    ("nothing to simulate", Signal::NoTestbench),
    ("the simulation measured nothing", Signal::NoTestbench),
    ("cannot generate a testbench", Signal::NoTestbench),
    ("circuit to simulate is not clear", Signal::NoTestbench),
    ("there aren't any circuits loaded", Signal::NoCircuit),
    ("no circuit loaded", Signal::NoCircuit),
    ("incomplete or empty netlist", Signal::NoCircuit),
    ("failed measurements: ", Signal::NoMeasurement),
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
    ("worst slack", Signal::Slack),
    ("wns ", Signal::Slack),
    ("drc errors found", Signal::Drc),
    ("lvs errors found", Signal::Lvs),
    ("netlists do not match", Signal::Lvs),
    ("mpl-0020", Signal::UnknownInstance),
    ("no macro instance ", Signal::UnknownInstance),
    ("pdn-0235", Signal::UnplacedMacro),
    ("mpl-0004", Signal::NoMacroSpace),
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
    /// First line with each signal.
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
        let evidence = || Evidence {
            text: text.trim().chars().take(MAX_EVIDENCE_CHARS).collect(),
            node_id: line.node_id.clone(),
        };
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

fn truncated(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

fn contains(text: &str, part: &str) -> bool {
    let (text, part) = (text.as_bytes(), part.as_bytes());
    text.windows(part.len())
        .any(|window| window.eq_ignore_ascii_case(part))
}

fn is_error(text: &str) -> bool {
    contains(text, "error") && !contains(text, "warning")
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
        // `port 'clk' not found`
        Signal::NoPort => contains(&text[start..], "' not found"),
        // `ERROR: Module `top' not found!`
        Signal::NoModule => is_error(text),
        // `setup violation count 0`, and `No setup violations found`
        Signal::SetupViolation => {
            let last = text.split_whitespace().next_back().unwrap_or_default();
            last.parse() != Ok(0) && !contains(&text[..start], "no ")
        }
        Signal::Drc | Signal::Lvs => {
            let mut words = text[..start].split_whitespace().rev();
            words.find_map(|word| word.parse::<u64>().ok()) != Some(0)
        }
        _ => true,
    }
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
