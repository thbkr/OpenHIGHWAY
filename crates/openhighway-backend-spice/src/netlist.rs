//! Looks into the netlists of a project and turns them into a testbench that ngspice can run.

use openhighway_core::{CoreError, Result};
use openhighway_executor::spice::{pdk_file, statements};
use openhighway_workspace::{is_verilog, is_verilog_header};
use std::collections::BTreeMap;

use crate::config::PDK_LINK;
use crate::setup::{RawFiles, STOP_ON_ERROR, Setup, dump_devices};

/// Starts the lines of a testbench that tell the type of a model.
pub(crate) const MODEL_COMMENT: &str = "* device model ";
/// Start the lines of a testbench that tell which file has the circuit, and its name there.
pub(crate) const SOURCE_COMMENT: &str = "* simulated file ";
pub(crate) const CELL_COMMENT: &str = "* simulated cell ";

/// Netlist exported from a schematic.
pub(crate) const EXPORTED: &str = "schematic.spice";

/// Why a circuit cannot be simulated that has everything but a purpose.
pub(crate) const NO_ANALYSIS: &str =
    "No analysis is enabled \u{2014} enable OP, AC, Tran, DC, or Noise in Analog Setup";

/// Whether a source file is read by ngspice. Symbols are only listed so that they are uploaded to a
/// server. Mixed-signal projects have the RTL of their digital blocks among the sources as well.
pub(crate) fn is_netlist(path: &str) -> bool {
    !path.ends_with(".sch")
        && !path.ends_with(".sym")
        && !is_verilog(path)
        && !is_verilog_header(path)
}

/// Path of a source file for a netlist in a directory. Both are relative to the workspace.
pub(crate) fn path_from(dir: &str, source: &str) -> String {
    if source.starts_with('/') {
        return source.into();
    }
    if let Some(inside) = source.strip_prefix(dir).and_then(|s| s.strip_prefix('/')) {
        return inside.into();
    }
    format!("{}{source}", "../".repeat(dir.split('/').count()))
}

/// What matters about netlists for simulating them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Contents {
    /// Runs its simulations and measurements itself.
    pub(crate) has_control: bool,
    /// Analysis cards such as `ac dec 20 1 1g`, without the dot.
    pub(crate) analyses: Vec<String>,
    /// Ports by name of the subcircuit, both in lower case.
    pub(crate) subcircuits: BTreeMap<String, Vec<String>>,
    /// Files loaded with a `.lib <file> <section>` card.
    pub(crate) libraries: Vec<String>,
    /// Types of transistors (`nmos`, `pnp`, ...) by name of their model, both in lower case.
    pub(crate) models: BTreeMap<String, String>,
    /// Whether there are devices outside of subcircuits, ...
    pub(crate) has_devices: bool,
    /// ... and voltage sources among them.
    pub(crate) has_sources: bool,
}

impl Contents {
    /// Adds what one netlist contains.
    pub(crate) fn scan(&mut self, netlist: &str) {
        let mut in_control = false;
        let mut depth = 0u32;
        for statement in statements(netlist) {
            let line = statement.text;
            let words: Vec<&str> = line.split_whitespace().collect();
            let card = words[0].to_ascii_lowercase();
            match card.as_str() {
                ".control" => {
                    self.has_control = true;
                    in_control = true;
                }
                ".endc" => in_control = false,
                _ if in_control => {}
                ".op" | ".ac" | ".dc" | ".tran" | ".noise" | ".tf" | ".sens" | ".pz" | ".disto"
                | ".sp" | ".pss" => self.analyses.push(line[1..].into()),
                ".model" if words.len() > 2 => {
                    // `.model name nmos(level=1 ...)`
                    let kind = words[2].split('(').next().unwrap_or_default();
                    let kind = kind.to_ascii_lowercase();
                    if ["nmos", "pmos", "npn", "pnp"].contains(&kind.as_str()) {
                        self.models.insert(words[1].to_ascii_lowercase(), kind);
                    }
                }
                ".subckt" if words.len() > 1 => {
                    depth += 1;
                    let ports = words[2..]
                        .iter()
                        // Parameters follow the ports.
                        .take_while(|w| !w.contains('=') && !w.eq_ignore_ascii_case("params:"))
                        .map(|w| w.to_ascii_lowercase());
                    self.subcircuits
                        .insert(words[1].to_ascii_lowercase(), ports.collect());
                }
                ".ends" => depth = depth.saturating_sub(1),
                _ if depth == 0 && card.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                    self.has_devices = true;
                    self.has_sources |= card.starts_with('v');
                }
                ".lib" if words.len() > 2 => self.libraries.push(unquoted(words[1]).into()),
                _ => {}
            }
        }
    }

    fn is_testbench(&self) -> bool {
        self.has_control || !self.analyses.is_empty()
    }

    /// Whether there is a complete circuit, but nothing tells what to simulate. It is not that of a bare
    /// subcircuit, which gets a testbench.
    pub(crate) fn lacks_analysis(&self, setup: &Setup) -> bool {
        self.has_devices && setup.is_empty() && !self.is_testbench()
    }

    /// Adds the analyses of a file that one of the netlists includes.
    pub(crate) fn scan_analyses(&mut self, included: &str) {
        let mut contents = Self::default();
        contents.scan(included);
        self.has_control |= contents.has_control;
        self.analyses.extend(contents.analyses);
    }
}

/// Whether the parameter `VDD`, which has the supply of the corner, has an effect on a circuit. A node
/// with that name does not count, and neither does a definition such as `.param VDD=1.8`.
pub(crate) fn uses_supply(netlist: &str) -> bool {
    let mut in_control = false;
    statements(netlist).iter().any(|statement| {
        let line = statement.text.to_ascii_lowercase();
        let (card, line) = line.split_once(char::is_whitespace).unwrap_or((&line, ""));
        match card {
            ".control" => in_control = true,
            ".endc" => in_control = false,
            _ => {}
        }
        let names_files = [".lib", ".include", ".inc"].contains(&card);
        // Measurements do not change anything.
        if in_control || names_files || card.starts_with(".meas") {
            return false;
        }
        // After the nodes of a source, everything belongs to its value.
        let is_source = card.starts_with(['v', 'i']);
        let has_nodes = |before: &str| before.split_whitespace().count() >= 2;
        occurrences(line, "vdd").any(|at| {
            let (before, after) = (&line[..at], line[at + 3..].trim_start());
            let is_defined = after.starts_with('=') && !after.starts_with("==");
            // `v(vdd)` or `v(out,vdd)`
            let is_node = before
                .rsplit_once("v(")
                .is_some_and(|(_, inside)| !inside.contains(['(', ')', '{', '}']));
            let count = |c: char| before.matches(c).count();
            let assignment = before.trim_end().rsplit(char::is_whitespace).next();
            let is_expression = card == ".param"
                || (is_source && has_nodes(before))
                || count('{') > count('}')
                || count('\'') % 2 == 1
                || count('"') % 2 == 1
                || assignment.is_some_and(|word| word.contains('='));
            is_expression && !is_defined && !is_node
        })
    })
}

/// Where a name occurs that is not a part of a longer one.
fn occurrences<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let is_part = |c: char| c.is_ascii_alphanumeric() || "_.#:".contains(c);
    text.match_indices(name)
        .map(|(at, _)| at)
        .filter(move |at| {
            !text[..*at].ends_with(is_part) && !text[at + name.len()..].starts_with(is_part)
        })
}

/// Whether a circuit has a voltage source that can be its supply. The input of a small-signal analysis
/// has no voltage of its own.
pub(crate) fn has_supply(netlist: &str) -> bool {
    statements(netlist).iter().any(|statement| {
        let line = statement.text.to_ascii_lowercase().replace(['=', '('], " ");
        let mut words = line.split_whitespace();
        let is_source = words.next().is_some_and(|card| card.starts_with('v'));
        let value = words.skip(2).find(|word| *word != "dc");
        let is_zero = |value: &str| {
            let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            number.parse() == Ok(0.0)
        };
        is_source && value.is_some_and(|v| v != "ac" && v != "sin" && !is_zero(v))
    })
}

pub(crate) fn unquoted(word: &str) -> &str {
    word.trim_matches(['"', '\''])
}

/// Adapts a netlist exported by Xschem.
///
/// - Schematics usually load the models of one corner. These lines are dropped if the decks load
///   the models of the corner being simulated, which is what `is_replaced` tells about a file. So are
///   those that switch the random variation of these models off.
/// - Other files of the PDK get a path that ngspice can read.
/// - Xschem comments out the `.subckt` line of the exported cell. It is needed if the cell is not
///   a testbench. With `has_setup`, a testbench does not need analyses, because those of the project
///   are used.
pub(crate) fn adapt_export(
    netlist: &str,
    is_replaced: impl Fn(&str) -> bool,
    has_setup: bool,
) -> String {
    let mut contents = Contents::default();
    contents.scan(netlist);
    let has_ports = || {
        let mut lines = netlist.lines();
        let cell = lines.find(|line| line.starts_with("**.subckt"));
        cell.is_some_and(|line| line.split_whitespace().count() > 2)
    };
    let is_testbench =
        contents.is_testbench() || (has_setup && (contents.has_sources || !has_ports()));
    let loads = |card: &str| {
        let mut cards = [".lib", ".include", ".inc"].iter();
        cards.any(|c| card.eq_ignore_ascii_case(c))
    };
    let lines = || {
        netlist
            .lines()
            .map(|line| (line, line.split_whitespace().collect()))
    };
    let replaces = |words: &Vec<&str>| matches!(words[..], [card, file, ..] if loads(card) && is_replaced(unquoted(file)));
    let has_models = lines().any(|(_, words)| replaces(&words));
    let mut adapted = String::with_capacity(netlist.len());
    for (line, words) in lines() {
        if replaces(&words) || (has_models && is_variation_switch(line)) {
            adapted.push_str("* replaced by the models of each corner: ");
        } else if let [card, file, section @ ..] = &words[..]
            && loads(card)
            && let Some(file) = pdk_file(unquoted(file), PDK_LINK)
        {
            let section = section.first().map(|s| format!(" {s}")).unwrap_or_default();
            adapted += &format!("{card} \"{file}\"{section}\n");
            continue;
        }
        let line = match line.strip_prefix("**") {
            Some(card)
                if !is_testbench && (card.starts_with(".subckt") || card.starts_with(".ends")) =>
            {
                card
            }
            _ => line,
        };
        adapted.push_str(line);
        adapted.push('\n');
    }
    adapted
}

/// `.param mc_mm_switch=0`: usual next to the models of sky130, which set it themselves.
fn is_variation_switch(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    let mut sides = line.split('=');
    let names = sides.next().unwrap_or_default().split_whitespace();
    let names: Vec<&str> = names.collect();
    matches!(names[..], [".param", "mc_mm_switch" | "mc_pr_switch"]) && sides.count() == 1
}

/// Builds the file that every corner includes. `files` are paths relative to it.
/// Returns the text and, if something needs attention, a warning.
pub(crate) fn testbench(
    files: &[String],
    contents: &Contents,
    top: &str,
    load_cap_pf: f64,
    setup: &Setup,
) -> Result<(String, Option<String>)> {
    let mut text = String::from("* Generated by OpenHIGHWAY: the design and its testbench\n");
    for (model, kind) in &contents.models {
        // Copied into the device table, because ngspice does not tell the type of a transistor.
        text += &format!("{MODEL_COMMENT}{model} {kind}\n");
    }
    for file in files {
        text += &format!(".include \"{file}\"\n");
    }
    if contents.has_control {
        let warning = (!setup.is_empty()).then(|| {
            "The configured analyses and measurements were skipped, because the netlist has a `.control` section of its own. Remove it to use them.".to_string()
        });
        return Ok((text, warning));
    }
    if !setup.is_empty() {
        let ports = contents.subcircuits.get(&top.to_ascii_lowercase());
        // Without any device, only a subcircuit can be meant.
        if let Some(ports) = ports.filter(|_| !contents.has_devices) {
            text += &amplifier_circuit(top, ports, load_cap_pf, "")?;
        }
        let warning = (!contents.analyses.is_empty()).then(|| {
            format!(
                "The configured analyses replace those of the netlist (`.{}`)",
                contents.analyses.join("`, `.")
            )
        });
        return Ok((text + &setup.runner(), warning));
    }
    if !contents.analyses.is_empty() {
        let (control, warning) = run_analyses(&contents.analyses);
        return Ok((text + &control, warning));
    }
    if contents.lacks_analysis(setup) {
        return Err(CoreError::Config(NO_ANALYSIS.into()));
    }
    let Some(ports) = contents.subcircuits.get(&top.to_ascii_lowercase()) else {
        return Err(CoreError::Config(format!(
            "nothing to simulate: the netlists have neither an analysis (such as `.ac` or `.tran`) nor a subcircuit '{top}'"
        )));
    };
    text += &amplifier_testbench(top, ports, load_cap_pf)?;
    Ok((text, None))
}

/// Runs one analysis after the other. A plain `run` would only evaluate the `.meas` cards of the
/// analysis that ngspice happens to run last.
fn run_analyses(analyses: &[String]) -> (String, Option<String>) {
    // Expressions are evaluated in cards, but not in commands.
    if analyses.iter().any(|a| a.contains(['{', '\'', '"'])) {
        let control = format!(".control\nrun\n{STOP_ON_ERROR}write waves.raw\nquit 0\n.endc\n");
        let warning = (analyses.len() > 1).then(|| {
            "Several analyses, some with expressions: only one of them is measured. Use numbers, or run them one by one in a `.control` section.".to_string()
        });
        return (control, warning);
    }
    let mut control = String::from(".control\n");
    let mut files = RawFiles::default();
    for analysis in analyses {
        let kind = analysis.split_whitespace().next().unwrap_or("waves");
        let kind = kind.to_ascii_lowercase();
        let dump = (kind == "op").then(dump_devices).unwrap_or_default();
        control += &format!("{analysis}\n{STOP_ON_ERROR}{dump}{}", files.write(&kind));
    }
    control += "quit 0\n.endc\n";
    (control, None)
}

const INP: &str = "inp";
const INN: &str = "inn";
const OUT: &str = "out";
pub(crate) const VDD: &str = "vdd";
pub(crate) const GROUND: &str = "0";

/// Testbench node for a port of an amplifier.
pub(crate) fn amplifier_node(port: &str) -> Option<&'static str> {
    Some(match port {
        "inp" | "vinp" | "in_p" | "vin_p" | "ip" | "vip" | "vp" | "plus" | "in+" => INP,
        "inn" | "vinn" | "in_n" | "vin_n" | "vn" | "minus" | "in-" => INN,
        "out" | "vout" | "vo" | "output" => OUT,
        "vdd" | "avdd" | "vdda" | "vcc" | "avcc" | "vpwr" => VDD,
        "vss" | "avss" | "vssa" | "gnd" | "agnd" | "gnda" | "vgnd" | "vee" | "sub" | "0" => GROUND,
        _ => return None,
    })
}

/// A bare operational amplifier in open loop, with a supply, an input source and a load. The prefix
/// is for the names of nodes and devices.
fn amplifier_circuit(
    top: &str,
    ports: &[String],
    load_cap_pf: f64,
    prefix: &str,
) -> Result<String> {
    let problem = |what: String| {
        CoreError::Config(format!(
            "cannot generate a testbench for '{top}': {what}. Add a netlist with a testbench to the sources, or name the ports inp, inn, out, vdd and vss"
        ))
    };
    let nodes = ports
        .iter()
        .map(|port| {
            amplifier_node(port)
                .ok_or_else(|| problem(format!("the purpose of port '{port}' is unknown")))
        })
        .collect::<Result<Vec<_>>>()?;
    for node in [INP, INN, OUT] {
        if nodes.iter().filter(|n| **n == node).count() != 1 {
            return Err(problem(format!("it needs exactly one port like '{node}'")));
        }
    }
    let supply = if nodes.contains(&VDD) {
        format!("V{prefix}supply {prefix}vdd 0 {{VDD}}\n")
    } else {
        String::new()
    };
    let nodes: Vec<String> = nodes
        .into_iter()
        .map(|node| match node {
            GROUND => node.into(),
            _ => format!("{prefix}{node}"),
        })
        .collect();
    Ok(format!(
        "\n* Open-loop testbench for the amplifier '{top}'\n\
         {supply}\
         V{prefix}in {prefix}inp 0 dc {{VDD/2}} ac 1\n\
         * Unity feedback for the operating point. It is open at all frequencies of interest.\n\
         L{prefix}feedback {prefix}out {prefix}inn 1G\n\
         C{prefix}feedback {prefix}inn 0 1G\n\
         C{prefix}load {prefix}out 0 {load_cap_pf}p\n\
         X{prefix}dut {nodes} {top}\n",
        nodes = nodes.join(" "),
    ))
}

/// Open-loop AC testbench for a bare operational amplifier.
fn amplifier_testbench(top: &str, ports: &[String], load_cap_pf: f64) -> Result<String> {
    // Never clashes with names of the netlists.
    let circuit = amplifier_circuit(top, ports, load_cap_pf, "tb_")?;
    let power = if circuit.contains("Vtb_supply") {
        "let power_mw = -v(tb_vdd)*i(vtb_supply)*1e3\nprint power_mw\n"
    } else {
        ""
    };
    let dump = dump_devices();
    Ok(format!(
        "{circuit}\n\
         .meas ac dc_gain_db find vdb(tb_out) at=1\n\
         .meas ac ugbw_hz when vdb(tb_out)=0 fall=1\n\n\
         .control\n\
         op\n\
         {STOP_ON_ERROR}\
         {dump}\
         {power}\
         write op.raw\n\
         ac dec 20 1 100G\n\
         {STOP_ON_ERROR}\
         let tb_phase = 180/pi*cph(v(tb_out))\n\
         meas ac tb_crossover find tb_phase when vdb(tb_out)=0 fall=1\n\
         let phase_margin_deg = 180 + tb_crossover\n\
         print phase_margin_deg\n\
         set filetype=ascii\n\
         write ac.raw\n\
         quit 0\n\
         .endc\n",
    ))
}
