//! The rule for schematics with broken connections. Xschem writes the netlist nevertheless, but newer versions
//! end with an error, so that nothing is simulated:
//!
//! ```text
//! -----------/workspace/ana/tb.sch
//! Error: undriven node: in
//! -----------/workspace/ana/amp.sch
//! Error: Net shorted: out - bias
//! -----------/workspace/ana/tb.sch
//! ```

use openhighway_core::{DiagnosticSeverity, FlowDiagnostic};

use crate::fixes;
use crate::rules::{Context, InFile, in_project};
use crate::scan::{Evidence, Signal, evidence_of};

const RULE: &str = "spice.schematic_connectivity";
/// Before the path of the sheet that the next messages are about.
const SHEET: &str = "-----------";
/// What Xschem says is shorted: `Net`, `Net to net`, `Instance pin`, `Bus tap` or `Pass_through symbol`.
const SHORTED: [&str; 4] = ["net", "pin", "tap", "symbol"];
/// Followed by a number, for nodes without a label.
const UNNAMED: &str = "#net";
/// Names in a title.
const MAX_NAMED: usize = 4;
/// Broken sheets tend to have several problems.
const MAX_DIAGNOSTICS: usize = 5;

/// What is wrong, in the order in which it should be corrected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Problem {
    /// An instance on top of another one, whose pins it shorts.
    Overlapping,
    /// Two names for the same node.
    Shorted,
    /// Only inputs are connected to it.
    Undriven,
    /// A symbol and its schematic have other pins.
    Pins,
    /// Xschem calls the others warnings. They only stop it if its settings say so.
    ManyOutputs,
    Open,
}

impl Problem {
    fn is_warning(self) -> bool {
        matches!(self, Self::ManyOutputs | Self::Open)
    }
}

/// Whether a line is a message about one of the problems.
pub(crate) fn is_message(line: &str) -> bool {
    Message::parse(line).is_some()
}

/// A message of Xschem.
#[derive(Debug, PartialEq)]
struct Message<'a> {
    problem: Problem,
    /// Of the nodes, or of the instances.
    names: Vec<&'a str>,
    /// The symbol with the pins.
    symbol: Option<&'a str>,
}

impl<'a> Message<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut text = line.trim();
        for level in ["Error:", "Warning:"] {
            text = text.strip_prefix(level).unwrap_or(text).trim_start();
        }
        let message = |problem, names: Vec<&'a str>| {
            let names: Vec<&str> = names.into_iter().map(str::trim).collect();
            let is_complete = names.iter().all(|name| !name.is_empty());
            is_complete.then_some(Self {
                problem,
                names,
                symbol: None,
            })
        };
        for (start, problem) in [
            ("undriven node:", Problem::Undriven),
            ("floating node:", Problem::Undriven),
            ("shorted output node:", Problem::ManyOutputs),
            ("open net:", Problem::Open),
        ] {
            if let Some(name) = text.strip_prefix(start) {
                return message(problem, vec![name]);
            }
        }
        // `node: a goes nowhere`
        if let Some(name) = text.strip_prefix("node:") {
            return message(Problem::Open, vec![name.strip_suffix("goes nowhere")?]);
        }
        // `overlapped instance found: p3(devices/ipin.sym) -> p1`
        if let Some(both) = text.strip_prefix("overlapped instance found:") {
            let (upper, lower) = both.split_once("->")?;
            let upper = upper.split('(').next().unwrap_or(upper);
            return message(Problem::Overlapping, vec![upper, lower]);
        }
        // `Symbol amp.sym: schematic pin: bias not in symbol`
        if let Some(rest) = text.strip_prefix("Symbol ") {
            let (symbol, pin) = rest.split_once(": ")?;
            let name = match pin.strip_prefix("schematic pin:") {
                Some(name) => name.strip_suffix("not in symbol"),
                None => pin
                    .strip_prefix("symbol pin:")?
                    .strip_suffix("not in schematic"),
            };
            let symbol = Some(symbol.trim());
            return message(Problem::Pins, vec![name?]).map(|m| Self { symbol, ..m });
        }
        // `Net shorted: a - b`, `Instance pin shorted: a - b`
        let (what, both) = text.split_once("shorted:")?;
        let (one, other) = both.split_once(" - ")?;
        let what = what.trim_end().to_ascii_lowercase();
        let is_meant = SHORTED.iter().any(|end| what.ends_with(end));
        message(Problem::Shorted, vec![one, other]).filter(|_| is_meant)
    }
}

/// All messages about the same problem of a sheet.
struct Group<'a> {
    problem: Problem,
    /// As Xschem calls it, which may be a path in a container. None if it did not say so.
    sheet: Option<&'a str>,
    symbol: Option<&'a str>,
    /// Each name once.
    names: Vec<&'a str>,
    evidence: Evidence,
}

/// Name of a schematic or symbol without its directory and extension.
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn is_schematic(path: &str) -> bool {
    path.ends_with(".sch")
}

/// `'a', 'b' and 3 more`
fn quoted(names: &[&str]) -> String {
    let shown = names.iter().take(MAX_NAMED);
    let shown: Vec<String> = shown.map(|name| format!("'{name}'")).collect();
    match (names.len().saturating_sub(MAX_NAMED), &shown[..]) {
        (0, [first @ .., last]) if !first.is_empty() => {
            format!("{} and {last}", first.join(", "))
        }
        (0, _) => shown.concat(),
        (more, _) => format!("{} and {more} more", shown.join(", ")),
    }
}

/// What the log says about the schematics.
#[derive(Default)]
struct Report<'a> {
    groups: Vec<Group<'a>>,
    /// All sheets, starting with the one that was exported.
    sheets: Vec<&'a str>,
}

impl<'a> Report<'a> {
    fn read(cx: &'a Context) -> Self {
        let mut report = Self::default();
        for line in &cx.request.logs {
            let text = line.text.trim();
            if let Some(sheet) = text.strip_prefix(SHEET).filter(|path| is_schematic(path)) {
                report.sheets.push(sheet);
                continue;
            }
            let Some(message) = Message::parse(text) else {
                continue;
            };
            let sheet = report.sheets.last().copied();
            let Message {
                problem, symbol, ..
            } = message;
            // The names of a short belong together.
            let is_pair = matches!(problem, Problem::Shorted | Problem::Overlapping);
            let mut groups = report.groups.iter_mut();
            let group = groups.find(|group| {
                (group.problem, group.sheet, group.symbol) == (problem, sheet, symbol)
                    && (!is_pair || group.names == message.names)
            });
            match group {
                Some(group) => {
                    for name in message.names {
                        if !group.names.contains(&name) {
                            group.names.push(name);
                        }
                    }
                }
                None => report.groups.push(Group {
                    problem,
                    sheet,
                    symbol,
                    names: message.names,
                    evidence: evidence_of(line),
                }),
            }
        }
        report.drop_consequences();
        report
    }

    /// One of the names of a shorted node has nothing that drives it.
    fn drop_consequences(&mut self) {
        let shorted: Vec<(Option<&str>, &str)> = self
            .groups
            .iter()
            .filter(|group| group.problem == Problem::Shorted)
            .flat_map(|group| group.names.iter().map(|name| (group.sheet, *name)))
            .collect();
        for group in &mut self.groups {
            if group.problem == Problem::Undriven || group.problem.is_warning() {
                let sheet = group.sheet;
                group.names.retain(|name| !shorted.contains(&(sheet, name)));
            }
        }
        self.groups.retain(|group| !group.names.is_empty());
        if self.groups.iter().any(|group| !group.problem.is_warning()) {
            self.groups.retain(|group| !group.problem.is_warning());
        }
        self.groups.sort_by_key(|group| group.problem);
    }

    /// The path in the workspace of a sheet, which may not be among the sources. None if it is somewhere else,
    /// such as a cell of the PDK.
    fn path_of(&self, cx: &Context, sheet: &str) -> Option<String> {
        let first = self.sheets.first()?;
        let sources = cx.project().source_files.iter();
        // The one that was exported is a source, which tells where the workspace is for Xschem.
        let roots = sources.filter_map(|source| {
            let root = first.strip_suffix(source.as_str())?;
            (root.is_empty() || root.ends_with('/')).then_some(root)
        });
        match roots.min_by_key(|root| root.len()) {
            Some(root) => sheet.strip_prefix(root).map(String::from),
            None => {
                let path = in_project(cx.project(), sheet);
                cx.project().source_files.contains(&path).then_some(path)
            }
        }
    }
}

/// The schematic of a problem: its path, if it can be opened, and what it is called.
fn schematic_of(cx: &Context, report: &Report, group: &Group) -> (Option<String>, String) {
    let sources = || cx.project().source_files.iter().filter(|p| is_schematic(p));
    let known = |path: String| (Some(path.clone()), path);
    // Older versions only tell about the pins at the end, when all sheets were read.
    let own = group.symbol.and_then(|symbol| {
        let is_own = |path: &str| stem(path) == stem(symbol);
        let sheet = report.sheets.iter().find(|path| is_own(path));
        let sheet = sheet.and_then(|sheet| report.path_of(cx, sheet));
        sheet.or_else(|| sources().find(|path| is_own(path)).cloned())
    });
    if let Some(path) = own {
        return known(path);
    }
    if let Some(sheet) = group.sheet {
        let path = report.path_of(cx, sheet);
        return path.map_or_else(|| (None, sheet.into()), known);
    }
    // `backend 'spice' error: Xschem could not export 'ana/tb.sch'`
    let failed = cx.found.get(Signal::NoExport);
    let failed = failed.and_then(|evidence| evidence.text.split_once("export '"));
    let failed = failed.and_then(|(_, rest)| rest.split('\'').next());
    let path = failed
        .map(String::from)
        .or_else(|| sources().next().cloned());
    known(path.unwrap_or_default())
}

/// The line of a schematic with a label or an instance: `C {lab_pin.sym} 80 0 0 0 {name=p1 lab=in}`.
fn line_of(text: &str, problem: Problem, names: &[&str]) -> Option<u32> {
    // Of a bus, whose bits have names of their own.
    let base = |name: &str| name.split('[').next().unwrap_or_default().to_string();
    let key = match problem {
        Problem::Overlapping => "name=",
        _ => "lab=",
    };
    let has = |line: &str, name: &str| {
        let words = line.split(|c: char| c.is_whitespace() || "{}".contains(c));
        let mut words = words.filter_map(|word| word.strip_prefix(key));
        words.any(|word| base(word.trim_matches('"')) == base(name))
    };
    // The numbers of nodes without a label change with each edit.
    let names = || names.iter().filter(|name| !name.starts_with(UNNAMED));
    let find = |start: &str| {
        names().find_map(|name| {
            let mut lines = text.lines();
            lines.position(|line| line.starts_with(start) && has(line, name))
        })
    };
    // Wires have the names of their labels.
    let line = find("C ").or_else(|| find(""))?;
    u32::try_from(line + 1).ok()
}

/// Title and explanation. `place` is the schematic.
fn explain(group: &Group, place: &str) -> (String, String) {
    let names = &group.names[..];
    let list = quoted(names);
    let is_one = names.len() == 1;
    let (nodes, are, them) = match is_one {
        true => ("node", "is", "it"),
        false => ("nodes", "are", "them"),
    };
    let (title, summary) = match group.problem {
        Problem::Shorted => (
            format!("Shorted schematic nodes {list}"),
            format!(
                "In the schematic '{place}', {list} are names of the same node: a wire, a label or a pin connects them. Remove that connection, or use only one of the names."
            ),
        ),
        Problem::Undriven => (
            format!("Unconnected schematic {nodes} {list}"),
            format!(
                "In the schematic '{place}', nothing drives the {nodes} {list}: only inputs, such as the gate of a transistor, are connected to {them}. Connect {them} to a source, an output or an input pin of the schematic (`ipin`), or correct the label, which has to be the same wherever the node is used."
            ),
        ),
        Problem::Overlapping => (
            format!("Overlapping schematic instances {list}"),
            format!(
                "In the schematic '{place}', the instances {list} are at the same place, so that their pins are connected to each other. Often one is a copy that was not moved. Delete or move it."
            ),
        ),
        Problem::Pins => {
            // Its path may be one in a container.
            let symbol = group.symbol.unwrap_or_default();
            let symbol = symbol.rsplit('/').next().unwrap_or(symbol);
            let (pins, are) = match is_one {
                true => ("pin", "is"),
                false => ("pins", "are"),
            };
            (
                format!(
                    "Symbol '{}' has other pins than its schematic",
                    stem(symbol)
                ),
                format!(
                    "The {pins} {list} {are} only in one of the schematic '{place}' and its symbol '{symbol}'. Both need the same pins with the same names."
                ),
            )
        }
        Problem::ManyOutputs => (
            format!("Several outputs drive the schematic {nodes} {list}"),
            format!(
                "In the schematic '{place}', more than one output is connected to the {nodes} {list}. Disconnect all but one of them."
            ),
        ),
        Problem::Open => (
            format!("Unconnected schematic {nodes} {list}"),
            format!(
                "In the schematic '{place}', the {nodes} {list} {are} connected to a single pin or to none. Connect {them} to something else, remove {them}, or correct the label, which has to be the same wherever the node is used."
            ),
        ),
    };
    let is_unnamed = names.iter().any(|name| name.starts_with(UNNAMED));
    let note = match is_unnamed {
        true => format!(
            " Names that start with '{UNNAMED}' are those of wires and pins without a label."
        ),
        false => String::new(),
    };
    (title, summary + &note)
}

/// Nodes that nothing drives, shorts, and other problems that Xschem finds while it exports a netlist.
pub(crate) fn connections(cx: &Context) -> Vec<FlowDiagnostic> {
    if cx.found.get(Signal::Schematic).is_none() {
        return vec![];
    }
    let report = Report::read(cx);
    // Other tools may use the same words.
    let has_schematic = cx.source(&["sch"]).is_some();
    if report.sheets.is_empty() && !has_schematic {
        return vec![];
    }
    let failed = cx.request.failed_node_id.as_ref();
    // Older versions of Xschem go on, so that something else may have stopped the run.
    let has_stopped = |group: &Group| {
        cx.failed()
            && group
                .evidence
                .node_id
                .as_ref()
                .is_none_or(|n| Some(n) == failed)
    };
    let groups = report.groups.iter();
    let groups = groups.filter(|group| !group.problem.is_warning() || has_stopped(group));
    let diagnostics = groups.take(MAX_DIAGNOSTICS).map(|group| {
        let (path, place) = schematic_of(cx, &report, group);
        let (title, summary) = explain(group, &place);
        let mut diagnostic = cx.diagnostic(RULE, &title, summary, Some(&group.evidence), vec![]);
        if !has_stopped(group) {
            diagnostic.severity = DiagnosticSeverity::Warning;
        }
        let Some(path) = path else {
            return diagnostic;
        };
        let text = cx.read(&path);
        let line = text.and_then(|text| line_of(&text, group.problem, &group.names));
        diagnostic.quick_fixes.push(fixes::open_file(&path, line));
        diagnostic.line_number = line;
        diagnostic.in_file(path)
    });
    diagnostics.collect()
}
