//! Rules for hard macros: their places, their power, and their files.

use openhighway_core::{FlowDiagnostic, MacroInstancePlacement, QuickFix};
use openhighway_rtl::MacroRoom;
use openhighway_workspace::map_setting;
use serde_json::json;

use crate::fixes;
use crate::rules::Context;
use crate::scan::Signal;

/// Horizontal straps of sky130 for both nets in LibreLane: 1.6 um each, and 1.7 um between them.
const STRAP_PAIR_UM: f64 = 4.9;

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
    let summary = || {
        let mut summary = String::from(match cx.project().macros.is_empty() {
            true => {
                "A strap or a cell is not connected to its supply net. The core may be too small for the straps, so that some have no space or do not meet each other."
            }
            false => {
                "A macro only gets power where straps cross its supply pins. That fails if the pins run along the straps above them, if they are too narrow for a via, or if no strap is above them."
            }
        });
        if !turned.is_empty() {
            summary += &format!(
                " Turned by 90 degrees: {}. The memories of sky130 have to stay upright: use N, S, FN or FS.",
                turned.join(", ")
            );
        } else if !cx.project().macros.is_empty() {
            summary += " Turn the macro by 90 degrees, move it below a strap, or make its supply pins wider (2 um or more in sky130).";
            if cx.is_librelane() {
                summary += " The straps of LibreLane are far apart, with 153 um in sky130, so that a small macro may be between them. 'PDN_HPITCH' and 'PDN_VPITCH' in 'extra_json' bring them closer together.";
            }
        }
        summary += " This has nothing to do with the space for wires.";
        summary
    };
    let closer = || cx.closer_straps().into_iter().collect();
    cx.explain(signal, rule_id, title, summary, closer)
}

pub(crate) fn repair(cx: &Context) -> Vec<FlowDiagnostic> {
    let project = cx.project();
    let libraries = project.macros.iter().filter_map(|m| m.lib_path.as_deref());
    let libraries = libraries.filter(|path| !path.trim().is_empty());
    let edges = cx.explain(
        Signal::FastEdges,
        "timing.unreachable_transition",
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
            libraries.filter(|path| !path.contains('\'')).map(relax).collect()
        },
    );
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
    [edges, nets].concat()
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
