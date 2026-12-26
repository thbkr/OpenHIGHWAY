//! The rules for simulations of circuits with ngspice.

use openhighway_core::{DiagnosticSeverity, FlowDiagnostic, QuickFix};
use std::collections::BTreeMap;

use crate::fixes;
use crate::rules::{Context, InFile, install_pdk};
use crate::scan::Signal;

const NETLISTS: [&str; 7] = ["spice", "spi", "sp", "cir", "ckt", "net", "sch"];
const MAX_LISTED: usize = 6;
const UNMEASURED: &str = "spice.unmeasured_spec";

/// A netlist or schematic of the project, and a line in it.
struct Place {
    path: String,
    line: Option<u32>,
}

impl Place {
    /// The line with an instance that a message of ngspice names, which writes everything in lower case:
    /// `unknown subckt: x1 in out ota`. Without it, the first netlist.
    fn of(cx: &Context, is_wanted: impl Fn(&str) -> bool) -> Option<Self> {
        let sources = cx.project().source_files.iter();
        let mut netlists = sources.filter(|path| {
            let extension = path.rsplit('.').next().unwrap_or_default();
            NETLISTS.iter().any(|e| e.eq_ignore_ascii_case(extension))
        });
        let found = netlists.find_map(|path| {
            let text = (cx.read)(path)?.to_ascii_lowercase();
            let line = text.lines().position(&is_wanted)?;
            Some(Self {
                path: path.clone(),
                line: u32::try_from(line + 1).ok(),
            })
        });
        found.or_else(|| Self::first(cx))
    }

    fn first(cx: &Context) -> Option<Self> {
        let path = cx.source(&NETLISTS)?.to_string();
        Some(Self { path, line: None })
    }
}

/// Adds the place to a diagnostic, and a button that opens it in front of the other ones.
fn at(mut diagnostic: FlowDiagnostic, place: Option<Place>) -> FlowDiagnostic {
    let Some(Place { path, line }) = place else {
        return diagnostic;
    };
    let open = fixes::open_file(&path, line);
    diagnostic.quick_fixes.insert(0, open);
    diagnostic.line_number = line;
    diagnostic.in_file(path)
}

/// Whether the log has the reason of a failure, so that everything else is a consequence of it.
fn has_reason(cx: &Context) -> bool {
    let reasons = [
        Signal::NoSubcircuit,
        Signal::SubcircuitPorts,
        Signal::UnbalancedSubcircuit,
        Signal::NetlistSyntax,
        Signal::NetlistLine,
        Signal::NoModel,
        Signal::Convergence,
        Signal::NoTestbench,
        Signal::NoCircuit,
        Signal::NoTool,
        Signal::NoPdk,
    ];
    cx.failed() && reasons.iter().any(|signal| cx.found.get(*signal).is_some())
}

/// Mistakes in the netlists, which ngspice finds before it simulates anything.
pub(crate) fn netlists(cx: &Context) -> Vec<FlowDiagnostic> {
    let found = &cx.found;
    let mut diagnostics = Vec::new();
    if let Some(evidence) = found.get(Signal::NoSubcircuit) {
        // `Error: unknown subckt: x1 in out ota w=1`
        let words = evidence.text.split_whitespace();
        let nodes = words.take_while(|word| !word.contains('='));
        let name = nodes.last().unwrap_or_default().to_ascii_lowercase();
        let is_of_pdk = ["sky130_", "gf180mcu", "sg13", "nfet_", "pfet_"];
        let advice = match is_of_pdk.iter().any(|prefix| name.starts_with(prefix)) {
            true => {
                "It looks like a device of a PDK: turn on 'Load PDK Models', and check that the PDK of the project is the right one"
            }
            false => {
                "Add the file with its `.subckt` to the sources, or correct the name in the instance"
            }
        };
        let is_instance = |line: &str| {
            let mut words = line.split(|c: char| c.is_whitespace() || "{}/.=".contains(c));
            line.trim_start().starts_with(['x', 'c']) && words.any(|word| word == name)
        };
        let diagnostic = cx.diagnostic(
            "spice.missing_subcircuit",
            "Subcircuit is not defined",
            format!("No netlist defines the subcircuit '{name}'. {advice}."),
            Some(evidence),
            vec![],
        );
        diagnostics.push(at(diagnostic, Place::of(cx, is_instance)));
    }
    if let Some(evidence) = found.get(Signal::SubcircuitPorts) {
        // `Too few parameters for subcircuit type "ota" (instance: xx1)`
        let name = evidence.text.split('"').nth(1).unwrap_or_default();
        let name = name.to_ascii_lowercase();
        let is_definition = |line: &str| {
            let mut words = line.split_whitespace();
            words.next() == Some(".subckt") && words.next() == Some(name.as_str())
        };
        let circuit = match name.is_empty() {
            true => "a subcircuit".into(),
            false => format!("the subcircuit '{name}'"),
        };
        let summary = format!(
            "An instance of {circuit} is connected to another number of nodes than its `.subckt` line has ports. Give the instance one node for each port, in the same order."
        );
        let diagnostic = cx.diagnostic(
            "spice.subcircuit_ports",
            "Subcircuit has other ports",
            summary,
            Some(evidence),
            vec![],
        );
        diagnostics.push(at(diagnostic, Place::of(cx, is_definition)));
    }
    if let Some(evidence) = found.get(Signal::UnbalancedSubcircuit) {
        let summary = "A netlist has a `.subckt` without an `.ends`, or the other way around. Every subcircuit needs both.";
        let diagnostic = cx.diagnostic(
            "spice.unbalanced_subcircuit",
            "`.subckt` and `.ends` do not match",
            summary.into(),
            Some(evidence),
            vec![],
        );
        diagnostics.push(at(diagnostic, Place::first(cx)));
    }
    let syntax = found.get(Signal::NetlistSyntax).or_else(|| {
        // It also introduces errors that have a rule of their own.
        let line = found.get(Signal::NetlistLine);
        line.filter(|_| diagnostics.is_empty() && found.get(Signal::NoModel).is_none())
    });
    if let Some(evidence) = syntax.filter(|_| cx.project().backend_id == "spice") {
        let text = evidence.text.to_ascii_lowercase();
        let (title, summary) = if let Some((_, rest)) = text.split_once("undefined parameter [") {
            let name = rest.split(']').next().unwrap_or_default();
            let summary = format!(
                "An expression uses the parameter '{name}', which has no value. Define it with `.param {name}=...`, or correct its name."
            );
            ("Parameter is not defined", summary)
        } else if text.contains("instance line, ignored") {
            let summary = "ngspice left out a device, because it needs more nodes or a value. The results are those of a circuit without it.";
            ("Device was ignored", summary.into())
        } else {
            let summary = "ngspice does not understand a line of the netlist. Compare it with the manual: other simulators have other commands and options.";
            ("Netlist has a syntax error", summary.into())
        };
        let mut diagnostic =
            cx.diagnostic("spice.syntax_error", title, summary, Some(evidence), vec![]);
        diagnostic.severity = cx.severity();
        diagnostics.push(at(diagnostic, Place::first(cx)));
    }
    diagnostics
}

/// Reasons why a simulation has no results.
pub(crate) fn simulations(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "spice.convergence_or_model";
    let found = &cx.found;
    let convergence = found.get(Signal::Convergence).or_else(|| {
        let maybe = found.get(Signal::MaybeConvergence);
        maybe.filter(|_| cx.failed())
    });
    let mut diagnostics = Vec::new();
    if let Some(evidence) = found.get(Signal::NoModel) {
        let summary = "ngspice did not find a model, subcircuit or library file. Check the names in the netlist, and that 'Load PDK Models' and the PDK are set correctly.";
        let quick_fixes = install_pdk(cx.project()).into_iter().collect();
        diagnostics.push(cx.diagnostic(
            RULE,
            "SPICE model is missing",
            summary.into(),
            Some(evidence),
            quick_fixes,
        ));
    }
    if let Some(evidence) = convergence {
        let summary = "ngspice could not find a solution. Common reasons are floating nodes, missing supplies and steps without a rise time. Looser solver options may help as well.";
        let options = fixes::command(
            "relax_solver",
            "Add solver options to the netlist",
            "A line for the testbench, not for a terminal.",
            ".options method=gear reltol=0.003 gmin=1e-10 itl1=500 itl4=100".into(),
        );
        diagnostics.push(cx.diagnostic(
            RULE,
            "Simulation does not converge",
            summary.into(),
            Some(evidence),
            vec![options],
        ));
    }
    if let Some(evidence) = found.get(Signal::NoTestbench) {
        let text = &evidence.text;
        let (title, summary) = if text.contains("is not clear") {
            let summary = "The project has several circuits, and none has the name of the top cell. Set the analog top cell to the one that should be simulated. In a mixed-signal project, it differs from the top module of the RTL.";
            ("The circuit to simulate is not clear", summary)
        } else if text.contains("measured nothing") {
            let summary = "The testbench ran without an analysis that has a result. Add one, such as `.op` or `.tran`, to the netlist or to the analog setup, and measurements for the specifications.";
            ("Simulation has no results", summary)
        } else {
            let summary = "The sources have neither a testbench nor a circuit that a testbench can be generated for. Add a netlist with supplies, inputs and an analysis such as `.ac` or `.tran`, or set the top cell to an amplifier with the ports inp, inn, out, vdd and vss.";
            ("Testbench is missing", summary)
        };
        diagnostics.push(cx.diagnostic(
            "spice.nothing_to_simulate",
            title,
            summary.into(),
            Some(evidence),
            vec![],
        ));
    }
    if let Some(evidence) = found.get(Signal::NoCircuit)
        && diagnostics.is_empty()
        && netlists(cx).is_empty()
    {
        let summary = "ngspice found no circuit in the netlists. Check that the testbench has devices outside of subcircuits, such as supplies and an instance of the circuit, and an analysis.";
        diagnostics.push(cx.diagnostic(
            "spice.nothing_to_simulate",
            "Netlist has no circuit",
            summary.into(),
            Some(evidence),
            vec![],
        ));
    }
    let diagnostics = diagnostics.into_iter();
    diagnostics.map(|d| at(d, Place::first(cx))).collect()
}

/// A specification or measurement that corners fail for the same kind of reason.
#[derive(Default)]
struct Missed<'a> {
    /// Each with its own reason.
    corners: Vec<(&'a str, &'a str)>,
}

impl Missed<'_> {
    /// `tt_25c (52.1 < 60), ss_125c (48 < 60)`
    fn list(&self, with_reason: bool) -> String {
        let some = self.corners.iter().take(MAX_LISTED);
        let mut some: Vec<String> = some
            .map(|(corner, reason)| match with_reason {
                true => format!("{corner} ({reason})"),
                false => corner.to_string(),
            })
            .collect();
        if self.corners.len() > MAX_LISTED {
            some.push(format!("{} more", self.corners.len() - MAX_LISTED));
        }
        some.join(", ")
    }
}

/// Specifications that corners miss, and those that nothing measures.
pub(crate) fn specifications(cx: &Context) -> Vec<FlowDiagnostic> {
    let metrics = cx.request.metrics.as_ref();
    let corners = metrics.map_or(&[][..], |metrics| &metrics.analog_corners);
    let (mut unknown, mut unmeasured, mut missed) = (
        BTreeMap::<(&str, &str), Missed>::new(),
        BTreeMap::<&str, Missed>::new(),
        BTreeMap::<&str, Missed>::new(),
    );
    for corner in corners {
        for spec in &corner.failed_specs {
            // Other texts are problems of the simulation as a whole.
            let Some((name, reason)) = spec.split_once(": ") else {
                continue;
            };
            if name.contains(char::is_whitespace) {
                continue;
            }
            let meant = reason.split_once("did you mean ").map(|(_, rest)| rest);
            let of_kind = if let Some(meant) = meant {
                let meant = meant.trim_end_matches(['?', ')']);
                unknown.entry((name, meant)).or_default()
            } else if reason.contains(" < ") || reason.contains(" > ") {
                missed.entry(name).or_default()
            } else {
                unmeasured.entry(name).or_default()
            };
            of_kind.corners.push((&corner.corner_name, reason));
        }
    }

    let diagnostic = |rule: &str, title: String, summary: String, fixes: Vec<QuickFix>| {
        let mut diagnostic = cx.diagnostic(rule, &title, summary, None, fixes);
        diagnostic.severity = DiagnosticSeverity::Warning;
        diagnostic
    };
    let mut diagnostics = Vec::new();
    for ((name, meant), corners) in unknown {
        let summary = format!(
            "The specification '{name}' is neither a built-in metric nor the name of a measurement, so that it fails in {}. Did you mean '{meant}'?",
            corners.list(false)
        );
        let fix = fixes::rename_spec(cx.project(), name, meant);
        diagnostics.push(diagnostic(
            UNMEASURED,
            format!("Nothing measures '{name}'"),
            summary,
            fix.into_iter().collect(),
        ));
    }
    if has_reason(cx) {
        return diagnostics;
    }
    for (name, corners) in &unmeasured {
        let summary = format!(
            "'{name}' has no value in {}. Its measurement is missing, or the waveform never gets to what it looks for: check the name, the nodes and the time or frequency range of the analysis.",
            corners.list(false)
        );
        let diagnostic = diagnostic(
            UNMEASURED,
            format!("'{name}' has no value"),
            summary,
            vec![],
        );
        diagnostics.push(at(diagnostic, Place::first(cx)));
    }
    for (name, corners) in &missed {
        let summary = format!(
            "'{name}' does not meet its limit in {}. Compare the operating points of these corners with those that pass, or change the limit.",
            corners.list(true)
        );
        let title = format!("Specification '{name}' is not met");
        diagnostics.push(diagnostic("spice.spec_not_met", title, summary, vec![]));
    }
    // Without the metrics, the log still names them.
    if let Some(evidence) = cx
        .found
        .get(Signal::NoMeasurement)
        .filter(|_| corners.is_empty())
    {
        let summary = "Some measurements have no value: the waveform never gets to what they look for, or their nodes do not exist.";
        let mut diagnostic = cx.diagnostic(
            UNMEASURED,
            "Measurements failed",
            summary.into(),
            Some(evidence),
            vec![],
        );
        diagnostic.severity = DiagnosticSeverity::Warning;
        diagnostics.push(at(diagnostic, Place::first(cx)));
    }
    diagnostics
}
