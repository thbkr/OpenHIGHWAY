//! Finds stacks of vias that lead straight up through several metals, and those that depend on a single
//! cut somewhere.

use openhighway_core::{
    LayerMaterial3d, Result, StackLayer3d, ViaPillar, ViaPillarRequest, ViaPillarResponse,
};
use std::cmp::Reverse;
use std::collections::HashSet;

use crate::document::LayoutDocument;
use crate::geometry::{Bounds, EMPTY, union, without_noise};
use crate::hierarchy::Query;
use crate::index::SpatialIndex;

/// Cuts that are analyzed at once.
const MAX_VIA_SHAPES: usize = 250_000;
/// Cuts of two levels are on top of each other if they are no further apart than this.
const STACK_TOLERANCE_UM: f64 = 0.15;
/// Cuts of one level belong together if they are no further apart than this.
const CLUSTER_TOLERANCE_UM: f64 = 0.25;
/// Less than this is rounding.
const ROUNDING_UM: f64 = 1e-6;
/// Limits for both, in multiples of the size of the cuts. They only matter for processes with cuts below
/// 0.15 um, where the distances above would span several wires and connect everything.
const STACK_TOLERANCE_CUTS: f64 = 1.0;
const CLUSTER_TOLERANCE_CUTS: f64 = 1.7;

const DEFAULT_PILLARS: usize = 200;
const MAX_PILLARS: usize = 1000;

/// Detail that no shape is smaller than, in database units: everything is extracted as it is.
const EVERYTHING: [f64; 2] = [1e-3; 2];

/// Layers whose cuts end on the same metal from below, such as `TopVia1` and `Vmim`.
struct Level<'a> {
    layers: Vec<&'a StackLayer3d>,
    /// By index into `layers`, in micrometers. No two are the same.
    cuts: Vec<(usize, Bounds)>,
}

/// Groups of cuts that are connected.
struct Groups(Vec<u32>);

impl Groups {
    fn new(count: usize) -> Self {
        Self((0..count as u32).collect())
    }

    fn find(&mut self, item: usize) -> usize {
        let mut root = item;
        while self.0[root] as usize != root {
            self.0[root] = self.0[self.0[root] as usize];
            root = self.0[root] as usize;
        }
        root
    }

    /// The first one stays the representative, so the result does not depend on the order.
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        let (low, high) = (a.min(b), a.max(b));
        self.0[high] = low as u32;
    }
}

fn is_cut(layer: &StackLayer3d) -> bool {
    matches!(
        layer.material,
        LayerMaterial3d::Contact | LayerMaterial3d::Via
    )
}

/// Whether the metal above one cut is the one below the other.
fn can_stack(lower: &StackLayer3d, upper: &StackLayer3d) -> bool {
    match (&lower.connects_layers, &upper.connects_layers) {
        (Some([_, above]), Some([below, _])) => above == below,
        // Without names, the next level it is.
        _ => true,
    }
}

/// The smaller side of a cut.
fn size(b: &Bounds) -> f64 {
    (b[2] - b[0]).min(b[3] - b[1])
}

/// Whether two cuts are close enough, for a limit in micrometers and one in multiples of their size.
fn is_close(a: &Bounds, b: &Bounds, limit_um: f64, limit_cuts: f64) -> bool {
    let limit = limit_um.min(limit_cuts * size(a).min(size(b))) + ROUNDING_UM;
    let gap = |i: usize| (a[i] - b[i + 2]).max(b[i] - a[i + 2]);
    gap(0) <= limit && gap(1) <= limit
}

/// Where everything is that is no further apart from a cut.
fn around(b: &Bounds, limit_um: f64) -> Bounds {
    let by = limit_um + ROUNDING_UM;
    [b[0] - by, b[1] - by, b[2] + by, b[3] + by]
}

impl LayoutDocument {
    /// Finds stacks of at least `min_stack_depth` vias and contacts on top of each other, the highest and
    /// weakest ones first.
    pub fn analyze_via_pillars(&self, req: &ViaPillarRequest) -> Result<ViaPillarResponse> {
        let asked = self.region_of_interest(req.roi_bounds_um)?;
        let min_depth = req.min_stack_depth.unwrap_or(2).max(2);
        let max_pillars = req
            .max_pillars
            .unwrap_or(DEFAULT_PILLARS)
            .clamp(1, MAX_PILLARS);
        let stack = self.stack();
        let mut response = ViaPillarResponse {
            document_id: self.id.clone(),
            pdk: stack.pdk.clone(),
            analyzed_bounds_um: asked,
            total_via_shapes_scanned: 0,
            total_pillars_found: 0,
            single_cut_pillar_count: 0,
            max_stack_depth: 0,
            truncated: false,
            pillars: vec![],
            warnings: vec![],
        };

        let mut levels: Vec<Level> = Vec::new();
        for layer in stack.layers.iter().filter(|layer| is_cut(layer)) {
            let top = |layer: &StackLayer3d| Some(layer.connects_layers.as_ref()?[1].clone());
            let ends_here = top(layer);
            let same = levels
                .iter_mut()
                .find(|level| ends_here.is_some() && top(level.layers[0]) == ends_here);
            match same {
                Some(level) => level.layers.push(layer),
                None => levels.push(Level {
                    layers: vec![layer],
                    cuts: vec![],
                }),
            }
        }
        if levels.len() < 2 {
            let found = match levels.first() {
                Some(level) => format!("only the via layer '{}'", level.layers[0].name),
                None => "no via layers".into(),
            };
            let advice = match self.is_def() {
                true => {
                    ". A DEF only has the vias that it defines itself: open the GDSII or OASIS file of the same layout instead"
                }
                false => "",
            };
            response.warnings.push(format!(
                "There are no stacked vias, because the layout has {found}{advice}"
            ));
            return Ok(response);
        }

        let analyzed = self.collect_cuts(&mut levels, asked);
        response.analyzed_bounds_um = analyzed;
        if analyzed != asked {
            response.truncated = true;
            let [x0, y0, x1, y1] = analyzed;
            response.warnings.push(format!(
                "The region has more than {MAX_VIA_SHAPES} vias and contacts. Only its middle was analyzed, from ({x0:.3}, {y0:.3}) to ({x1:.3}, {y1:.3}) um. Choose a smaller region to see the rest"
            ));
        }
        response.total_via_shapes_scanned = levels.iter().map(|level| level.cuts.len()).sum();

        let mut pillars = pillars_of(&levels, min_depth);
        pillars.sort_by(|a, b| {
            let rank = |p: &ViaPillar| (Reverse(p.stack_depth), Reverse(p.single_cut_risk));
            (rank(a).cmp(&rank(b)))
                .then(a.center_um[0].total_cmp(&b.center_um[0]))
                .then(a.center_um[1].total_cmp(&b.center_um[1]))
        });
        response.total_pillars_found = pillars.len();
        response.single_cut_pillar_count = pillars.iter().filter(|p| p.single_cut_risk).count();
        response.max_stack_depth = pillars.iter().map(|p| p.stack_depth).max().unwrap_or(0);
        if pillars.len() > max_pillars {
            response.warnings.push(format!(
                "Only the first {max_pillars} of {} pillars are listed",
                pillars.len()
            ));
            pillars.truncate(max_pillars);
        }
        for (pillar, number) in pillars.iter_mut().zip(1..) {
            pillar.id = format!("vp-{number}");
        }
        response.pillars = pillars;
        Ok(response)
    }

    /// Reads all cuts of a region. If there are too many, the region shrinks around its middle: a part that
    /// is complete says more than some of the cuts of all of it. Returns what was read.
    fn collect_cuts(&self, levels: &mut [Level], region: Bounds) -> Bounds {
        let um = self.hierarchy.um_per_dbu;
        let layers = &self.hierarchy.layers;
        let numbers = levels.iter().enumerate().flat_map(|(level, l)| {
            let numbers = l.layers.iter().enumerate();
            numbers.map(move |(i, layer)| ((layer.gds_layer, layer.gds_datatype), (level, i)))
        });
        let places: Vec<_> = numbers.collect();
        let place = |number: &(u16, u16)| places.iter().find(|(n, _)| n == number).map(|(_, p)| *p);
        let visible: Vec<bool> = layers.iter().map(|l| place(l).is_some()).collect();

        let mut analyzed = region;
        let shapes = loop {
            let query = Query {
                view: analyzed.map(|v| v / um),
                detail: EVERYTHING,
                visible: &visible,
                max_shapes: MAX_VIA_SHAPES,
            };
            if let Some(shapes) = self.hierarchy.extract(&query) {
                break shapes;
            }
            // Half of the area.
            let [x0, y0, x1, y1] = analyzed;
            let share = (1.0 - 0.5f64.sqrt()) / 2.0;
            let (dx, dy) = ((x1 - x0) * share, (y1 - y0) * share);
            analyzed = [x0 + dx, y0 + dy, x1 - dx, y1 - dy];
            if dx.min(dy) < um {
                // Nothing real is this dense: the same cuts are in the file again and again.
                break vec![];
            }
        };
        for (number, shapes) in layers.iter().zip(shapes) {
            let Some((level, layer)) = place(number) else {
                continue;
            };
            // Cells that touch each other may both have the cuts between them.
            let mut seen = HashSet::new();
            let cuts = shapes.into_iter().filter_map(|(bounds, _)| {
                let is_new = seen.insert(bounds.map(|v| v.round() as i64));
                is_new.then(|| (layer, bounds.map(|v| v * um)))
            });
            levels[level].cuts.extend(cuts);
        }
        analyzed
    }
}

/// Connects cuts that are next to or on top of each other, and describes those that are high enough.
fn pillars_of(levels: &[Level], min_depth: u32) -> Vec<ViaPillar> {
    let mut starts = Vec::with_capacity(levels.len());
    let mut count = 0;
    for level in levels {
        starts.push(count);
        count += level.cuts.len();
    }
    let mut groups = Groups::new(count);
    for (i, level) in levels.iter().enumerate() {
        let bounds = |k: usize| level.cuts[k].1;
        let index = SpatialIndex::new(level.cuts.len(), bounds);
        for (k, (_, cut)) in level.cuts.iter().enumerate() {
            for other in index.touching(around(cut, CLUSTER_TOLERANCE_UM), bounds) {
                if other > k
                    && is_close(
                        cut,
                        &bounds(other),
                        CLUSTER_TOLERANCE_UM,
                        CLUSTER_TOLERANCE_CUTS,
                    )
                {
                    groups.join(starts[i] + k, starts[i] + other);
                }
            }
        }
        let Some(below) = i.checked_sub(1) else {
            continue;
        };
        for (lower, (lower_layer, cut)) in levels[below].cuts.iter().enumerate() {
            for upper in index.touching(around(cut, STACK_TOLERANCE_UM), bounds) {
                let (upper_layer, upper_cut) = &level.cuts[upper];
                let (a, b) = (
                    levels[below].layers[*lower_layer],
                    level.layers[*upper_layer],
                );
                if can_stack(a, b)
                    && is_close(cut, upper_cut, STACK_TOLERANCE_UM, STACK_TOLERANCE_CUTS)
                {
                    groups.join(starts[below] + lower, starts[i] + upper);
                }
            }
        }
    }

    /// Cuts of a group on one level.
    struct Part {
        level: usize,
        /// The lowest one that has any.
        layer: usize,
        cuts: u32,
    }
    let mut parts: Vec<(Vec<Part>, Bounds)> = Vec::new();
    let mut part_of: Vec<Option<u32>> = vec![None; count];
    for (i, level) in levels.iter().enumerate() {
        for (k, (layer, cut)) in level.cuts.iter().enumerate() {
            let root = groups.find(starts[i] + k);
            let part = *part_of[root].get_or_insert_with(|| {
                parts.push((vec![], EMPTY));
                parts.len() as u32 - 1
            });
            let (found, bounds) = &mut parts[part as usize];
            *bounds = union(*bounds, *cut);
            match found.last_mut().filter(|part| part.level == i) {
                Some(part) => {
                    part.cuts += 1;
                    part.layer = part.layer.min(*layer);
                }
                None => found.push(Part {
                    level: i,
                    layer: *layer,
                    cuts: 1,
                }),
            }
        }
    }

    let describe = |(parts, bounds): (Vec<Part>, Bounds)| {
        let layer = |part: &Part| levels[part.level].layers[part.layer];
        let (first, last) = (layer(parts.first()?), layer(parts.last()?));
        let end = |layer: &StackLayer3d, i: usize| Some(layer.connects_layers.as_ref()?[i].clone());
        let bounds = bounds.map(without_noise);
        let cut_counts: Vec<u32> = parts.iter().map(|part| part.cuts).collect();
        Some(ViaPillar {
            id: String::new(),
            bounds_um: bounds,
            center_um: [0, 1].map(|i| without_noise((bounds[i] + bounds[i + 2]) / 2.0)),
            z_min_um: first.z_min_um,
            z_max_um: last.z_max_um,
            stack_depth: parts.len() as u32,
            via_layers: parts.iter().map(|part| layer(part).name.clone()).collect(),
            bottom_metal: end(first, 0),
            top_metal: end(last, 1),
            single_cut_risk: cut_counts.iter().any(|cuts| *cuts <= 1),
            cut_counts,
        })
    };
    let high = parts
        .into_iter()
        .filter(|(parts, _)| parts.len() as u32 >= min_depth);
    high.filter_map(describe).collect()
}

#[cfg(test)]
mod tests;
