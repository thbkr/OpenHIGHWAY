//! Finds the top module of a design, and what is of interest about it.

use openhighway_core::{NetlistPortInfo, RtlParameterInfo};
use std::collections::{HashMap, HashSet};

use crate::classify::File;
use crate::expr::Scope;
use crate::lexer::{join, without_comments};
use crate::source::{Direction, Module, Port, Source};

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

/// An input that is named like a clock. Several are ranked by how usual their names are.
pub(crate) fn clock_port<'a>(module: &Module<'a>) -> Option<&'a str> {
    let rank = |name: &str| {
        let name = name.to_ascii_lowercase();
        let parts: Vec<&str> = name.split('_').collect();
        // Enables, selections and the like.
        const OTHER: [&str; 14] = [
            "en", "ena", "enable", "sel", "select", "gate", "gating", "div", "ok", "valid", "req",
            "ack", "mode", "rst",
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
            _ => None,
        }
    };
    let inputs = module.ports.iter().filter(|port| {
        port.direction == Some(Direction::Input)
            && port.unpacked.is_empty()
            && !port.data_type.contains(&"[")
    });
    let ranked = inputs.filter_map(|port| Some((rank(port.name)?, port.name)));
    ranked.min_by_key(|(rank, _)| *rank).map(|(_, name)| name)
}

pub(crate) fn parameters(module: &Module) -> Vec<RtlParameterInfo> {
    let parameters = module.parameters.iter().map(|p| RtlParameterInfo {
        name: p.name.into(),
        default_value: join(&p.default),
    });
    parameters.collect()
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
    let widths = port_widths(top, &files, &HashMap::new());
    let ports = widths.into_iter().map(|(port, width)| NetlistPortInfo {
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

/// The ports with a direction, and their number of bits.
fn port_widths<'s, 'a>(
    top: Top<'s, 'a>,
    files: &[&File],
    overrides: &HashMap<String, i64>,
) -> Vec<(&'s Port<'a>, u64)> {
    let packages = files.iter().flat_map(|f| &f.source.packages);
    let packages = packages
        .map(|(name, declarations)| (*name, declarations))
        .collect();
    let defines = files.iter().flat_map(|f| &f.source.defines);
    let defines = defines.map(|(name, value)| (*name, value)).collect();
    let (module, file) = (&top.module.declarations, &top.source.declarations);
    let scope = Scope::new(module, file, &packages, &defines, overrides);
    let ports = top.module.ports.iter().filter(|p| p.direction.is_some());
    let widths = ports.map(|port| {
        let width = scope.width(&port.data_type, &port.unpacked);
        (port, width.unwrap_or(1))
    });
    widths.collect()
}
