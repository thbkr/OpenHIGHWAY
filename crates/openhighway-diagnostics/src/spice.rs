//! The rules for simulations of circuits with ngspice.

use openhighway_core::{DiagnosticSeverity, FlowDiagnostic, QuickFix};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::devices::{Device, closest, is_pdk_file};
use crate::fixes;
use crate::rules::{Context, InFile, install_pdk};
use crate::scan::{Evidence, Signal};

const NETLISTS: [&str; 7] = ["spice", "spi", "sp", "cir", "ckt", "net", "sch"];
pub(crate) const MAX_LISTED: usize = 6;
const UNMEASURED: &str = "spice.unmeasured_spec";
/// Setting that adds the models of the PDK to all simulations.
const LOAD_MODELS: &str = "load_pdk_models";

/// A netlist or schematic of the project, and a line in it.
pub(crate) struct Place {
    path: String,
    line: Option<u32>,
}

impl Place {
    /// The line with an instance that a message of ngspice names, which writes everything in lower case:
    /// `unknown subckt: x1 in out ota`. Without it, the first netlist.
    pub(crate) fn of(cx: &Context, is_wanted: impl Fn(&str) -> bool) -> Option<Self> {
        let sources = cx.project().source_files.iter();
        let mut netlists = sources.filter(|path| {
            let extension = path.rsplit('.').next().unwrap_or_default();
            NETLISTS.iter().any(|e| e.eq_ignore_ascii_case(extension))
        });
        let found = netlists.find_map(|path| {
            let text = cx.read(path)?.to_ascii_lowercase();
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
pub(crate) fn at(mut diagnostic: FlowDiagnostic, place: Option<Place>) -> FlowDiagnostic {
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
        Signal::NoExport,
        Signal::NoInclude,
        Signal::NoAnalysis,
        Signal::NoSubcircuit,
        Signal::SubcircuitPorts,
        Signal::UnbalancedSubcircuit,
        Signal::NetlistSyntax,
        Signal::NetlistLine,
        Signal::NoModel,
        Signal::UnknownSource,
        Signal::Convergence,
        Signal::NoTestbench,
        Signal::NoCircuit,
        Signal::NoTool,
        Signal::NoPdk,
    ];
    cx.failed() && reasons.iter().any(|signal| cx.found.get(*signal).is_some())
}

/// The file that ngspice did not find, unless it belongs to a PDK. That is another kind of problem.
fn missing_file<'a>(cx: &'a Context) -> Option<(&'a Evidence, &'a str)> {
    let evidence = cx.found.get(Signal::NoInclude)?;
    // `Error: Could not find include file bias.spice`, and `ERROR, library file my.lib not found`
    let (_, name) = evidence.text.split_once(" file ")?;
    let name = name.trim().trim_end_matches(" not found");
    let name = name.trim_matches(['"', '\'']);
    (!name.is_empty() && !is_pdk_file(name)).then_some((evidence, name))
}

/// Files that the netlists load, but that do not exist.
pub(crate) fn includes(cx: &Context) -> Vec<FlowDiagnostic> {
    let Some((evidence, path)) = missing_file(cx) else {
        return vec![];
    };
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let mut sources = cx.project().source_files.iter();
    let advice = match sources.find(|source| name(source) == name(path)) {
        Some(source) => format!("The project has '{source}': correct the path in the netlist"),
        None => "Add the file to the workspace, or correct its path in the netlist".into(),
    };
    let summary = format!(
        "A netlist loads the file '{path}', which does not exist. {advice}. Relative paths start at the directory of the netlist that has the `.include` or `.lib` line."
    );
    let is_reference = |line: &str| {
        let card = line.trim_start();
        [".inc", ".lib"].iter().any(|start| card.starts_with(start))
            && line.contains(&path.to_ascii_lowercase())
    };
    let title = format!("Included file '{path}' is missing");
    let diagnostic = cx.diagnostic(
        "spice.missing_include",
        &title,
        summary,
        Some(evidence),
        vec![],
    );
    vec![at(diagnostic, Place::of(cx, is_reference))]
}

/// Whether the simulations have the models of the PDK, which is the default. Forms send text as well.
fn loads_models(cx: &Context) -> bool {
    match cx.project().config.get(LOAD_MODELS) {
        Some(Value::String(text)) => !text.trim().eq_ignore_ascii_case("false"),
        value => value != Some(&Value::Bool(false)),
    }
}

/// The name of the subcircuit or model in the line of an instance: `xm1 d g s b nfet_01v8 w=1`. In lower
/// case.
fn device_name(instance: &str) -> String {
    let words = instance.split_whitespace();
    let nodes = words.take_while(|word| !word.contains('='));
    nodes.last().unwrap_or_default().to_ascii_lowercase()
}

/// A name of the netlists that is almost the same: of a subcircuit, or of a model.
fn similar_definition(cx: &Context, name: &str) -> Option<(usize, String)> {
    let texts = cx.project().source_files.iter();
    let texts: Vec<String> = texts.filter_map(|path| cx.read(path)).collect();
    let lines = texts.iter().flat_map(|text| text.lines());
    let names = lines.filter_map(|line| {
        let mut words = line.split_whitespace();
        let card = words.next()?;
        let mut cards = [".subckt", ".model"].iter();
        words
            .next()
            .filter(|_| cards.any(|c| c.eq_ignore_ascii_case(card)))
    });
    closest(name, names).map(|(distance, known)| (distance, known.into()))
}

/// Explains a name that is, or looks like, that of a device. `is_model` tells that it was not used as a
/// subcircuit. None if it does not remind of anything.
fn unknown_device(
    cx: &Context,
    name: &str,
    is_model: bool,
    evidence: &Evidence,
) -> Option<FlowDiagnostic> {
    let pdk = cx.project().pdk.trim();
    let device = Device::find(name, pdk);
    let own = similar_definition(cx, name).filter(|(distance, _)| match &device {
        Some(Device::Similar { distance: d, .. }) => distance <= d,
        device => device.is_none(),
    });
    let unknown =
        |similar: &str| format!("Unknown SPICE model '{name}' \u{2014} did you mean '{similar}'?");
    let mut quick_fixes = Vec::new();
    let (title, mut summary, family) = match (own, device) {
        (None, None) => return None,
        (Some((_, similar)), _) => {
            let title = unknown(&similar);
            let summary = format!("{title} The netlists define '{similar}', but not '{name}'.");
            (title, summary, None)
        }
        (
            None,
            Some(Device::Similar {
                family,
                name: similar,
                ..
            }),
        ) => {
            let title = unknown(&similar);
            let mut summary = format!("{title} {} has no device '{name}'.", family.name);
            if let Some(full) = family.full_name(&similar) {
                summary += &format!(" The name of its subcircuit is '{full}'.");
            }
            (title, summary, Some(family))
        }
        (None, Some(Device::Short { family, name: full })) => {
            let title = unknown(&full);
            let summary = format!(
                "{title} The names of the subcircuits of {} have this prefix.",
                family.name
            );
            (title, summary, Some(family))
        }
        (None, Some(Device::Known(family))) if !family.is_of(pdk) => {
            let summary = format!(
                "'{name}' is a device of {}, but the PDK of the project is '{pdk}'. Use a device of this PDK, or change the PDK of the project.",
                family.name
            );
            let title = format!("'{name}' is not a device of '{pdk}'");
            (title, summary, None)
        }
        (None, Some(Device::Known(family))) => {
            let summary = format!("'{name}' is a device of {}.", family.name);
            (
                format!("The device '{name}' has no model"),
                summary,
                Some(family),
            )
        }
    };
    if let Some(family) = family {
        if !loads_models(cx) && family.is_of(pdk) {
            summary += " 'Load PDK Models' is off, so that the simulation knows none of the devices of the PDK. Turn it on.";
            quick_fixes.push(fixes::load_models(LOAD_MODELS));
        } else if is_model {
            summary += " Devices of this PDK are subcircuits: the names of their instances have to start with X.";
        } else if !summary.contains('?') {
            summary += " The installed version of the PDK may not have it.";
        }
    }
    Some(cx.diagnostic(
        "spice.unknown_model",
        &title,
        summary,
        Some(evidence),
        quick_fixes,
    ))
}

/// The line of an instance that has a name, which is in lower case.
fn is_instance_of(line: &str, name: &str) -> bool {
    let mut words = line.split(|c: char| c.is_whitespace() || "{}/.=".contains(c));
    line.trim_start()
        .starts_with(|c: char| c.is_ascii_alphabetic())
        && words.any(|word| word == name)
}

/// Mistakes in the netlists, which ngspice finds before it simulates anything.
pub(crate) fn netlists(cx: &Context) -> Vec<FlowDiagnostic> {
    let found = &cx.found;
    let mut diagnostics = Vec::new();
    if let Some(evidence) = found.get(Signal::NoSubcircuit) {
        // `Error: unknown subckt: x1 in out ota w=1`
        let name = device_name(&evidence.text);
        let diagnostic = unknown_device(cx, &name, false, evidence).unwrap_or_else(|| {
            cx.diagnostic(
                "spice.missing_subcircuit",
                "Subcircuit is not defined",
                format!(
                    "No netlist defines the subcircuit '{name}'. Add the file with its `.subckt` to the sources, or correct the name in the instance."
                ),
                Some(evidence),
                vec![],
            )
        });
        let place = Place::of(cx, |line| is_instance_of(line, &name));
        diagnostics.push(at(diagnostic, place));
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
        let has_reason = [Signal::NoModel, Signal::NoInclude]
            .iter()
            .any(|s| found.get(*s).is_some());
        line.filter(|_| diagnostics.is_empty() && !has_reason)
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

/// A model that ngspice does not know, or a file of the PDK that it did not find.
fn missing_model(cx: &Context, evidence: &Evidence, is_file: bool) -> Option<FlowDiagnostic> {
    // `can't find model 'nch' from line`, or a line of its own with the instance
    let quoted = evidence.text.split_once("find model '");
    let quoted = quoted.and_then(|(_, rest)| Some(rest.split_once('\'')?.0.to_ascii_lowercase()));
    let instance = || {
        let line = cx.found.get(Signal::NetlistLine)?;
        let (_, instance) = line.text.split_once("substitute: ")?;
        Some(device_name(instance.split(" could not find ").next()?))
    };
    let name = quoted.or_else(instance).filter(|_| !is_file);
    if let Some(name) = &name {
        let place = Place::of(cx, |line| is_instance_of(line, name));
        if let Some(diagnostic) = unknown_device(cx, name, true, evidence) {
            // Its caller names the first netlist.
            return Some(at(diagnostic, place));
        }
    }
    let mut quick_fixes = Vec::new();
    let what = match &name {
        Some(name) => format!(
            "ngspice did not find a model '{name}'. Add the file with its `.model` to the sources, or correct the name in the netlist."
        ),
        None => {
            "ngspice did not find a model or library file. Check the names in the netlist.".into()
        }
    };
    let summary = match loads_models(cx) {
        true => {
            if name.is_none() {
                quick_fixes.extend(install_pdk(cx.project()));
            }
            what
        }
        false => {
            quick_fixes.push(fixes::load_models(LOAD_MODELS));
            format!("{what} If it belongs to the PDK, turn on 'Load PDK Models', which is off.")
        }
    };
    let diagnostic = cx.diagnostic(
        "spice.convergence_or_model",
        "SPICE model is missing",
        summary,
        Some(evidence),
        quick_fixes,
    );
    Some(diagnostic)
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
    let library = found.get(Signal::NoInclude);
    let library = library.filter(|_| missing_file(cx).is_none());
    // Follows after a missing source that controls a device.
    let model = found.get(Signal::NoModel).filter(|evidence| {
        found.get(Signal::UnknownSource).is_none()
            || !evidence.text.contains("no such parameter on this device")
    });
    if let Some(evidence) = model.or(library) {
        diagnostics.extend(missing_model(cx, evidence, library.is_some()));
    }
    if let Some(evidence) = found.get(Signal::NoAnalysis) {
        let summary = "No analysis is enabled \u{2014} enable OP, AC, Tran, DC, or Noise in Analog Setup. The netlist has a circuit, but no card such as `.op` or `.tran` that tells what to simulate.";
        diagnostics.push(cx.diagnostic(
            "spice.no_analysis",
            "No analysis is enabled",
            summary.into(),
            Some(evidence),
            vec![],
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
        && missing_file(cx).is_none()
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
    let diagnostics = diagnostics
        .into_iter()
        .map(|diagnostic| match diagnostic.file_path {
            Some(_) => diagnostic,
            None => at(diagnostic, Place::first(cx)),
        });
    diagnostics.collect()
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
