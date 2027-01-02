//! Rules for hard macros: their places, their power, and their files.

use openhighway_core::{
    FlowDiagnostic, MacroInstancePlacement, MacroKind, MacroPinRole, MacroReference, QuickFix,
};
use openhighway_rtl::macro_pins::listed;
use openhighway_rtl::{
    BlockedStraps, MacroRoom, blocked_straps, instance_at, module_ports, roles_in_design,
};
use openhighway_workspace::{
    inspect_macro_lef, is_built_as_macro, is_verilog, is_verilog_header, map_setting,
};
use serde_json::json;
use std::collections::BTreeSet;

use crate::fixes;
use crate::limits::{Limit, is_same, reported_transition};
use crate::rules::{Context, in_project};
use crate::scan::{Evidence, Position, Signal};

/// Horizontal straps of sky130 for both nets in LibreLane: 1.6 um each, and 1.7 um between them.
const STRAP_PAIR_UM: f64 = 4.9;

/// What tools say about an instance whose pin is an `inout` but is used as an input or output, in lower
/// case. LibreLane checks the RTL with Verilator, and reads it with slang.
const PIN_DIRECTION: [&str; 6] = [
    // `'en' cannot be connected to 'inout' port (only nets are allowed)`
    "connected to 'inout' port",
    "illegal inout port connection",
    // Verilator takes an `inout` for something that drives the signal.
    "assigning to input/const variable",
    "variable also written to in always",
    "output port is connected to a constant",
    "unsupported tristate port expression",
];

impl Context<'_> {
    fn is_librelane(&self) -> bool {
        self.project().backend_id == "librelane"
    }

    fn placements(&self) -> &[MacroInstancePlacement] {
        let plan = self.project().floorplan.as_ref();
        plan.map_or(&[], |plan| &plan.macro_placements)
    }

    /// A die with enough room for the macros after one that was too small, and how to get it with one click.
    /// None if the design has no macros, or if their sizes are not known.
    pub(crate) fn die_for_macros(&self) -> Option<(String, Vec<QuickFix>)> {
        let room = MacroRoom::new(self.workspace?, self.project())?;
        let metrics = self.request.metrics.as_ref();
        let digital = metrics.and_then(|metrics| metrics.digital.as_ref());
        let cells = digital.and_then(|digital| digital.synth_area_um2);
        let die = room.die(cells.unwrap_or(0.0), true);
        let [x0, y0, x1, y1] = die;
        let advice = format!(
            "A die area of {} x {} um has room for {} with space on all sides, for the cells, and for the straps of the power grid. A lower utilization would need several attempts.",
            x1 - x0,
            y1 - y0,
            room.describe()
        );
        Some((advice, room.fixes(die, Some("floorplan"))))
    }

    /// The Verilog sources of the project that can be read, by path and text.
    pub(crate) fn rtl(&self) -> Vec<(String, String)> {
        let files = self.project().source_files.iter();
        let files = files.filter(|path| is_verilog(path) || is_verilog_header(path));
        let texts = files.filter_map(|path| Some((path.clone(), self.read(path)?)));
        texts.collect()
    }

    /// The macro whose pins cause an error at a position in the RTL, with the names of those pins: the design
    /// uses them as inputs and outputs, but the macro does not tell that they are. None for other errors.
    pub(crate) fn undirected_macro(
        &self,
        Position { path, line }: &Position,
        evidence: &Evidence,
    ) -> Option<(String, Vec<String>)> {
        let message = evidence.text.to_ascii_lowercase();
        if !PIN_DIRECTION.iter().any(|text| message.contains(text)) {
            return None;
        }
        let macros = &self.project().macros;
        let names: Vec<&str> = macros.iter().map(|used| used.name.trim()).collect();
        let text = self.read(&in_project(self.project(), path))?;
        let name = instance_at(&text, *line, &names)?;
        let used = macros.iter().find(|used| used.name.trim() == name)?;

        let sources = self.rtl();
        // An empty module among the sources goes before the LEF.
        let ports = module_ports(&sources, name);
        let undirected: BTreeSet<String> = match ports.is_empty() {
            false => {
                let ports = ports.into_iter().filter(|port| port.direction == "inout");
                ports.map(|port| port.name).collect()
            }
            true => {
                let info = inspect_macro_lef(self.workspace?, &used.lef_path).ok()?;
                let has_direction = |direction: &Option<String>| {
                    let direction = direction.as_deref().unwrap_or_default();
                    direction == "INPUT" || direction.starts_with("OUTPUT")
                };
                let pins = info
                    .pins
                    .iter()
                    .filter(|pin| !has_direction(&pin.direction));
                let bus = |name: &str| name.split('[').next().unwrap_or(name).to_string();
                pins.map(|pin| bus(&pin.name)).collect()
            }
        };
        let roles = roles_in_design(name, &sources).into_iter();
        let digital = roles.filter(|(_, role)| *role != MacroPinRole::AnalogIo);
        let pins = digital.map(|(pin, _)| pin);
        let pins: Vec<String> = pins.filter(|pin| undirected.contains(pin)).collect();
        (!pins.is_empty()).then(|| (name.to_string(), pins))
    }

    /// Which macros use the layer of the straps above them, and what to do about it. None if no LEF file shows one.
    fn blocking_macros(&self) -> Option<String> {
        let project = self.project();
        let BlockedStraps { layer, macros } = blocked_straps(self.workspace?, project)?;
        let names: Vec<String> = macros.iter().map(|m| format!("'{}'", m.name)).collect();
        let who = match names.len() {
            1 => format!("The macro {} has", names[0]),
            _ => format!("The macros {} have", listed(&names)),
        };
        let is_analog = |m: &&MacroReference| m.kind == Some(MacroKind::Analog);
        let advice = if is_built_as_macro(project) {
            format!(
                "This design leaves the straps above to the chip around it, because of \"Build as Hard Macro\" in the Flow Config. Turn that off, or use macros that stay below {layer}."
            )
        } else if macros.iter().all(is_analog) {
            format!("Draw such a layout without {layer}, and package it again.")
        } else {
            format!(
                "Open the project of the block, enable \"Build as Hard Macro\" in its Flow Config, run it again, and package it again. The block then leaves {layer} to this chip."
            )
        };
        Some(format!(
            "{who} shapes on {layer}, the layer of the straps that have to bring power to it, so that no strap can pass above. {advice} It does not help to turn or move it."
        ))
    }

    /// Brings the horizontal straps of LibreLane so close together that they cross every macro, if the
    /// project has a distance of its own. The backend takes care of the default one. Tried with sky130 only.
    fn closer_straps(&self) -> Option<QuickFix> {
        let project = self.project();
        if !self.is_librelane() || !project.pdk.starts_with("sky130") {
            return None;
        }
        let set = map_setting(project, "extra_json")?;
        let set = set.get("PDN_HPITCH")?.as_f64()?;
        let side = MacroRoom::new(self.workspace?, project)?.shortest_side();
        // The pins of a macro may not reach to its edges.
        let pitch = (side * 0.9 - STRAP_PAIR_UM).floor();
        if pitch < 2.0 * STRAP_PAIR_UM || pitch >= set {
            return None;
        }
        fixes::add_setting(
            project,
            "extra_json",
            ("PDN_HPITCH", json!(pitch as i64)),
            (
                "closer_power_straps",
                &format!("Put power straps every {pitch} um"),
            ),
            "floorplan",
        )
    }

    /// The diagnostic for a signal, if the log has it.
    fn explain(
        &self,
        signal: Signal,
        rule_id: &str,
        title: &str,
        summary: impl FnOnce() -> String,
        quick_fixes: impl FnOnce() -> Vec<QuickFix>,
    ) -> Vec<FlowDiagnostic> {
        let Some(evidence) = self.found.get(signal) else {
            return vec![];
        };
        let diagnostic = self.diagnostic(rule_id, title, summary(), Some(evidence), quick_fixes());
        vec![FlowDiagnostic {
            severity: self.severity(),
            ..diagnostic
        }]
    }
}

/// Pins of macros that the RTL uses as inputs and outputs, although the macro has them as `inout`.
pub(crate) fn pin_directions(cx: &Context) -> Vec<FlowDiagnostic> {
    let mut known = BTreeSet::new();
    let mut found = Vec::new();
    for (position, evidence) in &cx.found.positions {
        let Some((name, pins)) = cx.undirected_macro(position, evidence) else {
            continue;
        };
        if !known.insert(name.clone()) {
            continue;
        }
        let summary = format!(
            "The macro '{name}' does not tell whether these pins are inputs or outputs, so they are 'inout': {}. The RTL uses them as digital inputs and outputs, which the tools refuse for an 'inout'. Nothing is wrong in the RTL. Open the Hard Macro Packager, set the roles of these pins, and package the macro again. For a macro from somewhere else, correct the directions in its LEF.",
            listed(&pins)
        );
        let open = fixes::open_panel(
            "open_macro_packager",
            "Open Hard Macro Packager",
            "Sets the roles of the pins, and makes the files of the macro again.",
            "macro_packager",
            None,
        );
        let title = format!("Pins of macro '{name}' have no direction");
        let rule = "macro.pin_direction";
        let diagnostic = cx.diagnostic(rule, &title, summary, Some(evidence), vec![open]);
        found.push(FlowDiagnostic {
            severity: cx.severity(),
            ..diagnostic
        });
    }
    found
}

pub(crate) fn instances(cx: &Context) -> Vec<FlowDiagnostic> {
    let unknown = cx.explain(
        Signal::UnknownInstance,
        "macro.unknown_instance",
        "Placed macro is not in the design",
        || {
            "The floorplan has a place for a macro instance that the RTL does not have. The name must be the path of the instance in the RTL, such as 'u_core.u_ram'. The check of the floorplan lists the real names."
                .into()
        },
        Vec::new,
    );
    let unplaced = cx.explain(
        Signal::UnplacedMacro,
        "macro.unplaced",
        "Macro has no place in the floorplan",
        || {
            "The design has a macro without a location, and LibreLane does not choose one. Place every instance in the floorplan editor, under the name that it has in the RTL."
                .into()
        },
        Vec::new,
    );
    [unknown, unplaced].concat()
}

pub(crate) fn placement(cx: &Context) -> Vec<FlowDiagnostic> {
    if cx.found.get(Signal::NoMacroSpace).is_none() {
        return vec![];
    }
    let (advice, quick_fixes) = cx.die_for_macros().unwrap_or_else(|| {
        let advice =
            "Set a die area that leaves space around it, or place it in the floorplan editor.";
        (advice.into(), fixes::relax_layout(cx.project(), false))
    });
    cx.explain(
        Signal::NoMacroSpace,
        "macro.no_space",
        "Macros do not fit into the core",
        || {
            format!(
                "No place was found for the macros. The size of the core only follows from the area of the cells if no die area is set, which is often too small for a macro. {advice}"
            )
        },
        || quick_fixes,
    )
}

pub(crate) fn power_grid(cx: &Context) -> Vec<FlowDiagnostic> {
    // The cause of both is the same, and the first one stops the flow earlier.
    let signals = [Signal::BrokenGrid, Signal::Unpowered];
    let Some(signal) = signals.into_iter().find(|s| cx.found.get(*s).is_some()) else {
        return vec![];
    };
    let (rule_id, title) = match signal {
        Signal::BrokenGrid => ("power.grid_failed", "Power grid cannot be made"),
        _ => (
            "power.not_connected",
            "Power grid does not reach everything",
        ),
    };
    // Others have their supply pins in any direction.
    let memories = cx.placements().iter();
    let memories = memories.filter(|p| p.macro_name.starts_with("sky130_sram_"));
    let turned = memories.filter(|p| ["E", "W", "FE", "FW"].contains(&p.orientation.as_str()));
    let turned: Vec<String> = turned
        .map(|p| format!("'{}' ({})", p.instance_name, p.orientation))
        .collect();
    let blocking = cx.blocking_macros();
    let is_blocked = blocking.is_some();
    let summary = || {
        let mut summary = blocking.unwrap_or_else(|| {
            match cx.project().macros.is_empty() {
                true => {
                    "A strap or a cell is not connected to its supply net. The core may be too small for the straps, so that some have no space or do not meet each other."
                }
                false => {
                    "A macro only gets power where straps cross its supply pins. That fails if the pins run along the straps above them, if they are too narrow for a via, or if no strap is above them."
                }
            }
            .to_string()
        });
        if !turned.is_empty() {
            summary += &format!(
                " Turned by 90 degrees: {}. The memories of sky130 have to stay upright: use N, S, FN or FS.",
                turned.join(", ")
            );
        } else if !is_blocked && !cx.project().macros.is_empty() {
            summary += " Turn the macro by 90 degrees, move it below a strap, or make its supply pins wider (2 um or more in sky130). If it is a digital block of your own, its project also needs \"Build as Hard Macro\" in the Flow Config, or the block takes the layer of the straps above for itself.";
            if cx.is_librelane() {
                summary += " The straps of LibreLane are far apart, with 153 um in sky130, so that a small macro may be between them. 'PDN_HPITCH' and 'PDN_VPITCH' in 'extra_json' bring them closer together.";
            }
        }
        summary += " This has nothing to do with the space for wires.";
        summary
    };
    let closer = || {
        let closer = cx.closer_straps().filter(|_| !is_blocked);
        closer.into_iter().collect()
    };
    cx.explain(signal, rule_id, title, summary, closer)
}

/// The flow stops because no cell is as fast as a limit asks for. OpenROAD says that the limit comes from the
/// constraints, but that includes those of Liberty files.
fn edges(cx: &Context) -> Vec<FlowDiagnostic> {
    const RULE: &str = "timing.unreachable_transition";
    let macros = cx.project().macros.iter();
    let libraries = macros.filter_map(|m| m.lib_path.as_deref());
    let libraries: Vec<&str> = libraries.filter(|path| !path.trim().is_empty()).collect();
    let evidence = cx.found.get(Signal::FastEdges);
    let printed = evidence.and_then(reported_transition);
    let limit = printed.map_or(String::new(), |ns| format!(" of {ns} ns"));
    let own = evidence.and_then(|_| {
        cx.own_limit(Limit::Transition, |value| match (value, printed) {
            (Some(value), Some(printed)) => is_same(printed, value),
            // Files of memories often have such limits, those of the PDK do not.
            _ => libraries.is_empty(),
        })
    });
    if let Some(own) = own {
        let summary = format!(
            "The constraints of the project limit the transition time of all signals to less than any cell can drive, so the flow stops before it repairs the timing. The limit{limit} is {}, and not one of the PDK. Raise it, or remove it to use the limits of the cell library.",
            own.describe()
        );
        let open = vec![own.open()];
        let found = cx.explain(
            Signal::FastEdges,
            RULE,
            "Constraints ask for edges that are too fast",
            || summary,
            || open,
        );
        return found.into_iter().map(|d| own.clone().locate(d)).collect();
    }
    if libraries.is_empty() {
        return cx.explain(
            Signal::FastEdges,
            RULE,
            "Edges cannot be as fast as the constraints ask for",
            || {
                format!(
                    "The limit for the transition time{limit} is less than any cell can drive, so the flow stops before it repairs the timing. The project has no Liberty files of its own that could cause that, so look for `set_max_transition` in its constraints, and raise or remove the limit."
                )
            },
            Vec::new,
        );
    }
    cx.explain(
        Signal::FastEdges,
        RULE,
        "Liberty file asks for edges that are too fast",
        || {
            "A Liberty file limits the transition time of a pin (max_transition) to less than any cell can drive, so the flow stops before it repairs the timing. The memories of sky130 have 0.04 ns there, which is only the end of their tables. Use a copy of the file with a larger limit in the macro library, or none at all."
                .into()
        },
        || {
            let relax = |path: &str| {
                let copy = path.strip_suffix(".lib").unwrap_or(path);
                fixes::command(
                    "relax_max_transition",
                    "Make a copy with a larger limit",
                    "Then choose the copy as the Liberty file of the macro.",
                    format!(
                        "sed -E 's/(max_transition *: *)0*\\.0[0-9]*/\\11.5/' '{path}' > '{copy}_relaxed.lib'"
                    ),
                )
            };
            // Quotes could end the argument of the shell.
            let libraries = libraries.into_iter();
            libraries.filter(|path| !path.contains('\'')).map(relax).collect()
        },
    )
}

pub(crate) fn repair(cx: &Context) -> Vec<FlowDiagnostic> {
    let project = cx.project();
    let nets = cx.explain(
        Signal::BrokenRepair,
        "macro.analog_net_repair",
        "Repair after routing fails at a net",
        || {
            "OpenROAD tried to put buffers into a net without a direction, such as an analog net between a macro and a pin. Such a net must stay a plain wire. OpenHIGHWAY protects the bidirectional pins of registered macros, so check that the macro is in the macro library and that the direction in its LEF is INOUT. Leaving out the repair after routing avoids the step."
                .into()
        },
        || {
            let skip = match cx.is_librelane() {
                true => None,
                false => fixes::add_setting(
                    project,
                    "extra_mk_vars",
                    ("SKIP_INCREMENTAL_REPAIR", json!("1")),
                    ("skip_incremental_repair", "Skip the repair after routing"),
                    "route",
                ),
            };
            skip.into_iter().collect()
        },
    );
    [edges(cx), buffers(cx), nets].concat()
}

/// During the placement, a limit that no cell can meet does not stop the repair, which then puts so many buffers into
/// the design that they do not fit into the core. A larger core would not help.
fn buffers(cx: &Context) -> Vec<FlowDiagnostic> {
    let signals = [Signal::SlewBudget, Signal::Overfull];
    if !signals.iter().all(|signal| cx.found.get(*signal).is_some()) {
        return vec![];
    }
    let Some(own) = cx.own_limit(Limit::Transition, |_| true) else {
        return vec![];
    };
    let summary = format!(
        "The project limits the transition time of all signals by {}. OpenROAD has put buffers and larger cells into the design to reach that, but no cell is fast enough for some nets, and now the cells do not fit into the core anymore. This limit counts wherever the one of the PDK is larger. Raise it, or remove it to use the limits of the cell library, before you make the core larger.",
        own.describe()
    );
    let open = vec![own.open()];
    let found = cx.explain(
        Signal::SlewBudget,
        "timing.unreachable_transition",
        "Constraints ask for edges that are too fast",
        || summary,
        || open,
    );
    found.into_iter().map(|d| own.clone().locate(d)).collect()
}

pub(crate) fn streamout(cx: &Context) -> Vec<FlowDiagnostic> {
    cx.explain(
        Signal::ManyTopCells,
        "librelane.multiple_top_cells",
        "GDSII file has several top cells",
        || {
            "Magic writes the cells of some macros beside the design instead of below it, and KLayout cannot tell then which one is the chip. The GDSII file that KLayout writes does not have this problem."
                .into()
        },
        || {
            let klayout = fixes::add_setting(
                cx.project(),
                "extra_json",
                ("PRIMARY_GDSII_STREAMOUT_TOOL", json!("klayout")),
                (
                    "set_librelane_klayout_streamout",
                    "Use KLayout as Primary GDSII Streamout",
                ),
                "signoff",
            );
            klayout.filter(|_| cx.is_librelane()).into_iter().collect()
        },
    )
}
