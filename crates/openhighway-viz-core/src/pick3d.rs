//! Tells what is under a pixel of the three-dimensional view.

use openhighway_core::{
    CoreError, LayerMaterial3d, LayoutStackInfo, Pick3dHit, Pick3dRequest, Pick3dResponse, Result,
    StackLayer3d,
};
use rayon::prelude::*;

use crate::camera3d::Ray3d;
use crate::def::{self, PlacedDesign, PlacedInstance};
use crate::document::LayoutDocument;
use crate::geometry::{Bounds, area, intersects, without_noise};
use crate::inspect::nets_at;
use crate::scene3d::{
    LAYER_INDEX_MASK, LodTier, SceneBox3d, Viewport3dScene, drawn_layers, find_layer,
};
use crate::stack3d::SUBSTRATE_BOTTOM_UM;

/// Shapes this close to the point that was hit count as being there.
const TOLERANCE_UM: f64 = 2e-3;

/// Supply rails of a cell reach a bit beyond its outline.
const CELL_EDGE_UM: f64 = 0.3;

/// What a ray has hit, at `distance` along it.
#[derive(Clone, Copy)]
struct Crossing<'a> {
    distance: f64,
    hit: Target<'a>,
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Shape(&'a SceneBox3d),
    /// Index into `Viewport3dScene::overlays`.
    Overlay(usize),
    Substrate,
}

/// Finds the face through which a ray enters a box. None if it misses the box, or if the viewer is inside,
/// because faces are not drawn from behind.
fn entry(ray: &Ray3d, min: [f32; 3], max: [f32; 3], [near, far]: [f64; 2]) -> Option<f64> {
    let (mut enter, mut leave) = (f64::NEG_INFINITY, f64::INFINITY);
    for axis in 0..3 {
        let (low, high) = (f64::from(min[axis]), f64::from(max[axis]));
        let (origin, direction) = (ray.origin[axis], ray.direction[axis]);
        if direction == 0.0 {
            if origin < low || origin > high {
                return None;
            }
            continue;
        }
        let (a, b) = ((low - origin) / direction, (high - origin) / direction);
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    (enter <= leave && (near..=far).contains(&enter)).then_some(enter)
}

/// Searches boxes of a scene in the order in which they are drawn.
struct Search<'a> {
    scene: &'a Viewport3dScene,
    ray: Ray3d,
    depths: [f64; 2],
}

impl<'a> Search<'a> {
    fn distance(&self, b: &SceneBox3d) -> Option<f64> {
        let visible = self.scene.visible_box(b)?;
        entry(&self.ray, visible.min, visible.max, self.depths)
    }

    /// The closest box. The first one of those that are equally close, like the depth buffer.
    fn closest(&self, boxes: &'a [SceneBox3d]) -> Option<(usize, Crossing<'a>)> {
        let hits = boxes.par_iter().enumerate().filter_map(|(i, b)| {
            let distance = self.distance(b)?;
            let hit = Target::Shape(b);
            Some((i, Crossing { distance, hit }))
        });
        hits.min_by(|(i, a), (k, b)| a.distance.total_cmp(&b.distance).then(i.cmp(k)))
    }

    fn overlay(&self) -> Option<Crossing<'a>> {
        let (i, crossing) = self.closest(&self.scene.overlay_boxes)?;
        let hit = Target::Overlay(i);
        Some(Crossing { hit, ..crossing })
    }

    fn substrate(&self) -> Option<Crossing<'a>> {
        let distance = self.distance(self.scene.substrate_box.as_ref()?)?;
        let hit = Target::Substrate;
        Some(Crossing { distance, hit })
    }

    /// Markers and everything opaque hide what is behind them. Only where there is none of it, what one can
    /// see through counts: in X-ray mode, a via wins over the metals in front of it.
    fn find(&self, is_outline: impl Fn(&SceneBox3d) -> bool) -> Option<Crossing<'a>> {
        let geometry = &self.scene.geometry;
        let shape = |boxes: &'a [SceneBox3d]| self.closest(boxes).map(|(_, crossing)| crossing);
        let vias = shape(&geometry.via_boxes);
        let solids = shape(&geometry.solid_boxes);
        let opaque = [
            self.overlay(),
            vias,
            solids.filter(|_| !self.scene.dim_non_vias),
        ];
        let closest = |found: [Option<Crossing<'a>>; 3]| {
            let found = found.into_iter().flatten();
            found.min_by(|a, b| a.distance.total_cmp(&b.distance))
        };
        closest(opaque).or(solids).or_else(|| {
            let hits = geometry.translucent_boxes.iter().filter_map(|b| {
                let distance = self.distance(b)?;
                let hit = Target::Shape(b);
                Some((is_outline(b), Crossing { distance, hit }))
            });
            // Outlines cover everything, and say nothing about a place.
            let (outlines, wells): (Vec<_>, Vec<_>) = hits.partition(|(is_outline, _)| *is_outline);
            let first = |hits: Vec<(bool, Crossing<'a>)>| {
                let hits = hits.into_iter().map(|(_, crossing)| crossing);
                hits.min_by(|a, b| a.distance.total_cmp(&b.distance))
            };
            first(wells)
                .or_else(|| self.substrate())
                .or_else(|| first(outlines))
        })
    }
}

/// What clients call the kind of a shape.
fn kind_of(layer: &StackLayer3d) -> &'static str {
    match (layer.gds_layer, layer.gds_datatype) {
        def::CELLS | def::FILLERS => return "cell",
        def::MACROS => return "macro",
        _ => {}
    }
    match layer.material {
        LayerMaterial3d::Contact | LayerMaterial3d::Via => "via",
        LayerMaterial3d::Metal => "metal",
        LayerMaterial3d::Substrate | LayerMaterial3d::Boundary => "substrate",
        LayerMaterial3d::Well
        | LayerMaterial3d::Diffusion
        | LayerMaterial3d::Poly
        | LayerMaterial3d::Mim
        | LayerMaterial3d::Passivation
        | LayerMaterial3d::Other => "device",
    }
}

impl LayoutDocument {
    /// Finds what is drawn at a pixel. `placed` has the names, if there is a DEF of the same layout.
    pub fn pick_3d(
        &self,
        req: &Pick3dRequest,
        placed: Option<&PlacedDesign>,
    ) -> Result<Pick3dResponse> {
        if !(req.x_px.is_finite() && req.y_px.is_finite()) {
            let problem = "the position of the pixel is not a number";
            return Err(CoreError::Config(problem.into()));
        }
        let scene = self.scene_3d(&req.viewport, LodTier::FULL)?;
        let is_on = |at: f64, size: u32| (0.0..=f64::from(size)).contains(&at);
        let hit = (is_on(req.x_px, scene.width_px) && is_on(req.y_px, scene.height_px))
            .then(|| self.hit(&scene, req, placed))
            .flatten();
        Ok(Pick3dResponse {
            document_id: self.id.clone(),
            x_px: req.x_px,
            y_px: req.y_px,
            hit,
        })
    }

    fn hit(
        &self,
        scene: &Viewport3dScene,
        req: &Pick3dRequest,
        placed: Option<&PlacedDesign>,
    ) -> Option<Pick3dHit> {
        let stack = self.stack();
        let drawn = drawn_layers(stack);
        let layer_of = |b: &SceneBox3d| {
            let index = (b.flags & LAYER_INDEX_MASK) as usize;
            &stack.layers[drawn[index]]
        };
        let view = scene.view();
        let ray = view.ray(req.x_px, req.y_px);
        let search = Search {
            scene,
            ray,
            depths: view.depth_range(),
        };
        let crossing = search.find(|b| {
            let material = layer_of(b).material;
            matches!(material, LayerMaterial3d::Boundary | LayerMaterial3d::Other)
        })?;
        let at = [0, 1, 2].map(|i| ray.origin[i] + ray.direction[i] * crossing.distance);
        let origin = scene.geometry.origin_um;
        let (x, y) = (at[0] + origin[0], at[1] + origin[1]);
        // Back to the height on the chip, whatever the view has done to it.
        let height = |b: &SceneBox3d, [bottom, top]: [f64; 2]| {
            let lift = scene.lift_um(b.flags);
            let ends = [b.min_xyz[2] + lift[0], b.max_xyz[2] + lift[1]];
            let [low, high] = ends.map(f64::from);
            let share = (at[2] / f64::from(scene.z_scale) - low) / (high - low);
            bottom + (top - bottom) * share.clamp(0.0, 1.0)
        };
        let hit = match crossing.hit {
            Target::Shape(b) => {
                let layer = layer_of(b);
                let heights = [layer.z_min_um, layer.z_max_um];
                let bounds = [b.min_xyz[0], b.min_xyz[1], b.max_xyz[0], b.max_xyz[1]];
                let bounds = [0, 1, 2, 3].map(|i| f64::from(bounds[i]) + origin[i % 2]);
                let bounds = self.shape_at(layer, [x, y], bounds);
                let hit = Pick3dHit {
                    kind: kind_of(layer).into(),
                    layer_name: layer.name.clone(),
                    gds_layer: Some(layer.gds_layer),
                    gds_datatype: Some(layer.gds_datatype),
                    material: Some(layer.material),
                    bounds_um: bounds,
                    z_min_um: layer.z_min_um,
                    z_max_um: layer.z_max_um,
                    hit_point_um: [x, y, height(b, heights)],
                    overlay_id: None,
                    instance_name: None,
                    cell_type: None,
                    nets: vec![],
                };
                match placed {
                    Some(design) => with_names(hit, layer, stack, design),
                    None => hit,
                }
            }
            Target::Overlay(i) => {
                let overlay = &scene.overlays[i];
                let layer = overlay.layer.map(|layer| &stack.layers[layer]);
                let heights = [overlay.z_min_um, overlay.z_max_um];
                Pick3dHit {
                    kind: "overlay".into(),
                    layer_name: layer.map_or(&overlay.kind, |layer| &layer.name).clone(),
                    gds_layer: layer.map(|layer| layer.gds_layer),
                    gds_datatype: layer.map(|layer| layer.gds_datatype),
                    material: layer.map(|layer| layer.material),
                    bounds_um: overlay.bounds_um,
                    z_min_um: overlay.z_min_um,
                    z_max_um: overlay.z_max_um,
                    hit_point_um: [x, y, height(&scene.overlay_boxes[i], heights)],
                    overlay_id: Some(overlay.id.clone()),
                    instance_name: None,
                    cell_type: None,
                    nets: vec![],
                }
            }
            Target::Substrate => Pick3dHit {
                kind: "substrate".into(),
                layer_name: "Substrate".into(),
                gds_layer: None,
                gds_datatype: None,
                material: Some(LayerMaterial3d::Substrate),
                bounds_um: scene.roi_bounds_um,
                z_min_um: SUBSTRATE_BOTTOM_UM,
                z_max_um: 0.0,
                hit_point_um: [
                    x,
                    y,
                    (at[2] / f64::from(scene.z_scale)).clamp(SUBSTRATE_BOTTOM_UM, 0.0),
                ],
                overlay_id: None,
                instance_name: None,
                cell_type: None,
                nets: vec![],
            },
        };
        Some(Pick3dHit {
            bounds_um: hit.bounds_um.map(without_noise),
            hit_point_um: hit.hit_point_um.map(without_noise),
            ..hit
        })
    }

    /// From afar, a box may stand for many small shapes. This is the one that is really there, or the box if
    /// there is none at this very place.
    fn shape_at(&self, layer: &StackLayer3d, at: [f64; 2], drawn: Bounds) -> Bounds {
        let number = (layer.gds_layer, layer.gds_datatype);
        let found = self.nearby(at, TOLERANCE_UM, |l| l == number).shapes;
        let is_drawn = |b: &Bounds| (0..4).all(|i| (b[i] - drawn[i]).abs() < TOLERANCE_UM);
        let mut shapes: Vec<Bounds> = found.into_iter().map(|shape| shape.bounds_um).collect();
        shapes.sort_by(|a, b| {
            let other = |b| !is_drawn(b);
            (other(a).cmp(&other(b))).then(area(a).total_cmp(&area(b)))
        });
        shapes.first().copied().unwrap_or(drawn)
    }
}

/// The instance at a place. Filler cells only count if there is nothing else.
fn instance_at(design: &PlacedDesign, [x, y]: [f64; 2]) -> Option<&PlacedInstance> {
    let here = [
        x - TOLERANCE_UM,
        y - TOLERANCE_UM,
        x + TOLERANCE_UM,
        y + TOLERANCE_UM,
    ];
    let instances = design.instances_in(here).into_iter();
    instances.min_by(|a, b| {
        let size = |i: &PlacedInstance| area(&i.bounds_um);
        (a.is_filler.cmp(&b.is_filler)).then(size(a).total_cmp(&size(b)))
    })
}

/// Adds the net of a wire or via, or for what is inside of a cell, its instance and the nets of that.
fn with_names(
    mut hit: Pick3dHit,
    layer: &StackLayer3d,
    stack: &LayoutStackInfo,
    design: &PlacedDesign,
) -> Pick3dHit {
    let [x, y, _] = hit.hit_point_um;
    let here = [
        x - TOLERANCE_UM,
        y - TOLERANCE_UM,
        x + TOLERANCE_UM,
        y + TOLERANCE_UM,
    ];
    let on = |layer: &StackLayer3d| (layer.gds_layer, layer.gds_datatype);
    let is_wiring = hit.kind == "metal" || hit.kind == "via";
    if is_wiring && on(layer) != def::PINS {
        hit.nets = match &layer.connects_layers {
            // A DEF has no nets for the cuts themselves, only for the wires that they connect.
            Some(ends) => {
                let wires = design.wires_in(hit.bounds_um);
                let ends = ends.iter().filter_map(|name| find_layer(stack, name));
                let mut ends = ends.map(|end| {
                    let end = on(&stack.layers[end]);
                    nets_at(&wires, Some(end), &hit.bounds_um)
                });
                let (below, above) = (
                    ends.next().unwrap_or_default(),
                    ends.next().unwrap_or_default(),
                );
                let both = below.iter().filter(|net| above.contains(net)).cloned();
                let both: Vec<String> = both.collect();
                match (both.is_empty(), below.is_empty()) {
                    (false, _) => both,
                    (true, false) => below,
                    (true, true) => above,
                }
            }
            None => nets_at(&design.wires_in(here), Some(on(layer)), &here),
        };
    }
    if on(layer) == def::PINS {
        let mut pins = design.pins.iter();
        let pin = pins.find(|pin| intersects(&pin.bounds_um, &here));
        hit.nets.extend(pin.map(|pin| pin.net.clone()));
        return hit;
    }
    if !hit.nets.is_empty() || hit.kind == "substrate" {
        return hit;
    }
    // The flow only knows the wires between cells. Others are inside of one, unless they are fill.
    let is_inside = |instance: &&PlacedInstance| {
        let [x0, y0, x1, y1] = instance.bounds_um;
        let [a, b, c, d] = hit.bounds_um;
        let e = CELL_EDGE_UM;
        !is_wiring || (a > x0 - e && b > y0 - e && c < x1 + e && d < y1 + e)
    };
    if let Some(instance) = instance_at(design, [x, y]).filter(is_inside) {
        hit.instance_name = Some(instance.name.clone());
        hit.cell_type = Some(design.cell_type(instance).into());
        hit.nets = design
            .nets_of(instance)
            .into_iter()
            .map(String::from)
            .collect();
    }
    hit
}

#[cfg(test)]
mod tests;
