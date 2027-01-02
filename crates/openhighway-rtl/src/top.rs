//! Finds the top module of a design, and what is of interest about it.

use openhighway_core::{NetlistPortInfo, RtlParameterInfo, RtlPortInfo};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::classify::File;
use crate::expr::Scope;
use crate::lexer::{join, tokens, without_comments};
use crate::preprocess::View;
use crate::source::{Direction, Module, Port, Source};
use crate::structure::Structure;

/// A module with the file it is in.
#[derive(Clone, Copy)]
pub(crate) struct Top<'s, 'a> {
    pub(crate) source: &'s Source<'a>,
    pub(crate) module: &'s Module<'a>,
}

fn modules<'s, 'a>(files: &[&'s File<'a>]) -> Vec<Top<'s, 'a>> {
    let all = files.iter().flat_map(|file| {
        let source = &file.source;
        source
            .modules
            .iter()
            .map(move |module| Top { source, module })
    });
    all.filter(|m| !m.module.is_other).collect()
}

pub(crate) fn find_module<'s, 'a>(files: &[&'s File<'a>], name: &str) -> Option<Top<'s, 'a>> {
    modules(files).into_iter().find(|m| m.module.name == name)
}

/// A module that no other one instantiates. Among several, the one with the most modules below it.
pub(crate) fn find_top<'s, 'a>(files: &[&'s File<'a>]) -> Option<Top<'s, 'a>> {
    let modules = modules(files);
    let mut by_name: HashMap<&str, &Module> = HashMap::new();
    for m in &modules {
        by_name.entry(m.module.name).or_insert(m.module);
    }
    let mut used: HashSet<&str> = HashSet::new();
    for m in &modules {
        // A recursive module is not used by itself.
        used.extend(m.module.uses.iter().filter(|name| **name != m.module.name));
    }
    let size = |module: &Module| {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut pending: Vec<&str> = vec![module.name];
        while let Some(name) = pending.pop() {
            if let Some(module) = by_name.get(name)
                && seen.insert(module.name)
            {
                pending.extend(&module.uses);
            }
        }
        seen.len()
    };
    let unused = modules.iter().filter(|m| !used.contains(m.module.name));
    let rank = |m: &&Top| {
        let is_named = m.module.name.to_ascii_lowercase().contains("top");
        (!m.module.ports.is_empty(), size(m.module), is_named)
    };
    // The first one of equals.
    unused.rev().max_by_key(rank).copied()
}

/// Inputs of one bit that are named like clocks, the most usual names first. Not those that registers
/// only sample, such as the clock of a serial interface in a design with a faster one.
pub(crate) fn clock_ports<'s, 'a>(top: Top<'s, 'a>, files: &[&'s File<'a>]) -> Vec<String> {
    let inputs = top.module.ports.iter().filter(|port| {
        port.direction == Some(Direction::Input)
            && port.unpacked.is_empty()
            && !port.data_type.contains(&"[")
    });
    let mut clocks = clock_names(inputs.map(|port| port.name));
    if !clocks.is_empty() {
        let names: Vec<&str> = clocks.iter().map(String::as_str).collect();
        let sampled = Structure::new(files).sampled(top, &names);
        clocks.retain(|name| !sampled.contains(name));
    }
    clocks
}

/// The names that look like those of clocks, the most usual ones first.
pub fn clock_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut ranked: Vec<(u8, &str)> = names.filter_map(|n| Some((clock_rank(n)?, n))).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let names: Vec<&str> = ranked.into_iter().map(|(_, name)| name).collect();
    // The second half of a differential clock is no clock of its own.
    let is_negative = |name: &str| {
        let positive = [("_n", "_p"), ("_N", "_P"), ("_ni", "_pi")];
        positive.iter().any(|(negative, positive)| {
            let base = name.strip_suffix(negative);
            base.is_some_and(|base| names.contains(&format!("{base}{positive}").as_str()))
        })
    };
    let clocks = names.iter().filter(|name| !is_negative(name));
    clocks.map(|name| name.to_string()).collect()
}

/// How usual a name is for a clock, or None if it is not one.
pub(crate) fn clock_rank(name: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = name.split('_').collect();
    // Enables, selections, resets, results of a PLL and the like.
    const OTHER: [&str; 41] = [
        "en", "ena", "enable", "sel", "select", "gate", "gating", "div", "ok", "valid", "req",
        "ack", "mode", "rst", "rstn", "reset", "resetn", "dis", "disable", "stop", "bypass",
        "ratio", "rate", "freq", "cnt", "count", "lock", "locked", "ready", "good", "stable",
        "status", "err", "error", "fail", "detect", "phase", "cfg", "config", "data", "polarity",
    ];
    if parts.iter().any(|part| OTHER.contains(part)) {
        return None;
    }
    let is_clock = |part: &str| part == "clk" || part == "clock";
    match name.as_str() {
        "clk" => Some(0),
        "clock" => Some(1),
        "clk_i" | "i_clk" | "clock_i" | "i_clock" => Some(2),
        _ if parts.last().is_some_and(|part| is_clock(part)) => Some(3),
        _ if parts.iter().any(|part| is_clock(part)) => Some(4),
        // `aclk`, `clkin`, `clk0`
        _ if parts
            .iter()
            .any(|p| p.ends_with("clk") || p.starts_with("clk")) =>
        {
            Some(5)
        }
        // JTAG and SPI.
        _ if parts.iter().any(|part| ["tck", "sck"].contains(part)) => Some(6),
        _ => None,
    }
}

/// Whether a name looks like that of a reset.
pub(crate) fn is_reset_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let is_reset = |part: &str| {
        let ends = [
            "rst", "rstn", "rstb", "reset", "resetn", "resetb", "nrst", "nreset",
        ];
        // `rst0`, `srst`, `porb`
        let part = part.trim_end_matches(|c: char| c.is_ascii_digit());
        ends.iter().any(|end| part.ends_with(end)) || ["por", "porb", "clr", "clrn"].contains(&part)
    };
    name.split('_').any(is_reset)
}

pub(crate) fn parameters(module: &Module) -> Vec<RtlParameterInfo> {
    let parameters = module.parameters.iter().map(|p| RtlParameterInfo {
        name: p.name.into(),
        default_value: join(&p.default),
    });
    parameters.collect()
}

/// The parameters of a module in files that are given by path and text. Empty if there is no such module.
pub fn module_parameters(files: &[(String, String)], module: &str) -> Vec<RtlParameterInfo> {
    let texts = files.iter().map(|(_, text)| without_comments(text));
    let texts: Vec<String> = texts.collect();
    let files = files.iter().zip(&texts);
    let files: Vec<File> = files
        .map(|((path, _), text)| File::new(path, text))
        .collect();
    let files: Vec<&File> = files.iter().collect();
    find_module(&files, module).map_or(vec![], |top| parameters(top.module))
}

/// The ports of a module in files that are given by path and text. Empty if there is no such
/// module. A width that cannot be told counts as one.
pub fn module_ports(files: &[(String, String)], module: &str) -> Vec<NetlistPortInfo> {
    let texts = files.iter().map(|(_, text)| without_comments(text));
    let texts: Vec<String> = texts.collect();
    let files = files.iter().zip(&texts);
    let files: Vec<File> = files
        .map(|((path, _), text)| File::new(path, text))
        .collect();
    let files: Vec<&File> = files.iter().collect();
    let Some(top) = find_module(&files, module) else {
        return vec![];
    };
    let ports = ports(top, &files).into_iter();
    let ports = ports.map(|port| NetlistPortInfo {
        name: port.name,
        direction: port.direction,
        width: port.width,
    });
    ports.collect()
}

/// The ports of a module, except for those that a macro gives the name to. A width that cannot be told
/// counts as one.
pub(crate) fn ports(top: Top, files: &[&File]) -> Vec<RtlPortInfo> {
    let widths = port_widths(top, files, &HashMap::new());
    let is_named = |port: &Port| port.data_type.last() != Some(&"`");
    let ports = widths.into_iter().filter(|(port, _)| is_named(port));
    let ports = ports.map(|(port, width)| RtlPortInfo {
        name: port.name.into(),
        direction: match port.direction {
            Some(Direction::Input) => "input",
            Some(Direction::Output) => "output",
            _ => "inout",
        }
        .into(),
        width: u32::try_from(width).unwrap_or(u32::MAX),
    });
    ports.collect()
}

/// Number of bits of all ports. Those whose size cannot be told count as one.
pub(crate) fn io_pins(top: Top, files: &[&File], overrides: &HashMap<String, i64>) -> u32 {
    let widths = port_widths(top, files, overrides).into_iter();
    let pins = widths.fold(0u64, |sum, (_, width)| sum.saturating_add(width));
    u32::try_from(pins).unwrap_or(u32::MAX)
}

/// Whether a port is an interface: `bus_if bus` or `bus_if.master bus`. After another port, it seems to
/// have the direction of that one.
pub(crate) fn is_interface(port: &Port, files: &[&File]) -> bool {
    let Some(name) = port.data_type.first() else {
        return port.direction.is_none();
    };
    let mut modules = files.iter().flat_map(|file| &file.source.modules);
    port.direction.is_none()
        || port.data_type.get(1) == Some(&".")
        || modules.any(|module| module.is_other && module.name == *name)
}

/// Number of bits of the outputs of a module, for those that a vector of wires can be connected to. Real
/// numbers, unpacked arrays and those whose size cannot be told are missing. Files are given by path and
/// text, and are read as in a simulation. `parameters` are values for those of the module, such as `8` or
/// `8'h10`.
pub fn output_widths(
    files: &[(String, String)],
    module: &str,
    parameters: &[(String, String)],
) -> BTreeMap<String, u32> {
    let texts = files.iter().map(|(_, text)| without_comments(text));
    let texts: Vec<String> = texts.collect();
    let files = files.iter().zip(&texts);
    let files: Vec<File> = files
        .map(|((path, _), text)| File::with_view(path, text, View::Simulation))
        .collect();
    let files: Vec<&File> = files.iter().collect();
    let Some(top) = find_module(&files, module) else {
        return BTreeMap::new();
    };
    let values = with_scope(top, &files, &HashMap::new(), |scope| {
        let values = parameters.iter().filter_map(|(name, value)| {
            let value = scope.evaluate(&tokens(value))?;
            Some((name.clone(), value))
        });
        values.collect()
    });
    with_scope(top, &files, &values, |scope| {
        let outputs = top.module.ports.iter();
        let outputs = outputs.filter(|port| port.direction == Some(Direction::Output));
        let widths = outputs.filter_map(|port| {
            let width = scope.vector_width(&port.data_type, &port.unpacked)?;
            let width = u32::try_from(width).ok().filter(|width| *width > 0)?;
            Some((port.name.to_string(), width))
        });
        widths.collect()
    })
}

/// What the ports of a module can refer to.
fn with_scope<T>(
    top: Top,
    files: &[&File],
    overrides: &HashMap<String, i64>,
    read: impl FnOnce(&Scope) -> T,
) -> T {
    let packages = files.iter().flat_map(|f| &f.source.packages);
    let packages = packages
        .map(|(name, declarations)| (*name, declarations))
        .collect();
    let defines = files.iter().flat_map(|f| &f.source.defines);
    let defines = defines.map(|(name, value)| (*name, value)).collect();
    let (module, file) = (&top.module.declarations, &top.source.declarations);
    read(&Scope::new(module, file, &packages, &defines, overrides))
}

/// The ports that are no interfaces, and their number of bits.
fn port_widths<'s, 'a>(
    top: Top<'s, 'a>,
    files: &[&File],
    overrides: &HashMap<String, i64>,
) -> Vec<(&'s Port<'a>, u64)> {
    let ports = top.module.ports.iter();
    let ports = ports.filter(|port| !is_interface(port, files));
    with_scope(top, files, overrides, |scope| {
        let widths = ports.map(|port| {
            let width = scope.width(&port.data_type, &port.unpacked);
            (port, width.unwrap_or(1))
        });
        widths.collect()
    })
}
