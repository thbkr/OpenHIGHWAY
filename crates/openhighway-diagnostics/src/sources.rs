//! The rule for analyses that name a voltage or current source that the circuit does not have.

use openhighway_core::{AnalogAnalysisSpec, FlowDiagnostic};
use openhighway_workspace::{is_verilog, is_verilog_header};
use std::collections::BTreeSet;

use crate::devices::closest;
use crate::fixes;
use crate::rules::Context;
use crate::scan::{Signal, missing_source};
use crate::spice::{MAX_LISTED, Place, at};

/// Input and supply of the testbench that the SPICE backend generates for a bare amplifier, if the project
/// has analyses of its own.
const GENERATED_INPUT: &str = "Vin";
const GENERATED_SUPPLY: &str = "Vsupply";
/// Ports that get the supply, as in `amplifier_node` of the SPICE backend.
const SUPPLY_PORTS: [&str; 6] = ["vdd", "avdd", "vdda", "vcc", "avcc", "vpwr"];
/// Netlists may include each other.
const MAX_FILES: usize = 50;

/// The name of a source in the Analog Setup.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Setting {
    text: &'static str,
    /// What the UI calls the field.
    field: &'static str,
}

const NOISE_INPUT: Setting = Setting {
    text: "the input source of the noise analysis",
    field: "noise_input_source",
};
const DC_SOURCE: Setting = Setting {
    text: "the source of the DC sweep",
    field: "dc_source",
};
/// Is next to the first one.
const SECOND_DC_SOURCE: Setting = Setting {
    text: "the second source of the DC sweep",
    ..DC_SOURCE
};

/// What looks for a source.
#[derive(Debug, Clone, Copy, PartialEq)]
enum User<'a> {
    Noise,
    Dc,
    TransferFunction,
    /// A device with this name, whose value depends on the current through the source.
    Device(&'a str),
    Unknown,
}

impl<'a> User<'a> {
    /// From the message of ngspice, in lower case.
    fn of(message: &'a str) -> Self {
        // `fatal error: f1: unknown controlling source vsense`
        if let Some((before, _)) = message.split_once(": unknown controlling source") {
            return Self::Device(before.rsplit([' ', ':']).next().unwrap_or_default());
        }
        match () {
            _ if message.contains("noise input source") => Self::Noise,
            _ if message.contains("dc transfer function") => Self::Dc,
            _ if message.contains("transfer function source") => Self::TransferFunction,
            _ => Self::Unknown,
        }
    }

    /// Where the setup of the project has the name for it.
    fn setting(self) -> Option<Setting> {
        match self {
            Self::Noise => Some(NOISE_INPUT),
            Self::Dc => Some(DC_SOURCE),
            _ => None,
        }
    }

    fn describe(self) -> String {
        match self {
            Self::Noise => "The noise analysis".into(),
            Self::Dc => "The DC sweep".into(),
            Self::TransferFunction => "The transfer function analysis".into(),
            Self::Device(name) => format!("The device '{name}'"),
            Self::Unknown => "An analysis or a command".into(),
        }
    }
}

/// A voltage or current source outside of all subcircuits.
#[derive(Debug, Clone, PartialEq)]
struct Source {
    name: String,
    /// Whether it has a value for small-signal analyses. The input of a noise analysis needs one.
    has_ac: bool,
    /// None if it is in the generated testbench.
    file: Option<(String, u32)>,
}

/// What the circuit files of a project have at their top level.
#[derive(Debug, Default)]
struct Circuit {
    sources: Vec<Source>,
    has_devices: bool,
    /// Commands of its own replace the analyses of the project.
    has_control: bool,
    has_subcircuit: bool,
    /// Whether one of these has a port for the supply.
    has_supply_port: bool,
    includes: Vec<String>,
}

fn starts_with(name: &str, letters: &[char]) -> bool {
    let first = name.chars().next().unwrap_or_default();
    letters.contains(&first.to_ascii_lowercase())
}

fn has_ac<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    words.any(|word| word.eq_ignore_ascii_case("ac"))
}

/// The words of a value such as `dc 0.9 ac=1` and `"ac 1"`.
fn value_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || "=()\"'{}".contains(c))
}

impl Circuit {
    fn read_netlist(&mut self, path: &str, text: &str) {
        let (mut depth, mut in_control, mut in_source) = (0u32, false, false);
        for (number, line) in (1..).zip(text.lines()) {
            let line = line.split(';').next().unwrap_or_default().trim();
            if line.is_empty() || line.starts_with('*') {
                continue;
            }
            if let Some(more) = line.strip_prefix('+') {
                if let Some(source) = self.sources.last_mut().filter(|_| in_source) {
                    source.has_ac |= has_ac(value_words(more));
                }
                continue;
            }
            in_source = false;
            let mut words = line.split_whitespace();
            let name = words.next().unwrap_or_default();
            match name.to_ascii_lowercase().as_str() {
                ".control" => (self.has_control, in_control) = (true, true),
                ".endc" => in_control = false,
                _ if in_control => {}
                ".subckt" => {
                    depth += 1;
                    self.has_subcircuit = true;
                    let is_supply =
                        |port: &str| SUPPLY_PORTS.iter().any(|p| p.eq_ignore_ascii_case(port));
                    self.has_supply_port |= words.skip(1).any(is_supply);
                }
                ".ends" => depth = depth.saturating_sub(1),
                ".include" | ".inc" => {
                    let file = line[name.len()..].trim().trim_matches(['"', '\'']);
                    // Relative to the netlist.
                    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
                    self.includes.push(match dir {
                        "" => file.into(),
                        _ if file.starts_with('/') => file.into(),
                        dir => format!("{dir}/{file}"),
                    });
                }
                _ if depth > 0 || !starts_with(name, &['v', 'i']) => {
                    self.has_devices |=
                        depth == 0 && name.starts_with(|c: char| c.is_ascii_alphabetic());
                }
                _ => {
                    self.has_devices = true;
                    in_source = true;
                    self.sources.push(Source {
                        name: name.into(),
                        // After both nodes.
                        has_ac: has_ac(words.skip(2).flat_map(value_words)),
                        file: Some((path.into(), number)),
                    });
                }
            }
        }
    }

    /// Reads the sources of a schematic: `C {devices/vsource.sym} 0 0 0 0 {name=V1 value="dc 0.9 ac 1"}`.
    /// `is_only` tells that there is no other one that could be its testbench.
    fn read_schematic(&mut self, path: &str, text: &str, is_only: bool) {
        let has_ports = ["/ipin.sym", "/opin.sym", "/iopin.sym"]
            .iter()
            .any(|symbol| text.contains(symbol) || text.contains(&symbol.replace('/', "{")));
        let mut sources = Vec::new();
        let (mut number, mut read) = (1, 0);
        for (start, _) in text.match_indices("C {") {
            if start > 0 && !text[..start].ends_with('\n') {
                continue;
            }
            number += text[read..start].matches('\n').count() as u32;
            read = start;
            let Some((symbol, rest)) = text[start + 3..].split_once('}') else {
                continue;
            };
            let symbol = symbol.rsplit('/').next().unwrap_or_default();
            if !["vsource", "isource", "ammeter"]
                .iter()
                .any(|kind| symbol.starts_with(kind))
            {
                continue;
            }
            // Properties may have several lines, and braces with a backslash.
            let properties = rest.split_once('{').map_or("", |(_, rest)| rest);
            let end = properties
                .match_indices('}')
                .find(|(at, _)| !properties[..*at].ends_with('\\'));
            let properties = &properties[..end.map_or(properties.len(), |(at, _)| at)];
            let mut words = properties.split_whitespace();
            let name = words.find_map(|word| word.strip_prefix("name="));
            let name = name.map(|name| name.trim_matches('"'));
            if let Some(name) = name.filter(|name| starts_with(name, &['v', 'i'])) {
                sources.push(Source {
                    name: name.into(),
                    has_ac: has_ac(value_words(properties)),
                    file: Some((path.into(), number)),
                });
            }
        }
        // One with ports is a cell, which is exported as a subcircuit, unless it has its own supply.
        let has_supply = sources
            .iter()
            .any(|source| starts_with(&source.name, &['v']));
        let is_cell = has_ports && !(has_supply && is_only);
        match is_cell {
            true => self.has_subcircuit = true,
            false => {
                self.has_devices = true;
                self.sources.extend(sources);
            }
        }
    }

    /// Reads the circuit files of the project. None if some of them cannot be read.
    fn of(cx: &Context) -> Option<Self> {
        let is_circuit = |path: &&String| {
            !(is_verilog(path) || is_verilog_header(path) || path.ends_with(".sym"))
        };
        let files: Vec<&String> = cx
            .project()
            .source_files
            .iter()
            .filter(is_circuit)
            .collect();
        if files.is_empty() {
            return None;
        }
        let is_schematic = |path: &str| path.ends_with(".sch");
        let is_only = files.iter().filter(|path| is_schematic(path)).count() == 1;
        let mut circuit = Self::default();
        for path in &files {
            let text = cx.read(path)?;
            match is_schematic(path) {
                true => circuit.read_schematic(path, &text, is_only),
                false => circuit.read_netlist(path, &text),
            }
        }
        // What these have does not make a testbench, but its sources are there.
        let mut included = Self::default();
        let mut pending = std::mem::take(&mut circuit.includes);
        let mut seen: BTreeSet<String> = files.into_iter().cloned().collect();
        while let Some(path) = pending.pop() {
            if seen.len() < MAX_FILES
                && seen.insert(path.clone())
                && let Some(text) = cx.read(&path)
            {
                included.read_netlist(&path, &text);
                pending.append(&mut included.includes);
            }
        }
        circuit.sources.extend(included.sources);
        Some(circuit)
    }

    /// Whether the backend generates a testbench for the analyses of the project.
    fn is_bare(&self) -> bool {
        self.has_subcircuit && !self.has_devices && !self.has_control
    }

    fn add_generated(&mut self) {
        let mut add = |name: &str, has_ac| {
            self.sources.push(Source {
                name: name.into(),
                has_ac,
                file: None,
            });
        };
        add(GENERATED_INPUT, true);
        if self.has_supply_port {
            add(GENERATED_SUPPLY, false);
        }
    }

    /// The source that is meant by the name of one that does not exist, if there is not much doubt about it.
    fn meant(&self, name: &str, user: User) -> Option<&Source> {
        let is_possible = |source: &&Source| match user {
            User::Device(_) => starts_with(&source.name, &['v']),
            _ => true,
        };
        let mut possible: Vec<&Source> = self.sources.iter().filter(is_possible).collect();
        if user == User::Noise && possible.iter().any(|source| source.has_ac) {
            possible.retain(|source| source.has_ac);
        }
        let find = |name: &str| {
            let mut possible = possible.iter().copied();
            possible.find(|source| source.name.eq_ignore_ascii_case(name))
        };
        // Without analyses in the project, the generated testbench has `Vtb_in` and `Vtb_supply` instead.
        let without_prefix = name.replacen("tb_", "", 1);
        let names = possible.iter().map(|source| source.name.as_str());
        let similar = closest(name, names).and_then(|(_, similar)| find(similar));
        if let Some(source) = find(&without_prefix).or(similar) {
            return Some(source);
        }
        match (&possible[..], user) {
            // A device needs a certain current, and `r1` would be a resistor.
            (_, User::Device(_)) => None,
            _ if starts_with(name, &['r']) => None,
            ([only], _) => Some(only),
            _ => None,
        }
    }
}

/// The setting that has the name of a source, if it is one of the analyses of the project.
fn setting(cx: &Context, name: &str, user: User) -> Option<Setting> {
    let setup = cx.project().analog_setup.as_ref()?;
    let is_it = |source: &str| source.trim().eq_ignore_ascii_case(name);
    setup.analyses.iter().find_map(|analysis| match analysis {
        AnalogAnalysisSpec::Noise { input_source, .. }
            if matches!(user, User::Noise | User::Unknown) && is_it(input_source) =>
        {
            Some(NOISE_INPUT)
        }
        AnalogAnalysisSpec::Dc {
            source,
            second_source,
            ..
        } if matches!(user, User::Dc | User::Unknown) => {
            let is_second = second_source.as_deref().is_some_and(is_it);
            match (is_it(source), is_second) {
                (true, _) => Some(DC_SOURCE),
                (_, true) => Some(SECOND_DC_SOURCE),
                _ => None,
            }
        }
        _ => None,
    })
}

/// A line that uses the name, which is in lower case.
fn names(line: &str, name: &str) -> bool {
    let is_separator = |c: char| c.is_whitespace() || "(),=\"'{}+-*/".contains(c);
    !line.trim_start().starts_with('*') && line.split(is_separator).any(|word| word == name)
}

/// Which sources there are. None if the netlists are not known.
fn known_sources(circuit: Option<&Circuit>, is_generated: bool) -> String {
    let Some(Circuit { sources, .. }) = circuit else {
        return format!(
            "It has to be the name of a voltage or current source outside of subcircuits. In the testbench that is generated for a bare amplifier, that is '{GENERATED_INPUT}'."
        );
    };
    if sources.is_empty() {
        return "Its netlists have no voltage or current source outside of subcircuits.".into();
    }
    let names = sources.iter().take(MAX_LISTED);
    let names: Vec<String> = names.map(|source| format!("'{}'", source.name)).collect();
    let owner = match is_generated {
        true => "The testbench that is generated for the amplifier",
        false => "It",
    };
    let what = match sources.len() {
        1 => "only has the source",
        _ => "has the sources",
    };
    let more = match sources.len() > MAX_LISTED {
        true => ", ...",
        false => "",
    };
    format!("{owner} {what} {}{more}.", names.join(", "))
}

pub(crate) fn unknown(cx: &Context) -> Vec<FlowDiagnostic> {
    let Some(evidence) = cx.found.get(Signal::UnknownSource) else {
        return vec![];
    };
    let Some(name) = missing_source(&evidence.text) else {
        return vec![];
    };
    let message = evidence.text.to_ascii_lowercase();
    let user = User::of(&message);
    let lower = name.to_ascii_lowercase();
    let mut circuit = Circuit::of(cx);
    // A testbench with commands of its own does not run the analyses of the project.
    let has_control = circuit.as_ref().is_some_and(|circuit| circuit.has_control);
    let mut setting = setting(cx, &lower, user).filter(|_| !has_control);
    let bare = circuit.as_mut().filter(|circuit| circuit.is_bare());
    let is_generated = bare.is_some();
    if let Some(circuit) = bare {
        circuit.add_generated();
        // Nothing else can have named it, even if the setup has been changed since then.
        setting = setting.or(user.setting());
    }

    let meant = circuit.as_ref().and_then(|c| c.meant(&lower, user));
    let has_sources = circuit.as_ref().is_some_and(|c| !c.sources.is_empty());
    let advice = match (meant, setting) {
        (Some(Source { name, .. }), Some(Setting { text, .. })) => {
            format!("Set {text} to '{name}' in Analog Setup.")
        }
        (Some(Source { name, .. }), None) => format!("Use '{name}' instead."),
        (None, Some(Setting { text, .. })) if has_sources => {
            format!("Set {text} to one of them in Analog Setup.")
        }
        (None, Some(Setting { text, .. })) => format!("Correct {text} in Analog Setup."),
        (None, None) => "Correct the name, or add the source.".into(),
    };
    let mut summary = format!(
        "{} uses the source '{name}', which the circuit does not have. {} {advice}",
        user.describe(),
        known_sources(circuit.as_ref(), is_generated),
    );
    if user == User::Noise && meant.is_some_and(|source| !source.has_ac) {
        summary += " It also needs an AC value for that, such as `ac 1`.";
    }

    let title = format!("SPICE source '{name}' not found in circuit");
    let rule = "spice.unknown_source";
    let mut diagnostic = cx.diagnostic(rule, &title, summary, Some(evidence), vec![]);
    diagnostic.severity = cx.severity();
    let Some(setting) = setting else {
        let place = Place::of(cx, |line| names(line, &lower));
        return vec![at(diagnostic, place)];
    };
    diagnostic.quick_fixes = vec![fixes::open_panel(
        "open_analog_setup",
        "Open Analog Setup",
        &format!("Shows {}.", setting.text),
        "analog_setup",
        Some(setting.field),
    )];
    // Nothing is wrong in the file, but it shows the names that are possible.
    let first = circuit.as_ref().and_then(|circuit| circuit.sources.first());
    if let Some((path, line)) = meant.or(first).and_then(|source| source.file.as_ref()) {
        let open = fixes::open_file(path, Some(*line));
        diagnostic.quick_fixes.push(open);
    }
    vec![diagnostic]
}
