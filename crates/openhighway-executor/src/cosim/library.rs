//! Finds the subcircuits that a testbench uses but does not define in the other circuits of the project.

use openhighway_workspace::{Workspace, is_circuit};
use std::collections::BTreeSet;

use super::MAX_CIRCUIT_BYTES;
use crate::spice::{statements, subcircuits};

/// The definitions of one file of the project.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Library {
    /// Where the definitions come from.
    pub(super) path: String,
    /// Names of the subcircuits that were looked for and that it has.
    pub(super) cells: Vec<String>,
    /// The netlist without everything that is not a definition.
    pub(super) text: String,
}

/// Where a subcircuit is defined.
#[derive(Debug, PartialEq)]
pub(super) enum Definition {
    Netlist(Library),
    /// It has to be exported first.
    Schematic {
        path: String,
        cell: String,
    },
}

fn is_schematic(path: &str) -> bool {
    path.ends_with(".sch")
}

/// The first one of `sources` with one of the subcircuits, except for those that are in use already.
/// Names are in lower case. Netlists come before schematics, because nothing has to be exported.
pub(super) fn find_definition(
    workspace: &Workspace,
    sources: &[String],
    names: &BTreeSet<String>,
    known: &[String],
) -> Option<Definition> {
    let sources = sources.iter().filter_map(|path| {
        let path = workspace.relative_path(path).ok()?;
        (is_circuit(&path) && !path.ends_with(".sym") && !known.contains(&path)).then_some(path)
    });
    let (schematics, netlists): (Vec<String>, Vec<String>) =
        sources.partition(|path| is_schematic(path));
    let netlist = netlists.into_iter().find_map(|path| {
        let bytes = workspace.read_start(&path, MAX_CIRCUIT_BYTES).ok()?;
        Library::of(path, &String::from_utf8_lossy(&bytes), names)
    });
    let schematic = || {
        schematics.into_iter().find_map(|path| {
            let cell = path.rsplit('/').next()?.strip_suffix(".sch")?.to_string();
            let is_wanted = names.contains(&cell.to_ascii_lowercase());
            is_wanted.then_some(Definition::Schematic { path, cell })
        })
    };
    netlist.map(Definition::Netlist).or_else(schematic)
}

impl Library {
    /// None if a netlist has none of the subcircuits.
    pub(super) fn of(path: String, netlist: &str, names: &BTreeSet<String>) -> Option<Self> {
        let found = subcircuits(netlist).into_iter().map(|cell| cell.name);
        let is_wanted = |name: &String| names.contains(&name.to_ascii_lowercase());
        let cells: Vec<String> = found.filter(is_wanted).collect();
        (!cells.is_empty()).then(|| Self {
            path,
            cells,
            text: definitions(netlist),
        })
    }
}

/// A netlist that was exported from the schematic of a cell. Xschem comments out the `.subckt` line of the
/// cell at the top.
pub(super) fn exported_cell(netlist: &str) -> String {
    let lines = netlist.lines().map(|line| {
        let card = line.strip_prefix("**");
        let card = card.filter(|c| c.starts_with(".subckt") || c.starts_with(".ends"));
        format!("{}\n", card.unwrap_or(line))
    });
    lines.collect()
}

/// Comments out what belongs to a testbench: devices outside of subcircuits, analyses, measurements, and
/// `.control` sections. The file may be the testbench of a cell with the cell in it.
fn definitions(netlist: &str) -> String {
    const KEPT: [&str; 14] = [
        ".subckt", ".ends", ".param", ".func", ".model", ".global", ".include", ".inc", ".lib",
        ".endl", ".if", ".elseif", ".else", ".endif",
    ];
    /// Also not wanted inside of a subcircuit, which schematics can have.
    const DROPPED: [&str; 13] = [
        ".tran", ".ac", ".dc", ".op", ".noise", ".tf", ".save", ".print", ".plot", ".temp",
        ".option", ".options", ".end",
    ];
    let mut lines: Vec<String> = netlist.lines().map(String::from).collect();
    let (mut depth, mut in_control) = (0u32, false);
    for statement in statements(netlist) {
        let card = statement.text.split_whitespace().next().unwrap_or_default();
        let card = card.to_ascii_lowercase();
        let was_in_control = in_control;
        match card.as_str() {
            ".control" => in_control = true,
            ".endc" => in_control = false,
            _ if in_control => {}
            ".subckt" => depth += 1,
            ".ends" => depth = depth.saturating_sub(1),
            _ => {}
        }
        let is_dropped = || DROPPED.contains(&card.as_str()) || card.starts_with(".meas");
        let is_kept = !was_in_control
            && !in_control
            && (KEPT.contains(&card.as_str()) || (depth > 0 && !is_dropped()));
        if !is_kept {
            for line in &mut lines[statement.lines] {
                line.insert_str(0, "* ");
            }
        }
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Comments out subcircuits that are defined elsewhere, because ngspice takes the first one of several.
/// Names are in lower case.
pub(super) fn without_cells(netlist: &str, names: &BTreeSet<String>) -> String {
    let mut lines: Vec<String> = netlist.lines().map(String::from).collect();
    for cell in subcircuits(netlist) {
        if names.contains(&cell.name.to_ascii_lowercase()) {
            for line in &mut lines[cell.lines] {
                line.insert_str(0, "* ");
            }
        }
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cosim::tests::Dir;

    /// The testbench of a cell, with the cell in it.
    const BENCH: &str = "* bench\n.param r=1k\n.param VDD=1\n.subckt Dac a b\n+ out\nR1 a out {r}\n\
        .ic v(out)=0\n.tran 1n 1u\n.ends\n.subckt inv a y\n.ends\nV1 a 0 1\n+ ac 1\nX1 a a o dac\n\
        .meas tran t max v(o)\n.control\nrun\n.endc\n.model sw sw(vt=1)\n.end\n";

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn only_definitions_are_taken_from_other_circuits() {
        let library = Library::of("a.spice".into(), BENCH, &names(&["dac", "other"])).unwrap();
        assert_eq!(library.cells, ["Dac"]);
        let lines: Vec<&str> = library.text.lines().collect();
        assert_eq!(lines.len(), BENCH.lines().count());
        let kept: Vec<&str> = lines.into_iter().filter(|l| !l.starts_with('*')).collect();
        assert_eq!(
            kept,
            [
                ".param r=1k",
                ".param VDD=1",
                ".subckt Dac a b",
                "+ out",
                "R1 a out {r}",
                ".ic v(out)=0",
                ".ends",
                ".subckt inv a y",
                ".ends",
                ".model sw sw(vt=1)"
            ]
        );
        let without = without_cells(&library.text, &names(&["inv"]));
        assert!(
            without.contains("\n* .subckt inv a y\n* .ends\n"),
            "{without}"
        );
        assert!(without.contains("\n.subckt Dac a b\n"));
        assert_eq!(Library::of("a.spice".into(), BENCH, &names(&["amp"])), None);
    }

    #[test]
    fn definitions_are_found_in_the_sources() {
        let files = [
            ("ana/tb.spice", ".subckt inv a y\n.ends\n"),
            ("ana/cells.sp", ".subckt INV a y\n.ends\n"),
            ("ana/inv.sch", ""),
            ("ana/buf.sch", ""),
            ("ana/mux.sym", ""),
        ];
        let dir = Dir::new("library", &files);
        let workspace = Workspace::open(&dir.0).unwrap();
        let mut sources = vec!["rtl/inv.v".to_string(), "ana/missing.spice".into()];
        sources.extend(files.iter().rev().map(|(path, _)| path.to_string()));
        let find = |name| {
            let known = ["ana/tb.spice".to_string()];
            find_definition(&workspace, &sources, &names(&[name]), &known)
        };
        // A netlist wins over a schematic.
        match find("inv") {
            Some(Definition::Netlist(library)) => assert_eq!(library.path, "ana/cells.sp"),
            other => panic!("{other:?}"),
        }
        let schematic = Definition::Schematic {
            path: "ana/buf.sch".into(),
            cell: "buf".into(),
        };
        assert_eq!(find("buf"), Some(schematic));
        assert_eq!((find("mux"), find("sky130_fd_pr__nfet_01v8")), (None, None));
    }

    #[test]
    fn exported_cells_become_subcircuits() {
        let export = "** sch_path: a.sch\n**.subckt inv a y\nR1 a y 1\n**.ends\n.end\n";
        assert_eq!(
            exported_cell(export),
            "** sch_path: a.sch\n.subckt inv a y\nR1 a y 1\n.ends\n.end\n"
        );
    }
}
