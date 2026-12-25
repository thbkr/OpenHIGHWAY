//! Tells what is at a place of a layout, by name as far as the names are known.

use openhighway_core::LayoutInspectHit;
use std::cmp::Ordering;

use crate::def::{self, PlacedDesign, PlacedInstance, Wire, middle};
use crate::document::LayoutDocument;
use crate::geometry::{Bounds, area, intersects};
use crate::hierarchy::distance;
use crate::pdk::Category;

/// What to look for.
#[derive(Debug, Clone, Copy)]
pub struct InspectQuery<'a> {
    pub at_um: [f64; 2],
    /// If not given, only what is right there counts, or else what is very close.
    pub radius_um: Option<f64>,
    /// GDSII layer and datatype. Empty for all.
    pub visible_layers: &'a [(u16, u16)],
}

const DEFAULT_RADIUS_UM: f64 = 0.5;

/// Hits of one kind before they are put in order.
struct Found {
    hit: LayoutInspectHit,
    distance: f64,
    /// Lower ranks come first.
    rank: u8,
}

/// Lists pins, then instances and macros, then cells without a name of their own, then shapes, the
/// nearest and smallest ones first. `design` has the names, if there is a DEF of the same layout.
pub fn inspect(
    document: &LayoutDocument,
    design: Option<&PlacedDesign>,
    query: InspectQuery,
) -> Vec<LayoutInspectHit> {
    let [x, y] = query.at_um;
    let radius = query.radius_um.unwrap_or(DEFAULT_RADIUS_UM);
    let view = [x - radius, y - radius, x + radius, y + radius];
    let is_visible = |layer: (u16, u16)| {
        query.visible_layers.is_empty() || query.visible_layers.contains(&layer)
    };
    let wires = design.map_or(vec![], |design| design.wires_in(view));

    let instances = placed(document, design, &view, is_visible);
    let mut named = Vec::new();
    let mut pins = Vec::new();
    if let Some(design) = design {
        named.extend(instances.iter().map(|instance| {
            Found {
                hit: LayoutInspectHit {
                    kind: if instance.is_macro {
                        "macro"
                    } else {
                        "instance"
                    }
                    .into(),
                    name: instance.name.clone(),
                    cell_type: Some(design.cell_type(instance).into()),
                    layer: None,
                    bounds_um: instance.bounds_um,
                    orientation: Some(instance.orientation.into()),
                    nets: design
                        .nets_of(instance)
                        .into_iter()
                        .map(String::from)
                        .collect(),
                    worst_slack_ns: None,
                },
                distance: distance(query.at_um, &instance.bounds_um),
                rank: u8::from(instance.is_filler),
            }
        }));
        if !document.is_def() || is_visible(def::PINS) {
            let near = design
                .pins
                .iter()
                .filter(|p| intersects(&p.bounds_um, &view));
            pins.extend(near.map(|pin| Found {
                hit: LayoutInspectHit {
                    kind: "pin".into(),
                    name: pin.name.clone(),
                    cell_type: None,
                    layer: pin.layer.clone(),
                    bounds_um: pin.bounds_um,
                    orientation: None,
                    nets: vec![pin.net.clone()],
                    worst_slack_ns: None,
                },
                distance: distance(query.at_um, &pin.bounds_um),
                rank: 0,
            }));
        }
    }

    let nearby = document.nearby(query.at_um, radius, is_visible);
    let mut cells = Vec::new();
    for cell in nearby.cells {
        let is_named = instances.iter().any(|instance| {
            let [x, y] = middle(&cell.bounds_um);
            let same_type = design.is_some_and(|d| d.cell_type(instance) == cell.name);
            same_type && distance([x, y], &instance.bounds_um) == 0.0
        });
        if is_named {
            continue;
        }
        cells.push(Found {
            hit: LayoutInspectHit {
                kind: "cell".into(),
                // Vias are the only cells of a placed design without a name of their own.
                nets: nets_at(&wires, None, &cell.bounds_um),
                cell_type: Some(cell.name.clone()),
                name: cell.name,
                layer: None,
                bounds_um: cell.bounds_um,
                orientation: cell.orientation.map(String::from),
                worst_slack_ns: None,
            },
            distance: cell.distance_um,
            rank: 0,
        });
    }
    let mut shapes = Vec::new();
    for shape in nearby.shapes {
        // Stand-ins for cells and pins, which are listed as such.
        if design.is_some() && document.is_def() && shape.layer.0 == def::CORE.0 {
            continue;
        }
        let here = overlap(&shape.bounds_um, &view);
        shapes.push(Found {
            hit: LayoutInspectHit {
                kind: "shape".into(),
                name: shape.name.clone(),
                cell_type: None,
                layer: Some(shape.name),
                bounds_um: shape.bounds_um,
                orientation: None,
                nets: nets_at(&wires, Some(shape.layer), &here),
                worst_slack_ns: None,
            },
            distance: shape.distance_um,
            // Outlines cover everything, and say nothing about a place.
            rank: match shape.category {
                Some(Category::Routing | Category::Via) => 0,
                Some(Category::Device) => 1,
                _ => 2,
            },
        });
    }

    let mut hits = Vec::new();
    for mut found in [pins, named, cells, shapes] {
        // Neighbours only count where there is nothing else, unless a radius was asked for.
        let is_covered = found.iter().any(|f| f.distance == 0.0);
        if query.radius_um.is_none() && is_covered && !is_shape(&found) {
            found.retain(|f| f.distance == 0.0);
        }
        found.sort_by(compare);
        hits.extend(found.into_iter().map(|f| LayoutInspectHit {
            bounds_um: f.hit.bounds_um.map(without_noise),
            ..f.hit
        }));
    }
    hits
}

/// Database units are not exact in binary. No layout has any that are this small.
fn without_noise(um: f64) -> f64 {
    (um * 1e6).round() / 1e6
}

fn is_shape(found: &[Found]) -> bool {
    found.first().is_some_and(|f| f.hit.kind == "shape")
}

fn compare(a: &Found, b: &Found) -> Ordering {
    let size = |f: &Found| area(&f.hit.bounds_um);
    (a.rank.cmp(&b.rank))
        .then(a.distance.total_cmp(&b.distance))
        .then(size(a).total_cmp(&size(b)))
        .then_with(|| a.hit.name.cmp(&b.hit.name))
}

/// Placed instances near a point whose box, or in a GDSII file whose contents, are visible.
fn placed<'a>(
    document: &LayoutDocument,
    design: Option<&'a PlacedDesign>,
    view: &Bounds,
    is_visible: impl Fn((u16, u16)) -> bool,
) -> Vec<&'a PlacedInstance> {
    let mut instances = design.map_or(vec![], |design| design.instances_in(*view));
    if document.is_def() {
        instances.retain(|instance| {
            is_visible(if instance.is_macro {
                def::MACROS
            } else if instance.is_filler {
                def::FILLERS
            } else {
                def::CELLS
            })
        });
    }
    instances
}

/// Nets with wires in a box, on one layer or on any.
fn nets_at(wires: &[Wire], layer: Option<(u16, u16)>, bounds: &Bounds) -> Vec<String> {
    let mut nets: Vec<String> = Vec::new();
    for wire in wires {
        if layer.is_none_or(|layer| layer == wire.layer)
            && intersects(&wire.bounds_um, bounds)
            && !nets.iter().any(|net| net == wire.net)
        {
            nets.push(wire.net.into());
        }
    }
    nets
}

fn overlap(a: &Bounds, b: &Bounds) -> Bounds {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}
