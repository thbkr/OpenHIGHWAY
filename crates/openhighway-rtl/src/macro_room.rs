//! How much room the hard macros of a project need. Without a die area, a flow makes the core as large as the
//! utilization asks for, which only depends on the area of the cells and the macros. That is too little for a
//! macro with a few cells next to it: the placer of macros keeps space free beside its pins, and the power grid
//! needs a few straps. A lower utilization only helps after many attempts.

use openhighway_core::{FloorplanPlan, MacroReference, ProjectManifest, QuickFix, QuickFixAction};
use openhighway_workspace::{
    Area, DieSize, Workspace, area_settings, find_macro, is_verilog, is_verilog_header, macro_size,
    map_setting, project_die_size,
};
use serde_json::json;
use std::collections::BTreeMap;

use crate::macro_checks::design;
use crate::macro_origins::place_origins;
use crate::macro_pins::listed;
use crate::preflight::text;

/// Space beside each macro of a new die, half of it on each side. As much as the macro placer of ORFS wants
/// for sky130 and ihp-sg13g2, which is more than for the others.
const CHANNEL_UM: f64 = 80.0;
/// For the sites that the core and the macros are aligned to.
const SPARE_UM: f64 = 15.0;
/// How much of the width and the height of a die the core has if nothing else is said. The backends leave less
/// around a large one, but then there is only more room.
const CORE_SHARE: f64 = 0.9;
/// The power grid may miss a small macro if there are only one or two straps.
const MIN_DIE_UM: f64 = 150.0;
const GRID_UM: f64 = 10.0;
/// Cells cannot be close to a macro, on each side.
const HALO_UM: f64 = 10.0;
/// Of the room that the macros leave, in percent, unless the project asks for less.
const MAX_UTILIZATION: f64 = 40.0;
/// How dense the placer of macros assumes the cells to be, unless the project says so.
const CELL_DENSITY: f64 = 0.6;
/// It also tries higher densities to find a place for them, but no block of cells that is more than three times
/// as long as wide.
const MAX_CELL_DENSITY: f64 = 0.9;
const MIN_ASPECT_RATIO: f64 = 0.33;
/// How much larger a core has to be than one that was too small, by its area.
const GROWTH: f64 = 1.5;
/// More macros are not arranged in the best way, but only in rows.
const MAX_ARRANGED: usize = 200;

/// What the floorplan of a PDK needs. Measured with ORFS and macros of 20 to 300 um.
struct Needs {
    /// Space between two macros along x and y, half of which belongs to each. ORFS calls it
    /// `RTLMP_MIN_CHANNEL_SIZE`.
    channel_um: [f64; 2],
    /// Width of the smallest core with a power grid.
    core_um: f64,
    /// Area of a NAND gate with two inputs.
    gate_um2: f64,
    /// Between the die and the core.
    ring_um: f64,
}

fn needs(pdk: &str, is_librelane: bool) -> Needs {
    let of = |channel_um, core_um, gate_um2, ring_um| Needs {
        // LibreLane only has places that somebody has chosen.
        channel_um: match is_librelane {
            true => [HALO_UM; 2],
            false => channel_um,
        },
        core_um,
        gate_um2,
        ring_um,
    };
    match pdk {
        "asap7" => of([20.0; 2], 10.0, 0.058, 0.0),
        "nangate45" => of([44.8, 30.24], 30.0, 0.8, 0.0),
        "sky130hs" => of([80.0; 2], 35.0, 4.8, 0.0),
        _ if pdk.starts_with("gf180") => of([20.0; 2], 100.0, 14.1, 0.0),
        _ if pdk.starts_with("ihp") => of([80.0; 2], 60.0, 7.26, 17.5),
        // `sky130hd`, and those that are not known.
        _ => of([80.0; 2], 35.0, 3.75, 0.0),
    }
}

/// A macro that the design uses.
struct Block {
    name: String,
    size: [f64; 2],
    /// How many of the two sides across x and y have pins of signals. The others need no space beside them.
    open_sides: [u8; 2],
    instances: usize,
}

/// The macros of a design, and the settings that its core depends on.
pub struct MacroRoom {
    blocks: Vec<Block>,
    /// The right and the upper end of all macros with a place.
    placed: Option<[f64; 2]>,
    /// Whether the flow does not have to find a place for any of them.
    is_placed: bool,
    /// If someone has chosen it.
    size: Option<DieSize>,
    /// Whether the core has a setting of its own.
    has_core: bool,
    /// In percent.
    utilization: f64,
    has_utilization: bool,
    /// Height of the core divided by its width.
    aspect_ratio: f64,
    /// Of the cells, as the placer of macros assumes it.
    density: f64,
    needs: Needs,
    backend_id: String,
}

impl MacroRoom {
    /// Reads the sources and the LEF files. None if the design has no macros, if their sizes are not known, or
    /// if something else than the settings of the project decides about the die.
    pub fn new(workspace: &Workspace, project: &ProjectManifest) -> Option<Self> {
        if project.macros.is_empty() || has_own_floorplan(project) {
            return None;
        }
        // As a run places its macros.
        let mut project = project.clone();
        place_origins(workspace, &mut project);
        let project = &project;
        let is_librelane = project.backend_id == "librelane";
        let blocks = blocks(workspace, project)?;
        let sizes: BTreeMap<&str, [f64; 2]> =
            blocks.iter().map(|b| (b.name.as_str(), b.size)).collect();
        let (placed, places) = places(project.floorplan.as_ref(), &sizes);
        let (utilization, default, aspect_ratio) = match is_librelane {
            true => ("FP_CORE_UTIL", 50.0, "FP_ASPECT_RATIO"),
            false => ("core_utilization", 40.0, "core_aspect_ratio"),
        };
        let positive = |key| {
            let number = text(project, key).parse().ok();
            number.filter(|number: &f64| number.is_finite() && *number > 0.0)
        };
        let set = positive(utilization);
        Some(Self {
            is_placed: places >= blocks.iter().map(|block| block.instances).sum(),
            placed,
            size: project_die_size(project).ok()?,
            has_core: !text(project, area_settings(&project.backend_id).1).is_empty(),
            utilization: set.unwrap_or(default).min(100.0),
            has_utilization: set.is_some(),
            aspect_ratio: positive(aspect_ratio).unwrap_or(1.0),
            density: positive("place_density").map_or(CELL_DENSITY, |density| density.min(1.0)),
            needs: needs(project.pdk.trim(), is_librelane),
            backend_id: project.backend_id.clone(),
            blocks,
        })
    }

    /// Of all instances of macros.
    fn macro_area(&self) -> f64 {
        self.sum(0.0)
    }

    /// The same with some space beside each.
    fn sum(&self, beside: f64) -> f64 {
        let areas = self
            .blocks
            .iter()
            .map(|Block { size: [w, h], .. }| (w + beside) * (h + beside));
        let areas = areas.zip(&self.blocks);
        areas
            .map(|(area, block)| area * block.instances as f64)
            .sum()
    }

    /// Width and height of the core that a flow makes if the cells have some area.
    fn core(&self, cells_um2: f64) -> [f64; 2] {
        if let Some(DieSize { die, core }) = self.size {
            let [x0, y0, x1, y1] = core.unwrap_or_else(|| self.inset(die));
            return [x1 - x0, y1 - y0];
        }
        let area = (cells_um2 + self.macro_area()) / (self.utilization / 100.0);
        let width = (area / self.aspect_ratio).sqrt();
        [width, width * self.aspect_ratio]
    }

    /// The core that the backends make in a die.
    fn inset(&self, [x0, y0, x1, y1]: Area) -> Area {
        let margin = (x1 - x0).min(y1 - y0) * (1.0 - CORE_SHARE) / 2.0;
        let margin = margin.min(10.0).max(self.needs.ring_um);
        // Without the noise of floating point numbers.
        [x0 + margin, y0 + margin, x1 - margin, y1 - margin].map(|n| (n * 1e3).round() / 1e3)
    }

    /// Whether a core of this size is too small for the macros and for cells with this area, whatever the flow
    /// does.
    fn is_too_small(&self, core: [f64; 2], cells_um2: f64) -> bool {
        // Places count from the corner of the die, which is close to that of the core.
        let ends = self.placed.is_some_and(|ends| {
            let [x0, y0] = self
                .size
                .map_or([0.0; 2], |size| [size.die[0], size.die[1]]);
            ends[0] - x0 > core[0] + 2.0 * HALO_UM || ends[1] - y0 > core[1] + 2.0 * HALO_UM
        });
        let is_narrow = core.iter().any(|um| *um < self.needs.core_um);
        let is_full = match self.is_placed {
            true => core[0] * core[1] < self.sum(HALO_UM),
            false => !self.may_fit(core, cells_um2),
        };
        is_narrow || ends || is_full
    }

    /// Width and height of a macro with the space that the placer of macros keeps free beside its pins.
    fn spaced(&self, block: &Block) -> [f64; 2] {
        [0, 1].map(|axis| {
            let side = self.needs.channel_um[axis] / 2.0;
            block.size[axis] + side * f64::from(block.open_sides[axis])
        })
    }

    /// The shorter side of the narrowest block that the cells can have.
    fn strip(&self, cells_um2: f64) -> f64 {
        (cells_um2 / MAX_CELL_DENSITY * MIN_ASPECT_RATIO).sqrt()
    }

    /// Whether a core may have places for all macros and for the cells. It has none if this says so, but the
    /// placer may also fail to find them.
    fn may_fit(&self, [width, height]: [f64; 2], cells_um2: f64) -> bool {
        let spaced = self.blocks.iter();
        let spaced: Vec<([f64; 2], usize)> = spaced
            .map(|block| (self.spaced(block), block.instances))
            .collect();
        let macros: f64 = spaced.iter().map(|([w, h], n)| w * h * *n as f64).sum();
        if macros + cells_um2 / self.density > width * height {
            return false;
        }
        let strip = self.strip(cells_um2);
        spaced.iter().enumerate().all(|(index, ([w, h], _))| {
            // Those that are at least as large need a field of a grid each, ...
            let [columns, rows] = [width / w, height / h].map(|count| (count + 1e-9).floor());
            let larger = spaced
                .iter()
                .filter(|(size, _)| size[0] >= *w && size[1] >= *h);
            let larger = larger.map(|(_, n)| n).sum::<usize>() as f64;
            // ... and the cells another one, or enough space beside the grid.
            let is_beside = width - columns * w >= strip || height - rows * h >= strip;
            let has_fields = larger < columns * rows || larger == columns * rows && is_beside;
            // Two different ones have to be beside or above each other.
            let mut others = spaced[index + 1..].iter();
            let is_pair = others.all(|(size, _)| w + size[0] <= width || h + size[1] <= height);
            has_fields && is_pair
        })
    }

    /// A die with enough room for the macros, for cells with this area, and for the power grid. If a floorplan
    /// `has_failed`, it is larger than the one of that.
    pub fn die(&self, cells_um2: f64, has_failed: bool) -> Area {
        let (origin, current) = match self.size {
            Some(DieSize {
                die: [x0, y0, x1, y1],
                ..
            }) => ([x0, y0], [x1 - x0, y1 - y0]),
            None => ([0.0; 2], [0.0; 2]),
        };
        let packed = if self.is_placed {
            [0.0; 2]
        } else {
            self.packed()
        };
        let beside = match self.is_placed {
            true => SPARE_UM,
            false => SPARE_UM + self.strip(cells_um2),
        };
        let mut size = [0, 1].map(|axis| {
            let end = self.placed.map_or(0.0, |ends| ends[axis] - origin[axis]);
            // The margin on the left is a part of it already.
            let to_end = (end + CHANNEL_UM / 2.0) / ((1.0 + CORE_SHARE) / 2.0);
            let room = packed[axis] + beside;
            let with_ring = room + 2.0 * self.needs.ring_um;
            [room / CORE_SHARE, with_ring, to_end, MIN_DIE_UM]
                .into_iter()
                .fold(0.0, f64::max)
        });
        let share = self.utilization.min(MAX_UTILIZATION) / 100.0;
        let mut area = self.sum(2.0 * HALO_UM) + cells_um2 / share;
        if has_failed {
            let [width, height] = self.core(cells_um2);
            area = area.max(width * height * GROWTH);
        }
        let factor = (area / (size[0] * size[1] * CORE_SHARE * CORE_SHARE))
            .sqrt()
            .max(1.0);
        size = [0, 1].map(|axis| (size[axis] * factor).max(current[axis]));
        // Not one step larger because of a rounding error.
        let [width, height] = size.map(|um| ((um - 1e-6) / GRID_UM).ceil() * GRID_UM);
        [origin[0], origin[1], origin[0] + width, origin[1] + height]
    }

    /// Width and height of all macros in rows, with space around each.
    fn packed(&self) -> [f64; 2] {
        let sizes = self.blocks.iter().flat_map(|block| {
            let size = block.size.map(|um| um + CHANNEL_UM);
            std::iter::repeat_n(size, block.instances)
        });
        let mut sizes: Vec<[f64; 2]> = sizes.collect();
        sizes.sort_by(|a, b| b[1].total_cmp(&a[1]));
        let widest = sizes.iter().map(|size| size[0]).fold(0.0, f64::max);
        let rows = |width: f64| {
            let (mut used, mut row, mut height) = (0.0_f64, 0.0, 0.0);
            for [w, h] in &sizes {
                // The first one of a row is the highest.
                if row == 0.0 || row + w > width + 1e-6 {
                    (row, height) = (0.0, height + h);
                }
                row += w;
                used = used.max(row);
            }
            [used, height]
        };
        let side = |size: &[f64; 2]| size[0].max(size[1]);
        let square = sizes.iter().map(|[w, h]| w * h).sum::<f64>().sqrt();
        let mut widths = vec![square.max(widest)];
        let mut width = 0.0;
        for [w, _] in sizes.iter().take(MAX_ARRANGED) {
            width += w;
            widths.push(width.max(widest));
        }
        let packed = widths.into_iter().map(rows);
        packed
            .min_by(|a, b| side(a).total_cmp(&side(b)))
            .unwrap_or_default()
    }

    /// Changes the settings of the project to a die. The core has the usual distance to it, unless it has a
    /// setting of its own, which comes second then: it would stay as small as it is.
    pub fn fixes(&self, die: Area, rerun_from_node: Option<&str>) -> Vec<QuickFix> {
        let (die_key, core_key) = area_settings(&self.backend_id);
        let fix = |id: &str, what: &str, key: &str, area: Area, description: String| {
            let [x0, y0, x1, y1] = area;
            QuickFix {
                id: id.into(),
                label: format!(
                    "Set {what} area to {} x {} um",
                    round(x1 - x0),
                    round(y1 - y0)
                ),
                description,
                action: QuickFixAction::SetConfig {
                    key: key.into(),
                    value: json!(corners(area)),
                    rerun_from_node: rerun_from_node.map(String::from),
                },
            }
        };
        let text = format!(
            "Sets {die_key} to '{}', which has room for {}, the cells and the power grid. It replaces the core utilization.",
            corners(die),
            self.describe()
        );
        let mut fixes = vec![fix("set_macro_die_area", "die", die_key, die, text)];
        if self.has_core {
            let core = self.inset(die);
            let text = format!(
                "Sets {core_key} to '{}', which is the usual core of the new die.",
                corners(core)
            );
            fixes.push(fix("set_macro_core_area", "core", core_key, core, text));
        }
        fixes
    }

    /// The shortest side of all macros, in micrometers.
    pub fn shortest_side(&self) -> f64 {
        let sides = self.blocks.iter().flat_map(|block| block.size);
        sides.fold(f64::INFINITY, f64::min)
    }

    /// `the macro 'amp' (40 x 40 um)`
    pub fn describe(&self) -> String {
        let names = self.blocks.iter().map(
            |Block {
                 name,
                 size: [w, h],
                 instances,
                 ..
             }| {
                let times = match instances {
                    1 => String::new(),
                    n => format!("{n} x "),
                };
                format!("{times}'{name}' ({} x {} um)", round(*w), round(*h))
            },
        );
        let names: Vec<String> = names.collect();
        let is_one = matches!(&self.blocks[..], [block] if block.instances == 1);
        format!(
            "the macro{} {}",
            if is_one { "" } else { "s" },
            listed(&names)
        )
    }

    /// What to tell before a run whose core has no room for the macros, and what to do about it. `gates` is the
    /// estimated size of everything else in NAND gates, or None if it is not known or large.
    pub(crate) fn problem(&self, gates: Option<u64>) -> Option<(String, QuickFix)> {
        let cells = gates.map(|gates| gates as f64 * self.needs.gate_um2);
        // The area of the cells decides about the size of the core.
        if self.size.is_none() && cells.is_none() {
            return None;
        }
        let cells = cells.unwrap_or(0.0);
        let core = self.core(cells);
        if !self.is_too_small(core, cells) {
            return None;
        }
        let die = self.die(cells, false);
        let [width, height] = core.map(|um| um.round());
        let cause = match self.size {
            Some(_) => format!("The die area only leaves a core of {width} x {height} um"),
            None => format!(
                "At a core utilization of {}%{}, the core only has about {width} x {height} um",
                self.utilization,
                if self.has_utilization {
                    ""
                } else {
                    ", which is the default"
                }
            ),
        };
        let mut detail = format!(
            "{cause}. That is too small for {}: a macro needs space beside its pins, the cells need some next to it, and the power grid needs room for its straps. The floorplan then stops, for example with {}. A die area of {} x {} um has enough room.",
            self.describe(),
            match self.backend_id.as_str() {
                "orfs" => "MPL-0048 or PDN-0185",
                _ => "PDN-0185",
            },
            round(die[2] - die[0]),
            round(die[3] - die[1]),
        );
        if self.has_core {
            let (_, core_key) = area_settings(&self.backend_id);
            detail += &format!(
                " '{core_key}' has to become larger as well, for example '{}'.",
                corners(self.inset(die))
            );
        }
        Some((detail, self.fixes(die, None).swap_remove(0)))
    }
}

fn round(um: f64) -> f64 {
    (um * 100.0).round() / 100.0
}

/// As the settings have it.
fn corners(area: Area) -> String {
    area.map(|um| um.to_string()).join(" ")
}

/// Whether scripts or variables of the tools decide about the die, or the ring of pads around it.
fn has_own_floorplan(project: &ProjectManifest) -> bool {
    let (key, names) = match project.backend_id.as_str() {
        "orfs" => (
            "extra_mk_vars",
            ["CORE_UTILIZATION", "DIE_AREA", "CORE_AREA", "FOOTPRINT_TCL"],
        ),
        "librelane" => (
            "extra_json",
            ["FP_CORE_UTIL", "DIE_AREA", "CORE_AREA", "FP_SIZING"],
        ),
        _ => return true,
    };
    let variables = map_setting(project, key).unwrap_or_default();
    let plan = project.floorplan.as_ref();
    let padring = plan.and_then(|plan| plan.padring.as_ref());
    names.iter().any(|name| variables.contains_key(*name))
        || !text(project, "FOOTPRINT_TCL").is_empty()
        || padring.is_some_and(|ring| ring.enabled)
}

/// The macros that the RTL uses, or all of the project if that cannot be told.
fn blocks(workspace: &Workspace, project: &ProjectManifest) -> Option<Vec<Block>> {
    let sources = project.source_files.iter();
    let sources = sources.filter(|path| is_verilog(path) || is_verilog_header(path));
    let texts = sources.map(|path| Some((path.clone(), workspace.read_lossy(path).ok()?)));
    let texts: Option<Vec<(String, String)>> = texts.collect();
    let found = texts.and_then(|texts| design(project, &texts));
    let found = found.map(|design| design.instances);
    let count = |name: &str| {
        let Some(found) = &found else {
            return 1;
        };
        let instances = found.instances.iter().filter(|i| i.module_name == name);
        match instances.count() {
            0 if !found.is_complete => 1,
            count => count,
        }
    };
    let used = project.macros.iter().filter_map(|reference| {
        let instances = count(&reference.name);
        (instances > 0).then_some((reference, instances))
    });
    let blocks = used.map(|(reference, instances)| {
        let (_, size) = macro_size(workspace, &reference.lef_path, &reference.name).ok()?;
        let is_valid = size.iter().all(|um| um.is_finite() && *um > 0.0);
        is_valid.then(|| Block {
            name: reference.name.clone(),
            size,
            open_sides: open_sides(workspace, reference),
            instances,
        })
    });
    let blocks: Vec<Block> = blocks.collect::<Option<_>>()?;
    (!blocks.is_empty()).then_some(blocks)
}

/// How many of the left and right, and of the lower and upper sides of a macro have pins of signals. All if the
/// LEF does not tell.
fn open_sides(workspace: &Workspace, reference: &MacroReference) -> [u8; 2] {
    let text = workspace.read_lossy(&reference.lef_path).ok();
    let info = text.and_then(|text| find_macro(&text, &reference.lef_path, &reference.name).ok());
    let Some(info) = info else {
        return [2; 2];
    };
    let (width, height) = (info.width_um, info.height_um);
    let mut sides = [false; 4];
    for pin in &info.pins {
        let is_supply = info.power_pins.contains(&pin.name) || info.ground_pins.contains(&pin.name);
        if let Some([x0, y0, x1, y1]) = pin.bounds_um.filter(|_| !is_supply) {
            // To the left, right, lower and upper side.
            let distances = [x0, width - x1, y0, height - y1];
            let nearest = (0..4).min_by(|a, b| distances[*a].total_cmp(&distances[*b]));
            sides[nearest.unwrap_or_default()] = true;
        }
    }
    match sides.map(u8::from) {
        [0, 0, 0, 0] => [2; 2],
        [left, right, lower, upper] => [left + right, lower + upper],
    }
}

/// The right and the upper end of the macros with a place, and how many these are.
fn places(
    plan: Option<&FloorplanPlan>,
    sizes: &BTreeMap<&str, [f64; 2]>,
) -> (Option<[f64; 2]>, usize) {
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let ends = placements.iter().filter_map(|placement| {
        let [w, h] = *sizes.get(placement.macro_name.as_str())?;
        let is_turned = ["E", "W", "FE", "FW"].contains(&placement.orientation.as_str());
        let [w, h] = if is_turned { [h, w] } else { [w, h] };
        Some([placement.x_um + w, placement.y_um + h])
    });
    let ends: Vec<[f64; 2]> = ends
        .filter(|end| end.iter().all(|um| um.is_finite()))
        .collect();
    let outermost = ends
        .iter()
        .copied()
        .reduce(|a, b| [a[0].max(b[0]), a[1].max(b[1])]);
    (outermost, ends.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: &str = "sky130hd";

    /// Macros by their width, height and number of instances.
    fn room(pdk: &str, blocks: &[(f64, f64, usize)]) -> MacroRoom {
        let blocks = blocks.iter().map(|(width, height, instances)| Block {
            name: "amp".into(),
            size: [*width, *height],
            open_sides: [2, 2],
            instances: *instances,
        });
        MacroRoom {
            blocks: blocks.collect(),
            placed: None,
            is_placed: false,
            size: None,
            has_core: false,
            utilization: 40.0,
            has_utilization: false,
            aspect_ratio: 1.0,
            density: CELL_DENSITY,
            needs: needs(pdk, false),
            backend_id: "orfs".into(),
        }
    }

    const N45: &str = "nangate45";
    /// Pins on all sides, only on the left as those of many memories, on the left and right, or only below.
    const ALL: [u8; 2] = [2, 2];
    const LEFT: [u8; 2] = [1, 0];
    const BESIDE: [u8; 2] = [2, 0];
    const BELOW: [u8; 2] = [0, 1];

    fn is_too_small(room: &MacroRoom, core: [f64; 2]) -> bool {
        // Small counters, whose cells take about as much.
        room.is_too_small(core, 110.0 * room.needs.gate_um2)
    }

    /// Next to a small counter, with real floorplans of ORFS 26Q4.
    #[test]
    fn cores_are_too_small_where_floorplans_fail() {
        let small = &[(40.0, 40.0, 1)][..];
        let (wide, large) = (&[(120.0, 80.0, 1)][..], &[(300.0, 200.0, 1)][..]);
        let square = |um: f64, instances| vec![(um, um, instances)];
        for (pdk, sides, blocks, utilization, fails) in [
            (HD, ALL, small, 40.0, true),
            (HD, ALL, small, 20.0, true),
            (HD, ALL, wide, 40.0, true),
            (HD, ALL, large, 60.0, true),
            (HD, ALL, large, 50.0, true),
            (HD, ALL, large, 40.0, false),
            ("ihp-sg13g2", ALL, small, 40.0, true),
            ("gf180", ALL, small, 40.0, true),
            (N45, ALL, small, 40.0, true),
            (N45, ALL, small, 20.0, false),
            (N45, ALL, &square(60.0, 1), 40.0, true),
            (N45, ALL, &square(80.0, 1), 40.0, false),
            (N45, ALL, &square(80.0, 1), 60.0, true),
            (N45, ALL, &square(200.0, 1), 40.0, false),
            (N45, ALL, &square(200.0, 1), 60.0, false),
            (N45, ALL, wide, 40.0, true),
            (N45, ALL, large, 40.0, false),
            (N45, ALL, large, 60.0, true),
            // Several ones need more than their area tells.
            (N45, ALL, &square(40.0, 2), 40.0, true),
            (N45, ALL, &square(40.0, 4), 40.0, true),
            (N45, ALL, &square(80.0, 2), 40.0, true),
            (N45, ALL, &square(80.0, 4), 40.0, false),
            (N45, ALL, &[(120.0, 80.0, 2)], 40.0, true),
            (N45, ALL, &square(200.0, 2), 40.0, true),
            // Sides without pins need no space.
            (N45, LEFT, &square(20.0, 1), 40.0, true),
            (N45, LEFT, &square(30.0, 1), 40.0, true),
            (N45, LEFT, small, 40.0, false),
            (N45, LEFT, small, 60.0, true),
            (N45, LEFT, &square(60.0, 1), 40.0, false),
            (N45, LEFT, &square(80.0, 1), 60.0, false),
            (N45, LEFT, &square(100.0, 1), 70.0, true),
            (N45, LEFT, wide, 40.0, false),
            (N45, LEFT, wide, 60.0, true),
            (N45, LEFT, large, 60.0, true),
            (N45, LEFT, &[(20.14, 61.6, 1)], 40.0, true),
            (N45, LEFT, &square(40.0, 2), 40.0, false),
            (N45, LEFT, &square(40.0, 4), 40.0, false),
        ] {
            let mut room = room(pdk, blocks);
            room.blocks[0].open_sides = sides;
            room.utilization = utilization;
            let core = room.core(110.0 * room.needs.gate_um2);
            let said = is_too_small(&room, core);
            assert_eq!(said, fails, "{pdk} {sides:?} {blocks:?} {core:?}");
        }
        for (pdk, sides, instances, core, fails) in [
            (HD, ALL, 1, [118.0, 125.0], true),
            // There is enough space for the macro, but none for the cells.
            (HD, ALL, 1, [132.0, 132.0], true),
            (HD, ALL, 1, [144.0, 144.0], false),
            (HD, ALL, 2, [130.0, 130.0], true),
            (HD, ALL, 2, [130.0, 200.0], true),
            (HD, ALL, 2, [130.0, 244.0], true),
            (HD, ALL, 2, [245.0, 130.0], true),
            (HD, LEFT, 2, [85.0, 105.0], false),
            (HD, LEFT, 2, [75.0, 105.0], true),
            (HD, BESIDE, 2, [140.0, 85.0], false),
            (HD, BESIDE, 2, [110.0, 120.0], true),
            (HD, [0, 1], 1, [60.0, 85.0], false),
            (HD, [0, 1], 1, [60.0, 74.0], true),
            (N45, ALL, 1, [83.0, 80.0], true),
            (N45, ALL, 1, [87.0, 69.0], true),
            (N45, ALL, 1, [87.0, 73.0], true),
            (N45, ALL, 1, [90.0, 75.0], true),
            (N45, ALL, 1, [94.0, 72.0], false),
            (N45, ALL, 1, [92.0, 82.0], false),
            (N45, ALL, 2, [100.0, 115.0], true),
            (N45, ALL, 2, [100.0, 130.0], true),
            (N45, ALL, 2, [100.0, 142.0], false),
            (N45, ALL, 2, [92.0, 142.0], false),
            (N45, ALL, 2, [88.0, 150.0], false),
            (N45, ALL, 2, [130.0, 80.0], true),
            (N45, ALL, 2, [160.0, 80.0], true),
            (N45, ALL, 2, [174.0, 80.0], false),
            (N45, BESIDE, 1, [95.0, 45.0], false),
            (N45, BESIDE, 1, [80.0, 60.0], true),
            (N45, BELOW, 1, [60.0, 60.0], false),
            (N45, BELOW, 1, [60.0, 53.0], true),
            (N45, [1, 1], 1, [75.0, 60.0], false),
            (N45, [1, 1], 1, [60.0, 75.0], true),
        ] {
            let mut room = room(pdk, &[(40.0, 40.0, instances)]);
            room.blocks[0].open_sides = sides;
            let die = [0.0, 0.0, core[0] + 10.0, core[1] + 10.0];
            let core = Some([5.0, 5.0, core[0] + 5.0, core[1] + 5.0]);
            room.size = Some(DieSize { die, core });
            let cells = 110.0 * room.needs.gate_um2;
            let said = is_too_small(&room, room.core(cells));
            assert_eq!(said, fails, "{pdk} {sides:?} {instances} {core:?}");
            // The next one is never the same or smaller, and has room for everything.
            for has_failed in [false, true] {
                room.size = Some(DieSize { die, core: None });
                let next = room.die(cells, has_failed);
                assert!(next[2] >= die[2] && next[3] >= die[3], "{next:?}");
                assert!(!has_failed || next != die);
                room.size = Some(DieSize {
                    die: next,
                    core: None,
                });
                assert!(!is_too_small(&room, room.core(cells)), "{next:?}");
            }
        }
    }

    #[test]
    fn different_macros_have_to_fit_beside_or_above_each_other() {
        let mut room = room(N45, &[(200.0, 60.0, 1), (60.0, 200.0, 1), (20.0, 20.0, 3)]);
        for (core, fails) in [
            ([280.0, 280.0], true),
            ([310.0, 260.0], true),
            ([360.0, 240.0], false),
            // Neither of them alone.
            ([240.0, 400.0], true),
            ([400.0, 225.0], true),
        ] {
            assert_eq!(room.is_too_small(core, 0.0), fails, "{core:?}");
        }
        // Those that are smaller also need places.
        room.blocks[2].instances = 40;
        assert!(room.is_too_small([360.0, 240.0], 0.0));
    }

    /// In a core of 45 x 45 um and less, next to a macro of 20 x 20 um.
    #[test]
    fn power_grids_need_a_few_straps() {
        for (um, fails) in [(45.0, false), (36.0, false), (31.0, false), (29.0, true)] {
            let mut room = room(N45, &[(20.0, 20.0, 1)]);
            (room.placed, room.is_placed) = (Some([32.0, 32.0]), true);
            assert_eq!(room.is_too_small([um, um], 0.0), fails, "{um}");
        }
    }

    #[test]
    fn dies_have_room_for_macros_cells_and_pads() {
        for (pdk, blocks, cells, expected) in [
            (HD, &[(40.0, 40.0, 1)][..], 365.0, [170.0, 170.0]),
            ("gf180", &[(40.0, 40.0, 1)], 1400.0, [180.0, 180.0]),
            // With space for its ring.
            ("ihp-sg13g2", &[(40.0, 40.0, 1)], 700.0, [190.0, 190.0]),
            (HD, &[(5.0, 5.0, 1)], 365.0, [150.0, 150.0]),
            (HD, &[(120.0, 80.0, 1)], 365.0, [260.0, 210.0]),
            (HD, &[(40.0, 40.0, 2)], 365.0, [170.0, 300.0]),
            (HD, &[(40.0, 40.0, 4)], 365.0, [300.0, 300.0]),
            (
                HD,
                &[(300.0, 200.0, 1), (40.0, 40.0, 3)],
                365.0,
                [460.0, 480.0],
            ),
            // Many cells: 100 000 um2 at 40% next to the macro.
            (HD, &[(40.0, 40.0, 1)], 1e5, [560.0, 560.0]),
        ] {
            let room = room(pdk, blocks);
            let die = room.die(cells, false);
            assert_eq!(
                die,
                [0.0, 0.0, expected[0], expected[1]],
                "{pdk} {blocks:?}"
            );
            let mut next = room;
            next.size = Some(DieSize { die, core: None });
            assert!(!next.is_too_small(next.core(cells), cells));
        }
        // Larger than the core that has failed, although that had room for the macro.
        let room = room(HD, &[(40.0, 40.0, 1)]);
        let [width, _] = room.core(1e5);
        let die = room.die(1e5, true);
        assert!(die[2] * CORE_SHARE > width * 1.2, "{die:?} after {width}");
    }

    #[test]
    fn macros_stay_where_they_were_put() {
        let mut room = room(HD, &[(40.0, 40.0, 2)]);
        // Both have a place, the outer one at (260, 30).
        (room.placed, room.is_placed) = (Some([300.0, 70.0]), true);
        assert!(room.is_too_small(room.core(365.0), 365.0));
        let die = room.die(365.0, false);
        assert_eq!(die, [0.0, 0.0, 360.0, 150.0]);
        room.size = Some(DieSize { die, core: None });
        assert!(!room.is_too_small(room.core(365.0), 365.0));
        // The corner of the die stays as well.
        let die = [100.0, 50.0, 200.0, 150.0];
        room.size = Some(DieSize { die, core: None });
        assert!(room.is_too_small(room.core(365.0), 365.0));
        assert_eq!(room.die(365.0, false), [100.0, 50.0, 360.0, 200.0]);
    }

    #[test]
    fn a_core_with_a_setting_of_its_own_changes_as_well() {
        let mut room = room("ihp-sg13g2", &[(40.0, 40.0, 1)]);
        let die = room.die(365.0, true);
        let of = |room: &MacroRoom| {
            let fixes = room.fixes(die, Some("floorplan")).into_iter();
            let fixes = fixes.map(|fix| match fix.action {
                QuickFixAction::SetConfig {
                    key,
                    value,
                    rerun_from_node,
                } => {
                    assert_eq!(rerun_from_node.as_deref(), Some("floorplan"));
                    (key, value.as_str().unwrap().to_string())
                }
                action => panic!("{action:?}"),
            });
            fixes.collect::<Vec<_>>()
        };
        let set = |key: &str, value: &str| (key.to_string(), value.to_string());
        assert_eq!(of(&room), [set("die_area", "0 0 190 190")]);
        room.has_core = true;
        room.backend_id = "librelane".into();
        assert_eq!(
            of(&room),
            [
                set("DIE_AREA", "0 0 190 190"),
                set("CORE_AREA", "17.5 17.5 172.5 172.5")
            ]
        );
    }
}
