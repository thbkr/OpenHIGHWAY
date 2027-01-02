//! What the three-dimensional view of a layout shows. Renderers get the boxes of a region once, and
//! everything that changes while somebody looks at them as a few numbers.
//!
//! The boxes have their physical positions. [`Viewport3dScene::visible_box`] says what becomes of them
//! on the way to the screen: layers are hidden, pulled apart and stretched, and planes cut the boxes. The
//! vertex shader of the GPU renderer does the same.

use openhighway_core::{
    Camera3d, ClipPlanes3d, CoreError, LayoutHeatmap, LayoutStackInfo, OverlayKind, OverlayMarker,
    Projection3d, Render3dOverlayBox, Result, StackLayer3d, Viewport3dRequest,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::camera3d::{self, Extent, View3d};
use crate::color::overlay_color;
use crate::document::LayoutDocument;
use crate::geometry::{Bounds, intersects};
use crate::hierarchy::Query;
use crate::scene::{validate_frame_size, validate_region};
use crate::stack3d::{Bucket, SUBSTRATE_BOTTOM_UM};

/// Boxes of a scene in full detail. Beyond this, small shapes are merged more aggressively instead.
pub const MAX_3D_BOXES: usize = 400_000;
/// Boxes of a scene that the CPU can draw while the user moves it.
pub const MAX_3D_BOXES_INTERACTIVE_CPU: usize = 40_000;
/// One box per layer has to be possible, however coarse the scene is.
const MIN_3D_BOXES: usize = 1024;

/// Bits of [`SceneBox3d::flags`] with the layer.
pub const LAYER_INDEX_MASK: u32 = 0xFF;
/// A layer index for what is no layer: always visible, and never moved by the exploded view.
pub const NO_LAYER: u32 = 255;
/// A via or contact, which stays as it is in X-ray mode.
pub const BIT_VIA: u32 = 0x100;
/// A marker. It is visible whatever layers are, and its layer index only tells how far it moves in the
/// exploded view. Since it may reach across several layers, the bits from [`TOP_LAYER_SHIFT`] on have
/// the layer that its upper end moves with.
pub const BIT_OVERLAY: u32 = 0x200;
/// The silicon below the layers.
pub const BIT_SUBSTRATE: u32 = 0x400;
/// A cell of a heatmap on the silicon.
pub const BIT_HEATMAP: u32 = 0x800;
pub const TOP_LAYER_SHIFT: u32 = 16;

/// Layers that fit into the visibility mask.
pub(crate) const MAX_LAYERS: usize = 128;
/// Regions shown one after the other, for example while the user compares two violations.
const CACHED_SCENES_3D: usize = 4;
/// Regions are rounded to steps of this share of their size, as a power of two.
const REGION_STEPS_LOG2: i32 = 6;
/// A box that is smaller than this share of the region is merged with its neighbours, if that is needed.
const FINEST_DETAIL: f64 = 1.0 / 8192.0;
/// Steps to get closer to the number of boxes that a scene may have.
const REFINEMENTS: usize = 3;

const SUBSTRATE_COLOR: [u8; 4] = [58, 66, 86, 255];
const HEATMAP_Z_UM: [f32; 2] = [0.01, 0.04];

/// Box with its color, laid out so that it can be uploaded to a GPU as it is. In micrometers from the
/// origin of its scene, as on the chip: not stretched, not exploded, and not cut.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SceneBox3d {
    pub min_xyz: [f32; 3],
    pub max_xyz: [f32; 3],
    /// RGBA, not premultiplied. Only translucent boxes and overlays make use of the opacity.
    pub color: [u8; 4],
    /// Index of the layer in `LayoutStackInfo::layers` or [`NO_LAYER`], and the `BIT_` constants.
    pub flags: u32,
}

/// The boxes of a region, shared by all frames that show it. None of the view controls changes them, so
/// renderers can keep what they derived from them.
#[derive(Debug)]
pub struct Scene3dGeometry {
    /// Unique within the process. A reloaded document gets new ids.
    pub id: u64,
    pub document_id: String,
    /// Added to the x and y coordinates of the boxes, which are kept small for the sake of `f32`.
    pub origin_um: [f64; 2],
    /// Contacts and vias.
    pub via_boxes: Vec<SceneBox3d>,
    /// Metals, devices, and the blocks for cells and macros, from the lowest layer to the highest one.
    pub solid_boxes: Vec<SceneBox3d>,
    /// Wells and outlines.
    pub translucent_boxes: Vec<SceneBox3d>,
    /// Number of boxes by layer index.
    pub layer_counts: Vec<usize>,
}

/// How much detail a scene has: the number of boxes that it may consist of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LodTier(usize);

impl LodTier {
    pub(crate) const FULL: Self = Self(MAX_3D_BOXES);

    fn new(max_boxes: usize) -> Self {
        Self(max_boxes.clamp(MIN_3D_BOXES, MAX_3D_BOXES))
    }
}

/// Nothing but these two decides what the boxes of a scene are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GeometryKey {
    region: QuantizedRegion,
    lod: LodTier,
}

/// A region of interest, rounded up to whole tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QuantizedRegion {
    /// Size of a tile in micrometers, as a power of two.
    zoom: i32,
    /// First tile and the one after the last, as `[x0, y0, x1, y1]`.
    tiles: [i64; 4],
}

impl QuantizedRegion {
    fn new([x0, y0, x1, y1]: Bounds) -> Self {
        let zoom = (x1 - x0).max(y1 - y0).log2().floor() as i32 - REGION_STEPS_LOG2;
        let tile = f64::from(zoom).exp2();
        let low = [x0, y0].map(|v| (v / tile).floor() as i64);
        let high = [x1, y1].map(|v| (v / tile).ceil() as i64);
        Self {
            zoom,
            tiles: [low[0], low[1], high[0], high[1]],
        }
    }

    fn bounds_um(&self) -> Bounds {
        let tile = f64::from(self.zoom).exp2();
        self.tiles.map(|t| t as f64 * tile)
    }
}

/// The geometries that were used last.
#[derive(Debug, Default)]
pub(crate) struct GeometryCache(Mutex<VecDeque<(GeometryKey, Arc<Scene3dGeometry>)>>);

impl GeometryCache {
    fn lock(&self) -> MutexGuard<'_, VecDeque<(GeometryKey, Arc<Scene3dGeometry>)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, key: &GeometryKey) -> Option<Arc<Scene3dGeometry>> {
        let mut entries = self.lock();
        let position = entries.iter().position(|(k, _)| k == key)?;
        let entry = entries.remove(position)?;
        let geometry = Arc::clone(&entry.1);
        entries.push_back(entry);
        Some(geometry)
    }

    /// Somebody else may have been faster. All get the same geometry then, so that it is uploaded once.
    fn insert(&self, key: GeometryKey, geometry: Scene3dGeometry) -> Arc<Scene3dGeometry> {
        if let Some(existing) = self.get(&key) {
            return existing;
        }
        let mut entries = self.lock();
        if entries.len() == CACHED_SCENES_3D {
            entries.pop_front();
        }
        let geometry = Arc::new(geometry);
        entries.push_back((key, Arc::clone(&geometry)));
        geometry
    }
}

/// A marker as it was asked for. The box that is drawn is a bit larger.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneOverlay3d {
    pub id: String,
    pub kind: String,
    pub bounds_um: [f64; 4],
    pub z_min_um: f64,
    pub z_max_um: f64,
    /// Index into `LayoutStackInfo::layers` of the layer that it belongs to, if it is a single one.
    pub layer: Option<usize>,
}

/// A frame of the three-dimensional view, for any `RenderBackend`.
#[derive(Debug, Clone)]
pub struct Viewport3dScene {
    pub width_px: u32,
    pub height_px: u32,
    pub roi_bounds_um: [f64; 4],
    /// With angles that renderers support.
    pub camera: Camera3d,
    pub geometry: Arc<Scene3dGeometry>,
    /// Factor for all heights.
    pub z_scale: f32,
    /// Additional height of each layer above the one below, in the exploded view.
    pub explode_step_um: f32,
    /// Height of the exploded stack, before it is stretched.
    pub max_exploded_z_um: f32,
    /// What is outside of these is cut away. In the coordinates of the geometry, after the layers have been
    /// pulled apart and before they are stretched. The height only matters for layers and markers: the
    /// substrate and the heatmap stay as the floor.
    pub clip_min_xyz: [f32; 3],
    pub clip_max_xyz: [f32; 3],
    /// A bit for each layer index, the lowest one first.
    pub layer_visibility_mask: [u32; 4],
    /// X-ray mode: everything but vias and markers is hardly visible.
    pub dim_non_vias: bool,
    pub substrate_box: Option<SceneBox3d>,
    pub heatmap_boxes: Vec<SceneBox3d>,
    pub overlay_boxes: Vec<SceneBox3d>,
    /// What `overlay_boxes` stand for, in the same order.
    pub overlays: Vec<SceneOverlay3d>,
}

/// What remains of a box on its way to the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleBox3d {
    /// In the coordinates of the view: heights are stretched.
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Faces where a plane has cut through the box: bits for `-x`, `+x`, `-y`, `+y`, `-z` and `+z`.
    pub cut_faces: u8,
}

/// Distance from which on a box counts as cut. Less than that is rounding. Same as in the shader.
fn is_beyond(position: f32, plane: f32) -> bool {
    position > plane + 1e-4 + plane.abs() * 5e-7
}

impl Viewport3dScene {
    /// How far the exploded view lifts the lower and the upper end of a box.
    pub(crate) fn lift_um(&self, flags: u32) -> [f32; 2] {
        let lift = |layer: u32| match layer < MAX_LAYERS as u32 {
            true => self.explode_step_um * layer as f32,
            false => 0.0,
        };
        let bottom = flags & LAYER_INDEX_MASK;
        let top = match flags & BIT_OVERLAY != 0 {
            true => flags >> TOP_LAYER_SHIFT & LAYER_INDEX_MASK,
            false => bottom,
        };
        [lift(bottom), lift(top)]
    }

    fn is_visible(&self, flags: u32) -> bool {
        let layer = flags & LAYER_INDEX_MASK;
        flags & BIT_OVERLAY != 0
            || layer >= MAX_LAYERS as u32
            || self.layer_visibility_mask[layer as usize / 32] >> (layer % 32) & 1 != 0
    }

    /// Does the same as the vertex shader, in the same precision. None if nothing of the box is visible.
    pub fn visible_box(&self, b: &SceneBox3d) -> Option<VisibleBox3d> {
        if !self.is_visible(b.flags) {
            return None;
        }
        let lift = self.lift_um(b.flags);
        let (mut min, mut max) = (b.min_xyz, b.max_xyz);
        min[2] += lift[0];
        max[2] += lift[1];
        let is_floor = b.flags & (BIT_SUBSTRATE | BIT_HEATMAP) != 0;
        let mut cut_faces = 0;
        for axis in 0..if is_floor { 2 } else { 3 } {
            let (low, high) = (self.clip_min_xyz[axis], self.clip_max_xyz[axis]);
            cut_faces |= u8::from(is_beyond(-min[axis], -low)) << (2 * axis);
            cut_faces |= u8::from(is_beyond(max[axis], high)) << (2 * axis + 1);
            min[axis] = min[axis].max(low);
            max[axis] = max[axis].min(high);
        }
        min[2] *= self.z_scale;
        max[2] *= self.z_scale;
        // Written so that invalid (NaN) positions are dropped as well.
        let is_empty = !(0..3).all(|axis| min[axis] < max[axis]);
        (!is_empty).then_some(VisibleBox3d {
            min,
            max,
            cut_faces,
        })
    }

    /// The camera for this frame.
    pub fn view(&self) -> View3d {
        let [x, y, z] = self.camera.target_um;
        let origin = self.geometry.origin_um;
        let target = [x - origin[0], y - origin[1], z * f64::from(self.z_scale)];
        let size_px = [self.width_px, self.height_px];
        View3d::new(&self.camera, target, &self.extent(), size_px)
    }

    /// Everything that may be visible.
    fn extent(&self) -> Extent {
        let top = self.max_exploded_z_um.max(self.clip_max_xyz[2]);
        let heights = [SUBSTRATE_BOTTOM_UM, top.into()];
        let origin = self.geometry.origin_um;
        extent(self.roi_bounds_um, origin, heights, self.z_scale.into())
    }

    /// Boxes on visible layers and all markers. The planes may have cut some of them away completely.
    pub fn primitives(&self) -> usize {
        let counts = self.geometry.layer_counts.iter().zip(0..);
        let counts = counts.filter(|(_, layer)| self.is_visible(*layer));
        counts.map(|(count, _)| count).sum::<usize>()
            + usize::from(self.substrate_box.is_some())
            + self.heatmap_boxes.len()
            + self.overlay_boxes.len()
    }
}

fn extent(roi: Bounds, origin: [f64; 2], heights_um: [f64; 2], z_scale: f64) -> Extent {
    let [x0, y0, x1, y1] = roi;
    let [bottom, top] = heights_um.map(|z| z * z_scale);
    Extent {
        min: [x0 - origin[0], y0 - origin[1], bottom],
        max: [x1 - origin[0], y1 - origin[1], top],
    }
}

/// Indices of the layers that get a bit in the visibility mask. All of them, unless a technology has more
/// than fit. Those that only mark something are left out first.
pub(crate) fn drawn_layers(stack: &LayoutStackInfo) -> Vec<usize> {
    let mut layers: Vec<usize> = (0..stack.layers.len()).collect();
    if layers.len() > MAX_LAYERS {
        layers.sort_by_key(|i| Bucket::of(&stack.layers[*i]) == Bucket::Translucent);
        layers.truncate(MAX_LAYERS);
        layers.sort_unstable();
    }
    layers
}

/// The stack as it is shown in a frame.
struct ExplodedStack<'a> {
    stack: &'a LayoutStackInfo,
    drawn: Vec<usize>,
    step_um: f64,
}

impl<'a> ExplodedStack<'a> {
    fn new(stack: &'a LayoutStackInfo, explode_factor: f64) -> Self {
        let drawn = drawn_layers(stack);
        let average = stack.total_height_um / drawn.len().max(1) as f64;
        Self {
            stack,
            step_um: explode_factor.clamp(0.0, 3.0) * average.max(0.25),
            drawn,
        }
    }

    fn height_um(&self) -> f64 {
        let steps = self.drawn.len().saturating_sub(1);
        self.stack.total_height_um + self.step_um * steps as f64
    }

    /// How far markers reach beyond what they mark.
    fn margin_um(&self) -> f64 {
        (self.stack.total_height_um * 0.002).max(0.004)
    }

    /// Layer index for a layer of the stack.
    fn index_of(&self, layer: usize) -> u32 {
        let index = self.drawn.binary_search(&layer);
        index.map_or(NO_LAYER, |index| index as u32)
    }

    /// Layer indices that the lower and the upper end of a box between two heights move with.
    fn indices_between(&self, [bottom, top]: [f64; 2]) -> [u32; 2] {
        // Layers touch each other.
        let is_inside =
            |layer: &StackLayer3d| layer.z_min_um < top - 1e-6 && layer.z_max_um > bottom + 1e-6;
        let layers = || self.drawn.iter().map(|i| &self.stack.layers[*i]).zip(0..);
        let mut inside = layers().filter(|(layer, _)| is_inside(layer));
        if let Some((_, first)) = inside.next() {
            return [first, inside.last().map_or(first, |(_, last)| last)];
        }
        // Between two layers, it stays above the lower one.
        let below = layers()
            .filter(|(layer, _)| layer.z_min_um <= bottom)
            .last();
        [below.map_or(NO_LAYER, |(_, index)| index); 2]
    }
}

/// Finds a layer of the stack by what a report calls it: its name, or its numbers as `68/20`.
pub fn find_layer(stack: &LayoutStackInfo, name: &str) -> Option<usize> {
    let name = name.trim();
    let layers = || stack.layers.iter();
    layers()
        .position(|layer| layer.name.eq_ignore_ascii_case(name))
        .or_else(|| {
            let (number, datatype) = name.split_once('/')?;
            let number = (number.trim().parse().ok()?, datatype.trim().parse().ok()?);
            layers().position(|layer| (layer.gds_layer, layer.gds_datatype) == number)
        })
}

/// The first layer that a text mentions.
fn mentioned_layer(stack: &LayoutStackInfo, text: &str) -> Option<String> {
    let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
    let mut names = words.filter(|word| !word.is_empty());
    let name = names.find(|word| {
        let mut layers = stack.layers.iter();
        layers.any(|layer| layer.name.eq_ignore_ascii_case(word))
    });
    name.map(String::from)
}

/// `#RRGGBB`
fn parse_color(hex: &str) -> Option<[u8; 3]> {
    let digits = hex.trim().strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = number.to_be_bytes();
    Some([r, g, b])
}

/// Blue, cyan, yellow and red, for values from zero to one.
fn thermal_color(value: f64) -> [u8; 4] {
    const RAMP: [[f64; 3]; 4] = [
        [32.0, 72.0, 224.0],
        [24.0, 204.0, 232.0],
        [248.0, 220.0, 56.0],
        [232.0, 44.0, 36.0],
    ];
    let position = value.clamp(0.0, 1.0) * (RAMP.len() - 1) as f64;
    let first = (position as usize).min(RAMP.len() - 2);
    let share = position - first as f64;
    let mix = |i: usize| RAMP[first][i] + (RAMP[first + 1][i] - RAMP[first][i]) * share;
    let [r, g, b] = [0, 1, 2].map(|i| mix(i).round() as u8);
    [r, g, b, 255]
}

/// The cells of a heatmap with a value, as tiles on the silicon.
fn heatmap_boxes(map: &LayoutHeatmap, roi: Bounds, origin: [f64; 2]) -> Result<Vec<SceneBox3d>> {
    let (cols, rows) = (map.cols as usize, map.rows as usize);
    if cols.checked_mul(rows) != Some(map.values.len()) {
        return Err(CoreError::Config(format!(
            "the heatmap has {} values, but {cols} x {rows} cells",
            map.values.len()
        )));
    }
    if map.values.is_empty() {
        return Ok(vec![]);
    }
    validate_region("heatmap region", map.bounds_um)?;
    let [x0, y0, x1, y1] = map.bounds_um;
    let edge =
        |low: f64, high: f64, i: usize, count: usize| low + (high - low) * i as f64 / count as f64;
    let range = map.max_value - map.min_value;
    let mut boxes = Vec::new();
    for (i, value) in map.values.iter().enumerate() {
        // There is nothing, or nothing is known about it.
        if !(value.is_finite() && *value > 0.0) {
            continue;
        }
        let (row, col) = (i / cols, i % cols);
        let bounds = [
            edge(x0, x1, col, cols),
            edge(y0, y1, row, rows),
            edge(x0, x1, col + 1, cols),
            edge(y0, y1, row + 1, rows),
        ];
        let is_inside = bounds[0] < roi[2] && bounds[2] > roi[0];
        if !is_inside || bounds[1] >= roi[3] || bounds[3] <= roi[1] {
            continue;
        }
        // The same scale as in the plane. All values may be equal.
        let share = (f64::from(*value) - map.min_value) / if range > 0.0 { range } else { 1.0 };
        boxes.push(SceneBox3d {
            min_xyz: local([bounds[0], bounds[1]], origin, HEATMAP_Z_UM[0]),
            max_xyz: local([bounds[2], bounds[3]], origin, HEATMAP_Z_UM[1]),
            color: thermal_color(if share.is_finite() { share } else { 0.0 }),
            flags: NO_LAYER | BIT_HEATMAP,
        });
    }
    Ok(boxes)
}

fn local([x, y]: [f64; 2], origin: [f64; 2], z: f32) -> [f32; 3] {
    [(x - origin[0]) as f32, (y - origin[1]) as f32, z]
}

/// Color and opacity of a marker.
fn marker_color(kind: &str) -> [u8; 4] {
    let of = |kind| {
        let color = overlay_color(kind);
        [color.r, color.g, color.b]
    };
    let ([r, g, b], opacity) = match kind {
        "drc_violation" => (of(OverlayKind::DrcViolation), 150),
        "antenna_violation" => (of(OverlayKind::AntennaViolation), 150),
        // These span large areas that should stay readable.
        "timing_path" => (of(OverlayKind::TimingPath), 40),
        "macro_boundary" => (of(OverlayKind::MacroBoundary), 40),
        "via_pillar" => ([255, 84, 214], 120),
        "inspect_hit" => ([72, 232, 255], 130),
        _ => ([236, 240, 255], 120),
    };
    [r, g, b, opacity]
}

/// A marker of the layout as if a client had asked for it.
fn document_marker(stack: &LayoutStackInfo, marker: &OverlayMarker) -> Render3dOverlayBox {
    let kind = match marker.kind {
        OverlayKind::DrcViolation => "drc_violation",
        OverlayKind::TimingPath => "timing_path",
        OverlayKind::AntennaViolation => "antenna_violation",
        OverlayKind::MacroBoundary => "macro_boundary",
    };
    let texts = [Some(&marker.label), marker.details.as_ref()];
    let mut layers = texts.into_iter().flatten();
    // An outline of a macro says nothing about a layer.
    let is_outline = marker.kind == OverlayKind::MacroBoundary;
    Render3dOverlayBox {
        id: marker.id.clone(),
        kind: kind.into(),
        bounds_um: marker.bounds_um,
        z_min_um: is_outline.then_some(0.0),
        z_max_um: is_outline.then_some(f64::from(HEATMAP_Z_UM[1]) + 0.01),
        layer_hint: layers
            .find_map(|text| mentioned_layer(stack, text))
            .filter(|_| !is_outline),
        color_hex: None,
    }
}

/// Where a marker is, and the box that is drawn for it. None if it is not in the region.
fn place_marker(
    marker: &Render3dOverlayBox,
    stack: &ExplodedStack,
    roi: Bounds,
    origin: [f64; 2],
) -> Option<(SceneOverlay3d, SceneBox3d)> {
    let [a, b, c, d] = marker.bounds_um;
    let bounds = [a.min(c), b.min(d), a.max(c), b.max(d)];
    if !bounds.iter().all(|v| v.abs() < 1e9) {
        return None;
    }
    let hint = marker.layer_hint.as_deref();
    let layer = hint.and_then(|name| find_layer(stack.stack, name));
    let heights = match layer {
        Some(layer) => {
            let layer = &stack.stack.layers[layer];
            [layer.z_min_um, layer.z_max_um]
        }
        None => [0.0, stack.stack.total_height_um],
    };
    let given = |z: Option<f64>, otherwise: f64| z.filter(|z| z.abs() < 1e6).unwrap_or(otherwise);
    let z = [
        given(marker.z_min_um, heights[0]),
        given(marker.z_max_um, heights[1]),
    ];
    let z = [z[0].min(z[1]), z[0].max(z[1])];

    // Most violations are far too small to be seen from a distance.
    let span = (roi[2] - roi[0]).max(roi[3] - roi[1]);
    let min_size = (span * 0.012).max(0.15);
    // A marker around a shape must not share its surfaces with it.
    let margin = min_size * 0.05;
    let margin_z = stack.margin_um();
    let grow = |low: f64, high: f64| {
        let missing = (min_size - (high - low)).max(0.0) / 2.0 + margin;
        [low - missing, high + missing]
    };
    let ([x0, x1], [y0, y1]) = (grow(bounds[0], bounds[2]), grow(bounds[1], bounds[3]));
    if !intersects(&[x0, y0, x1, y1], &roi) {
        return None;
    }
    let [bottom, top] = match layer {
        Some(layer) if marker.z_min_um.is_none() && marker.z_max_um.is_none() => {
            [stack.index_of(layer); 2]
        }
        _ => stack.indices_between(z),
    };
    let mut color = marker_color(&marker.kind);
    if let Some(rgb) = marker.color_hex.as_deref().and_then(parse_color) {
        color[..3].copy_from_slice(&rgb);
    }
    let drawn = SceneBox3d {
        min_xyz: local([x0, y0], origin, (z[0] - margin_z) as f32),
        max_xyz: local([x1, y1], origin, (z[1] + margin_z) as f32),
        color,
        flags: bottom | top << TOP_LAYER_SHIFT | BIT_OVERLAY,
    };
    let overlay = SceneOverlay3d {
        id: marker.id.clone(),
        kind: marker.kind.clone(),
        bounds_um: bounds,
        z_min_um: z[0],
        z_max_um: z[1],
        layer,
    };
    Some((overlay, drawn))
}

/// Lower and upper limit of an axis that is cut at shares of its length.
fn cut(low: f64, high: f64, [from, to]: [f64; 2]) -> [f64; 2] {
    let at = |share: f64| low + (high - low) * share.clamp(0.0, 1.0);
    [at(from), at(to)]
}

impl LayoutDocument {
    /// The region that a request shows: all of the layout, unless it names one.
    pub(crate) fn region_of_interest(&self, roi_bounds_um: Option<[f64; 4]>) -> Result<Bounds> {
        if let Some(roi) = roi_bounds_um {
            validate_region("region of interest", roi)?;
            return Ok(roi);
        }
        let [x0, y0, x1, y1] = self.bounds_um;
        // A layout without any shapes.
        let is_empty = x1 - x0 <= 1e-6 || y1 - y0 <= 1e-6;
        Ok(if is_empty {
            [x0, y0, x0 + 1.0, y0 + 1.0]
        } else {
            self.bounds_um
        })
    }

    /// Everything that is needed to draw a frame. `max_boxes` is the level of detail, see
    /// [`MAX_3D_BOXES`] and [`MAX_3D_BOXES_INTERACTIVE_CPU`].
    ///
    /// The boxes are only read from the layout when the region or the level of detail changes. Fails for
    /// requests that cannot be rendered.
    pub fn extract_scene_3d(
        &self,
        req: &Viewport3dRequest,
        max_boxes: usize,
    ) -> Result<Viewport3dScene> {
        self.scene_3d(req, LodTier::new(max_boxes))
    }

    pub(crate) fn scene_3d(
        &self,
        req: &Viewport3dRequest,
        lod: LodTier,
    ) -> Result<Viewport3dScene> {
        validate_frame_size(req.width_px, req.height_px)?;
        let camera = camera3d::normalized(&req.camera)?;
        let roi = self.region_of_interest(req.roi_bounds_um)?;
        let clip = req.clip.clone().unwrap_or_default();
        check_finite("Z scale", req.z_scale)?;
        check_finite("explode factor", req.explode_factor)?;
        let ClipPlanes3d {
            x_min_frac,
            x_max_frac,
            y_min_frac,
            y_max_frac,
            z_min_frac,
            z_max_frac,
        } = clip;
        let [x, y, z] = [
            [x_min_frac, x_max_frac],
            [y_min_frac, y_max_frac],
            [z_min_frac, z_max_frac],
        ];
        for share in [x, y, z].into_iter().flatten() {
            check_finite("position of a cutting plane", share)?;
        }

        let stack = ExplodedStack::new(self.stack(), req.explode_factor);
        let region = QuantizedRegion::new(roi);
        let origin = [region.bounds_um()[0], region.bounds_um()[1]];
        let heatmap_boxes = match &req.heatmap {
            Some(map) => heatmap_boxes(map, roi, origin)?,
            None => vec![],
        };
        let geometry = self.geometry_3d(GeometryKey { region, lod }, &stack.drawn);

        let own = req.show_document_overlays.then_some(&self.overlays);
        let own = own.into_iter().flatten();
        let own: Vec<_> = own.map(|m| document_marker(stack.stack, m)).collect();
        let markers = own.iter().chain(&req.overlay_boxes);
        let (overlays, overlay_boxes) = markers
            .filter_map(|marker| place_marker(marker, &stack, roi, origin))
            .unzip();

        let height = stack.height_um();
        let x = cut(roi[0], roi[2], x);
        let y = cut(roi[1], roi[3], y);
        let is_open = z[1] >= 1.0;
        let mut z = cut(0.0, height, z);
        if is_open {
            // Markers on the highest layer stay visible.
            z[1] += stack.margin_um();
        }
        Ok(Viewport3dScene {
            width_px: req.width_px,
            height_px: req.height_px,
            roi_bounds_um: roi,
            camera,
            z_scale: req.z_scale.clamp(1.0, 30.0) as f32,
            explode_step_um: stack.step_um as f32,
            max_exploded_z_um: height as f32,
            clip_min_xyz: local([x[0], y[0]], origin, z[0] as f32),
            clip_max_xyz: local([x[1], y[1]], origin, z[1] as f32),
            layer_visibility_mask: visibility_mask(&stack, &req.visible_layers),
            dim_non_vias: req.dim_non_vias,
            substrate_box: req.show_substrate.then(|| SceneBox3d {
                min_xyz: local([roi[0], roi[1]], origin, SUBSTRATE_BOTTOM_UM as f32),
                max_xyz: local([roi[2], roi[3]], origin, 0.0),
                color: SUBSTRATE_COLOR,
                flags: NO_LAYER | BIT_SUBSTRATE,
            }),
            heatmap_boxes,
            overlay_boxes,
            overlays,
            geometry,
        })
    }

    fn geometry_3d(&self, key: GeometryKey, drawn: &[usize]) -> Arc<Scene3dGeometry> {
        let cached = self.scenes_3d.get(&key);
        cached.unwrap_or_else(|| {
            let geometry = self.extract_geometry_3d(&key, drawn);
            self.scenes_3d.insert(key, geometry)
        })
    }

    /// Reads the boxes of a region on all layers.
    fn extract_geometry_3d(&self, key: &GeometryKey, drawn: &[usize]) -> Scene3dGeometry {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let um = self.hierarchy.um_per_dbu;
        let region = key.region.bounds_um();
        let stack = self.stack();
        let layers = &self.hierarchy.layers;
        // By layer index, where the hierarchy has its shapes.
        let sources: Vec<usize> = drawn
            .iter()
            .map(|i| {
                let layer = &stack.layers[*i];
                let number = (layer.gds_layer, layer.gds_datatype);
                let source = layers.iter().position(|l| *l == number);
                source.expect("the stack has the layers of the document")
            })
            .collect();
        let mut visible = vec![false; layers.len()];
        for source in &sources {
            visible[*source] = true;
        }
        let span = (region[2] - region[0]).max(region[3] - region[1]);
        let extract = |detail: f64| {
            let shapes = self.hierarchy.extract(&Query {
                view: region.map(|v| v / um),
                detail: [detail; 2],
                visible: &visible,
                max_shapes: key.lod.0,
            });
            shapes.map(|shapes| (detail, shapes))
        };
        let mut detail = span * FINEST_DETAIL / um;
        let mut is_finest = true;
        let (mut detail, mut shapes) = loop {
            if let Some(found) = extract(detail) {
                break found;
            }
            // Ends at the latest when the whole design is a single box per layer.
            detail *= 2.0;
            is_finest = false;
        };
        if !is_finest {
            // Less would be lost with something between the last two.
            let mut too_fine = detail / 2.0;
            for _ in 0..REFINEMENTS {
                let between = (too_fine * detail).sqrt();
                match extract(between) {
                    Some(found) => (detail, shapes) = found,
                    None => too_fine = between,
                }
            }
        }

        let origin = [region[0], region[1]];
        let mut geometry = Scene3dGeometry {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            document_id: self.id.clone(),
            origin_um: origin,
            via_boxes: vec![],
            solid_boxes: vec![],
            translucent_boxes: vec![],
            layer_counts: vec![],
        };
        for ((&source, &layer), index) in sources.iter().zip(drawn).zip(0..) {
            let layer = &stack.layers[layer];
            let bucket = Bucket::of(layer);
            let [r, g, b] = parse_color(&layer.color_hex).unwrap_or([200; 3]);
            let flags = match bucket {
                Bucket::Via => index | BIT_VIA,
                Bucket::Solid | Bucket::Translucent => index,
            };
            let boxes = shapes[source].iter().map(|(bounds, coverage)| {
                let [x0, y0, x1, y1] = covered(*bounds, *coverage, detail).map(|v| v * um);
                let opacity = match bucket {
                    Bucket::Translucent => layer.opacity * coverage,
                    Bucket::Via | Bucket::Solid => layer.opacity,
                };
                SceneBox3d {
                    min_xyz: local([x0, y0], origin, layer.z_min_um as f32),
                    max_xyz: local([x1, y1], origin, layer.z_max_um as f32),
                    color: [r, g, b, (opacity * 255.0).round() as u8],
                    flags,
                }
            });
            let boxes =
                boxes.filter(|b| b.min_xyz[0] < b.max_xyz[0] && b.min_xyz[1] < b.max_xyz[1]);
            let target = match bucket {
                Bucket::Via => &mut geometry.via_boxes,
                Bucket::Solid => &mut geometry.solid_boxes,
                Bucket::Translucent => &mut geometry.translucent_boxes,
            };
            let before = target.len();
            target.extend(boxes);
            geometry.layer_counts.push(target.len() - before);
        }
        geometry
    }
}

/// A box that stands for many small shapes would hide everything below it, although there are gaps between
/// them. It shrinks to the area that they cover. Other shapes stay as they are.
fn covered(bounds: Bounds, coverage: f32, detail: f64) -> Bounds {
    let [x0, y0, x1, y1] = bounds;
    let is_merged = x1 - x0 < detail && y1 - y0 < detail;
    if !is_merged {
        return bounds;
    }
    let gap = (1.0 - f64::from(coverage).sqrt()) / 2.0;
    let (gap_x, gap_y) = ((x1 - x0) * gap, (y1 - y0) * gap);
    [x0 + gap_x, y0 + gap_y, x1 - gap_x, y1 - gap_y]
}

fn check_finite(what: &str, value: f64) -> Result<()> {
    if value.is_finite() {
        return Ok(());
    }
    Err(CoreError::Config(format!("the {what} is not a number")))
}

fn visibility_mask(stack: &ExplodedStack, visible_layers: &[(u16, u16)]) -> [u32; 4] {
    if visible_layers.is_empty() {
        return [u32::MAX; 4];
    }
    let mut mask = [0; 4];
    for (index, layer) in stack.drawn.iter().enumerate() {
        let layer = &stack.stack.layers[*layer];
        if visible_layers.contains(&(layer.gds_layer, layer.gds_datatype)) {
            mask[index / 32] |= 1 << (index % 32);
        }
    }
    mask
}

/// What a camera needs to know to show a region from some direction.
#[derive(Debug, Clone, Copy)]
pub struct FitView3d {
    pub yaw_deg: f64,
    pub pitch_deg: f64,
    pub fov_deg: f64,
    pub projection: Projection3d,
    pub size_px: [u32; 2],
    pub z_scale: f64,
    pub explode_factor: f64,
}

impl LayoutDocument {
    /// A camera that has all of a region, or of the layout, on the screen.
    pub fn fit_camera_3d(
        &self,
        roi_bounds_um: Option<[f64; 4]>,
        view: &FitView3d,
    ) -> Result<Camera3d> {
        validate_frame_size(view.size_px[0], view.size_px[1])?;
        let roi = self.region_of_interest(roi_bounds_um)?;
        let z_scale = view.z_scale.clamp(1.0, 30.0);
        let height = ExplodedStack::new(self.stack(), view.explode_factor).height_um();
        let target = [
            (roi[0] + roi[2]) / 2.0,
            (roi[1] + roi[3]) / 2.0,
            height / 2.0,
        ];
        let mut camera = camera3d::normalized(&Camera3d {
            target_um: target,
            yaw_deg: view.yaw_deg,
            pitch_deg: view.pitch_deg,
            distance_um: 1.0,
            fov_deg: view.fov_deg,
            projection: view.projection,
        })?;
        let extent = extent(roi, [0.0; 2], [SUBSTRATE_BOTTOM_UM, height], z_scale);
        let target = [target[0], target[1], target[2] * z_scale];
        camera.distance_um = camera3d::distance_to_fit(&camera, target, &extent, view.size_px);
        if !camera.distance_um.is_finite() {
            return Err(CoreError::Config("the view is not possible".into()));
        }
        Ok(camera)
    }
}

#[cfg(test)]
pub(crate) mod tests;
