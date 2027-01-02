//! Narrow strips of the core beside hard macros. The flows put cells there, but the straps of the power grid
//! are further apart, so that some of these cells have no power: the layout has DRC and LVS errors then.

use openhighway_core::{DiagnosticSeverity, MacroInstancePlacement, ProjectManifest};
use openhighway_workspace::{Area, DieSize, Workspace, macro_size, map_setting, used_die_size};
use serde_json::{Map, Value};

use crate::macro_checks::MacroProblem;
use crate::macro_pins::listed;

/// Strips that are not wider have no space for cells.
const NARROWEST_UM: f64 = 2.0;
/// Strips that are not narrower usually have a strap of each net.
const WIDEST_UM: f64 = 20.0;
const MAX_REPORTED: usize = 20;

const OUTCOME: &str = "Cells can be placed there, but the straps of the power grid may miss them, which ends in DRC and LVS errors";

/// A macro in the floorplan, with the space around it that has no cells.
struct Placed<'a> {
    instance: &'a str,
    keepout: Area,
}

/// Finds macros that leave a narrow strip to an edge of the core, or to another macro. Only if the size of the
/// chip does not depend on that of the cells.
pub fn narrow_channel_problems(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Vec<MacroProblem> {
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let is_flow = ["orfs", "librelane"].contains(&project.backend_id.as_str());
    if !is_flow || placements.is_empty() {
        return vec![];
    }
    let Some(DieSize { die, core }) = used_die_size(project) else {
        return vec![];
    };
    let core = core.unwrap_or_else(|| usual_core(project, die));
    let halos = halos(project, placements);
    let placed = placements.iter().zip(halos).filter_map(|(place, halo)| {
        let [x0, y0, x1, y1] = outline(workspace, project, place)?;
        Some(Placed {
            instance: &place.instance_name,
            keepout: [x0 - halo[0], y0 - halo[1], x1 + halo[2], y1 + halo[3]],
        })
    });
    let placed: Vec<Placed> = placed.collect();

    let mut messages = Vec::new();
    for (i, one) in placed.iter().enumerate() {
        let others = placed[i + 1..].iter();
        let beside = others.filter_map(|other| between(one, other));
        let found = beside_edges(one, core).into_iter().chain(beside);
        messages.extend(found.map(|message| (one.instance, message)));
    }
    let problems = messages.into_iter().take(MAX_REPORTED);
    let problems = problems.map(|(instance, message)| MacroProblem {
        severity: DiagnosticSeverity::Warning,
        code: "narrow_macro_channel",
        instance: Some(instance.into()),
        message,
    });
    problems.collect()
}

/// Without the noise of floating point numbers.
fn rounded(um: f64) -> f64 {
    (um * 1e3).round() / 1e3
}

fn is_narrow(um: f64) -> bool {
    let um = rounded(um);
    um > NARROWEST_UM && um < WIDEST_UM
}

fn beside_edges(placed: &Placed, core: Area) -> Option<String> {
    let [x0, y0, x1, y1] = placed.keepout;
    let strips = [
        ("left", x0 - core[0]),
        ("bottom", y0 - core[1]),
        ("right", core[2] - x1),
        ("top", core[3] - y1),
    ];
    let strips = strips.into_iter().filter(|(_, um)| is_narrow(*um));
    let strips = strips.map(|(edge, um)| format!("{} um at the {edge} edge", rounded(um)));
    let strips: Vec<String> = strips.collect();
    (!strips.is_empty()).then(|| {
        format!(
            "'{}' leaves a narrow strip of the core free: {}. {OUTCOME}. Move the macro up to the edge, make its halo wide enough to keep cells out, or leave at least {WIDEST_UM} um",
            placed.instance,
            listed(&strips)
        )
    })
}

/// If the macros are next to each other, or one is above the other.
fn between(a: &Placed, b: &Placed) -> Option<String> {
    let (one, other) = (a.keepout, b.keepout);
    let gap = |axis: usize| (one[axis] - other[axis + 2]).max(other[axis] - one[axis + 2]);
    let (x, y) = (gap(0), gap(1));
    let um = match (x < 0.0, y < 0.0) {
        (false, true) => x,
        (true, false) => y,
        _ => return None,
    };
    is_narrow(um).then(|| {
        format!(
            "Only a narrow strip of {} um is free between '{}' and '{}'. {OUTCOME}. Move the macros together, make their halos wide enough to keep cells out, or leave at least {WIDEST_UM} um",
            rounded(um),
            a.instance,
            b.instance
        )
    })
}

/// Where a macro is. None if its size or its orientation is not known.
fn outline(
    workspace: &Workspace,
    project: &ProjectManifest,
    placement: &MacroInstancePlacement,
) -> Option<Area> {
    let mut macros = project.macros.iter();
    let reference = macros.find(|reference| reference.name == placement.macro_name)?;
    let (_, size) = macro_size(workspace, &reference.lef_path, &reference.name).ok()?;
    let [width, height] = match placement.orientation.trim() {
        "N" | "S" | "FN" | "FS" => size,
        "E" | "W" | "FE" | "FW" => [size[1], size[0]],
        _ => return None,
    };
    let (x, y) = (placement.x_um, placement.y_um);
    let outline = [x, y, x + width, y + height];
    outline.iter().all(|um| um.is_finite()).then_some(outline)
}

/// The space around each macro that a flow keeps free of cells: left, bottom, right and top.
fn halos(project: &ProjectManifest, placements: &[MacroInstancePlacement]) -> Vec<Area> {
    let own = |placement: &MacroInstancePlacement| {
        let halo = placement.halo_um?;
        Some(halo.map(|side| side.max(0.0)))
    };
    if project.backend_id != "librelane" {
        // `MACRO_ROWS_HALO_X` and `MACRO_ROWS_HALO_Y`, which only this platform has.
        let usual = if project.pdk == "asap7" { 2.0 } else { 0.0 };
        let halos = placements.iter().map(own);
        return halos.map(|halo| halo.unwrap_or([usual; 4])).collect();
    }
    // LibreLane has one for all macros, which is the largest one here.
    let largest = placements.iter().filter_map(own);
    let largest = largest.reduce(|a, b| [0, 1, 2, 3].map(|side| a[side].max(b[side])));
    let [left, bottom, right, top] = largest.unwrap_or([10.0; 4]);
    let extra = map_setting(project, "extra_json").unwrap_or_default();
    let x = number(&extra, "FP_MACRO_HORIZONTAL_HALO").unwrap_or(left.max(right));
    let y = number(&extra, "FP_MACRO_VERTICAL_HALO").unwrap_or(bottom.max(top));
    vec![[x, y, x, y]; placements.len()]
}

fn number(settings: &Map<String, Value>, name: &str) -> Option<f64> {
    let number = match settings.get(name)? {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    };
    number.filter(|number: &f64| number.is_finite())
}

/// The core that a flow makes in a die if nothing says how large it is.
fn usual_core(project: &ProjectManifest, [x0, y0, x1, y1]: Area) -> Area {
    let pdk = project.pdk.trim();
    if project.backend_id != "librelane" {
        let margin = match pdk {
            // For the ring of its power grid.
            "ihp-sg13g2" => 17.5,
            _ => ((x1 - x0).min(y1 - y0) * 0.05).min(10.0),
        };
        return [x0 + margin, y0 + margin, x1 - margin, y1 - margin];
    }
    // LibreLane counts in sites of the cells.
    let [width, height] = match pdk {
        _ if pdk.starts_with("gf180") => [0.56, 3.92],
        _ if pdk.starts_with("ihp") => [0.48, 3.78],
        _ => [0.46, 2.72],
    };
    let extra = map_setting(project, "extra_json").unwrap_or_default();
    let margin = |name: &str, usual: f64, site: f64| number(&extra, name).unwrap_or(usual) * site;
    [
        x0 + margin("LEFT_MARGIN_MULT", 12.0, width),
        y0 + margin("BOTTOM_MARGIN_MULT", 4.0, height),
        x1 - margin("RIGHT_MARGIN_MULT", 12.0, width),
        y1 - margin("TOP_MARGIN_MULT", 4.0, height),
    ]
}
