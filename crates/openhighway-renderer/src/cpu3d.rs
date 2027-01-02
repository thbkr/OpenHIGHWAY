//! The three-dimensional view on the CPU: a rasterizer with a depth buffer, in horizontal bands.
//!
//! It draws the same picture as `gpu3d.rs`, in the same order, with the formulas of `boxes3d.wgsl`. Both
//! have to be changed together.

use openhighway_viz_core::{
    BIT_HEATMAP, BIT_OVERLAY, SceneBox3d, View3d, Viewport3dScene, VisibleBox3d,
};
use rayon::prelude::*;

use crate::BACKGROUND;

/// Rows rendered by one task.
const BAND_ROWS: usize = 16;
/// No face has been drawn at a pixel.
const EMPTY: u32 = u32::MAX;

/// Width of the darker edges of the boxes, in micrometers on the screen.
pub(crate) fn bevel_um(scene: &Viewport3dScene) -> f32 {
    let [x0, y0, x1, y1] = scene.roi_bounds_um;
    ((x1 - x0).max(y1 - y0) * 0.003) as f32
}

/// The fragment shader for a box.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pass {
    Opaque,
    Translucent,
    Xray,
}

/// A box on the screen, in the order in which the boxes are drawn.
struct Item<'a> {
    source: &'a SceneBox3d,
    pass: Pass,
    /// Rows that it may cover.
    rows: [u32; 2],
}

type Vec3 = [f32; 3];

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn light(normal: Vec3) -> Vec3 {
    const KEY_LIGHT: Vec3 = [0.4187, -0.2991, 0.8574];
    const FILL_LIGHT: Vec3 = [-0.7318, 0.5750, 0.3659];
    let sky = normal[2] * 0.5 + 0.5;
    let key = dot(normal, KEY_LIGHT).max(0.0);
    let fill = dot(normal, FILL_LIGHT).max(0.0);
    let ground = [0.30, 0.30, 0.36];
    let above = [0.50, 0.53, 0.60];
    let (warm, cool) = ([0.62, 0.60, 0.56], [0.20, 0.24, 0.32]);
    [0, 1, 2].map(|i| mix(ground[i], above[i], sky) + key * warm[i] + fill * cool[i])
}

/// One at the edges of a face, and zero from `width` on.
fn edge(distance: f32, start: f32, width: f32) -> f32 {
    1.0 - smoothstep(start * width, width, distance)
}

/// What is the same for the whole frame.
struct Shading {
    bevel: f32,
    height: f32,
}

/// A side of a box that faces the viewer.
#[derive(Clone, Copy)]
struct Face {
    low: Vec3,
    high: Vec3,
    axis: usize,
    is_upper: bool,
    is_cut: bool,
    flags: u32,
    color: [f32; 4],
    /// Of a surface that reflects everything.
    light: Vec3,
    normal_z: f32,
}

impl Face {
    /// Faces are numbered as in the shader: `-x`, `+x`, `-y`, `+y`, `-z` and `+z`.
    fn new(source: &SceneBox3d, visible: &VisibleBox3d, number: usize) -> Self {
        let (axis, is_upper) = (number / 2, number % 2 == 1);
        let mut normal = [0.0; 3];
        normal[axis] = if is_upper { 1.0 } else { -1.0 };
        Self {
            low: visible.min,
            high: visible.max,
            axis,
            is_upper,
            is_cut: visible.cut_faces >> number & 1 != 0,
            flags: source.flags,
            color: source.color.map(|v| f32::from(v) / 255.0),
            light: light(normal),
            normal_z: normal[2],
        }
    }

    fn position(&self) -> f64 {
        let ends = if self.is_upper { &self.high } else { &self.low };
        ends[self.axis].into()
    }

    /// The fragment shader, for a point of the face.
    fn surface(&self, p: Vec3, shading: &Shading) -> [f32; 4] {
        let Self { low, high, .. } = self;
        let (u, v) = ((self.axis + 1) % 3, (self.axis + 2) % 3);
        let inner = |i: usize| (p[i] - low[i]).min(high[i] - p[i]).max(0.0);
        let distance = inner(u).min(inner(v));
        let shorter = (high[u] - low[u]).min(high[v] - low[v]);
        let [r, g, b, alpha] = self.color;
        let base = [r, g, b];

        if self.flags & BIT_OVERLAY != 0 {
            let rim = edge(distance, 0.5, (0.12 * shorter).min(3.0 * shading.bevel));
            let shade = 0.92 + 0.08 * self.normal_z;
            let [r, g, b] = base.map(|c| mix(c * shade, 1.0, 0.45 * rim));
            return [r, g, b, mix(alpha, 1.0, 0.9 * rim)];
        }
        if self.flags & BIT_HEATMAP != 0 {
            let [r, g, b] = base.map(|c| c * (0.9 + 0.1 * self.normal_z));
            return [r, g, b, alpha];
        }
        let height = (p[2] / shading.height).clamp(0.0, 1.0);
        let edges = edge(distance, 0.0, (0.10 * shorter).min(shading.bevel));
        let shade = mix(0.80, 1.06, height) * (1.0 - 0.28 * edges);
        let mut color = [0, 1, 2].map(|i| base[i] * self.light[i] * shade);
        if self.is_cut {
            let rim = edge(distance, 0.6, (0.20 * shorter).min(2.0 * shading.bevel));
            let glow = [1.0, 0.97, 0.82];
            color = [0, 1, 2].map(|i| mix(color[i] * 1.12 + 0.06, glow[i], 0.8 * rim));
        }
        let [r, g, b] = color;
        [r, g, b, alpha]
    }

    fn color(&self, pass: Pass, p: Vec3, shading: &Shading) -> [f32; 4] {
        let [r, g, b, alpha] = self.surface(p, shading);
        match pass {
            Pass::Opaque => [r, g, b, 1.0],
            Pass::Translucent => [r, g, b, alpha],
            Pass::Xray => {
                let gray = dot([r, g, b], [0.299, 0.587, 0.114]);
                let [r, g, b] = [0.46, 0.54, 0.66].map(|slate| mix(slate, gray, 0.45));
                [r, g, b, 0.16]
            }
        }
    }
}

/// Writes a color as a GPU does to a target with eight bits.
fn blend(pixel: &mut [u8], [r, g, b, alpha]: [f32; 4]) {
    for (value, color) in pixel.iter_mut().zip([r, g, b]) {
        let below = f32::from(*value) / 255.0;
        let mixed = color.clamp(0.0, 1.0) * alpha + below * (1.0 - alpha);
        *value = (mixed * 255.0 + 0.5) as u8;
    }
}

/// A convex polygon on the screen.
#[derive(Default)]
struct Polygon {
    corners: [[f64; 2]; 5],
    count: usize,
}

impl Polygon {
    fn push(&mut self, corner: [f64; 2]) {
        self.corners[self.count] = corner;
        self.count += 1;
    }

    fn corners(&self) -> &[[f64; 2]] {
        &self.corners[..self.count]
    }

    /// Columns or rows with their centers inside of a range.
    fn pixels(low: f64, high: f64, limit: usize) -> std::ops::Range<usize> {
        // Casts saturate, which clips at zero.
        let first = (low - 0.5).ceil() as usize;
        let end = (high - 0.5).ceil() as usize;
        first..end.min(limit)
    }

    fn rows(&self, height: usize) -> std::ops::Range<usize> {
        let ys = self.corners().iter().map(|corner| corner[1]);
        let low = ys.clone().fold(f64::INFINITY, f64::min);
        Self::pixels(low, ys.fold(f64::NEG_INFINITY, f64::max), height)
    }

    fn columns(&self, row: usize, width: usize) -> std::ops::Range<usize> {
        let y = row as f64 + 0.5;
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        let corners = self.corners();
        let mut previous = corners[corners.len() - 1];
        for &corner in corners {
            let ([x0, y0], [x1, y1]) = (previous, corner);
            if (y0 <= y) != (y1 <= y) {
                let x = x0 + (x1 - x0) * ((y - y0) / (y1 - y0));
                low = low.min(x);
                high = high.max(x);
            }
            previous = corner;
        }
        Self::pixels(low, high, width)
    }
}

/// Rays through the pixels of a row. They change by the same step from one pixel to the next.
struct RowRays {
    origin: [f64; 3],
    direction: [f64; 3],
    origin_step: [f64; 3],
    direction_step: [f64; 3],
}

impl RowRays {
    fn new(view: &View3d, row: usize) -> Self {
        let y = row as f64 + 0.5;
        let (first, second) = (view.ray(0.5, y), view.ray(1.5, y));
        let step = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| b[i] - a[i]);
        Self {
            origin: first.origin,
            direction: first.direction,
            origin_step: step(first.origin, second.origin),
            direction_step: step(first.direction, second.direction),
        }
    }

    fn component(&self, axis: usize, column: f64) -> [f64; 2] {
        [
            self.origin[axis] + self.origin_step[axis] * column,
            self.direction[axis] + self.direction_step[axis] * column,
        ]
    }

    /// Distance from the viewer where the ray of a column meets a face.
    fn depth(&self, axis: usize, position: f64, column: usize) -> f64 {
        let [origin, direction] = self.component(axis, column as f64);
        (position - origin) / direction
    }

    fn point(&self, depth: f64, column: usize) -> Vec3 {
        [0, 1, 2].map(|axis| {
            let [origin, direction] = self.component(axis, column as f64);
            (origin + direction * depth) as f32
        })
    }
}

struct Renderer<'a> {
    scene: &'a Viewport3dScene,
    view: View3d,
    shading: Shading,
    near: f64,
}

impl Renderer<'_> {
    /// Corners of a box in the coordinates of the camera, with bits for the upper ends.
    fn corners(&self, visible: &VisibleBox3d) -> [[f64; 3]; 8] {
        std::array::from_fn(|i| {
            self.view.to_camera([0, 1, 2].map(|axis| {
                let ends = match i >> axis & 1 {
                    0 => &visible.min,
                    _ => &visible.max,
                };
                ends[axis].into()
            }))
        })
    }

    fn item<'b>(&self, source: &'b SceneBox3d, pass: Pass) -> Option<Item<'b>> {
        let corners = self.corners(&self.scene.visible_box(source)?);
        let [width, height] = [self.scene.width_px, self.scene.height_px].map(f64::from);
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        if corners.iter().all(|corner| corner[2] < self.near) {
            return None;
        } else if corners.iter().any(|corner| corner[2] < self.near) {
            // Close to the viewer, where it may be anywhere on the screen.
            (low, high) = ([0.0; 2], [width, height]);
        } else {
            for pixel in corners.map(|corner| self.view.to_pixel(corner)) {
                for axis in 0..2 {
                    low[axis] = low[axis].min(pixel[axis]);
                    high[axis] = high[axis].max(pixel[axis]);
                }
            }
        }
        let columns = Polygon::pixels(low[0], high[0], self.scene.width_px as usize);
        let rows = Polygon::pixels(low[1], high[1], self.scene.height_px as usize);
        (!columns.is_empty() && !rows.is_empty()).then_some(Item {
            source,
            pass,
            rows: [rows.start as u32, rows.end as u32],
        })
    }

    fn collect<'b>(&self, boxes: &'b [SceneBox3d], pass: Pass) -> Vec<Item<'b>> {
        let boxes = boxes.par_iter();
        boxes.filter_map(|b| self.item(b, pass)).collect()
    }

    /// Everything that is on the screen, in the order in which the GPU draws it.
    fn items(&self) -> Vec<Item<'_>> {
        let scene = self.scene;
        let geometry = &scene.geometry;
        let collect = |boxes, pass| self.collect(boxes, pass);
        let mut items = collect(scene.substrate_box.as_slice(), Pass::Opaque);
        items.extend(collect(&scene.heatmap_boxes, Pass::Opaque));
        items.extend(collect(&geometry.via_boxes, Pass::Opaque));
        if scene.dim_non_vias {
            items.extend(collect(&geometry.translucent_boxes, Pass::Translucent));
            items.extend(collect(&geometry.solid_boxes, Pass::Xray));
        } else {
            items.extend(collect(&geometry.solid_boxes, Pass::Opaque));
            items.extend(collect(&geometry.translucent_boxes, Pass::Translucent));
        }
        items.extend(collect(&scene.overlay_boxes, Pass::Translucent));
        items
    }

    /// The outline of a face, without what is too close to the viewer.
    fn outline(&self, corners: &[[f64; 3]; 8], axis: usize, is_upper: bool) -> Polygon {
        let (u, v) = (1 << ((axis + 1) % 3), 1 << ((axis + 2) % 3));
        let base = usize::from(is_upper) << axis;
        let quad = [base, base | u, base | u | v, base | v].map(|i| corners[i]);
        let mut polygon = Polygon::default();
        let mut previous = quad[3];
        for corner in quad {
            let is_inside = corner[2] >= self.near;
            if is_inside != (previous[2] >= self.near) {
                let share = (self.near - previous[2]) / (corner[2] - previous[2]);
                let at = |i: usize| previous[i] + (corner[i] - previous[i]) * share;
                polygon.push(self.view.to_pixel([at(0), at(1), self.near]));
            }
            if is_inside {
                polygon.push(self.view.to_pixel(corner));
            }
            previous = corner;
        }
        polygon
    }

    /// Faces of a box that the viewer sees, with their numbers.
    fn faces(
        &self,
        source: &SceneBox3d,
        visible: &VisibleBox3d,
    ) -> impl Iterator<Item = (usize, Face)> {
        (0..6).filter_map(|number| {
            let face = Face::new(source, visible, number);
            let is_front = self
                .view
                .sees_face(face.axis, face.position(), face.is_upper);
            is_front.then_some((number, face))
        })
    }

    /// Draws a part of the picture that starts at the row `top`.
    fn draw_band(&self, rgba: &mut [u8], top: usize, items: &[Item], visible: &[u32]) {
        let width = self.scene.width_px as usize;
        let height = rgba.len() / 4 / width;
        let rays: Vec<RowRays> = (top..top + height)
            .map(|row| RowRays::new(&self.view, row))
            .collect();
        let mut depths = vec![f32::INFINITY; width * height];
        // What can be seen of the opaque boxes, as the item and the number of the face. Only that gets a
        // color.
        let mut front = vec![EMPTY; width * height];
        let opaque = visible.partition_point(|i| items[*i as usize].pass == Pass::Opaque);
        // Translucent boxes may come before others, but never before an opaque one.
        let (opaque, translucent) = visible.split_at(opaque);

        for &index in opaque {
            let source = items[index as usize].source;
            self.scan(source, top..top + height, |number, face, row, columns| {
                let start = (row - top) * width;
                let position = face.position();
                let (depths, front) = (&mut depths[start..], &mut front[start..]);
                for column in columns {
                    let depth = rays[row - top].depth(face.axis, position, column) as f32;
                    if depth < depths[column] {
                        depths[column] = depth;
                        front[column] = index << 3 | number as u32;
                    }
                }
            });
        }

        let mut last: Option<(u32, Face)> = None;
        for (i, (pixel, id)) in rgba.chunks_exact_mut(4).zip(&front).enumerate() {
            if *id == EMPTY {
                continue;
            }
            let (row, column) = (i / width, i % width);
            let face = match last {
                Some((known, face)) if known == *id => face,
                _ => {
                    let source = items[(*id >> 3) as usize].source;
                    let Some(visible) = self.scene.visible_box(source) else {
                        continue;
                    };
                    let face = Face::new(source, &visible, (*id & 7) as usize);
                    last = Some((*id, face));
                    face
                }
            };
            let point = rays[row].point(depths[i].into(), column);
            blend(pixel, face.color(Pass::Opaque, point, &self.shading));
        }

        for &index in translucent {
            let Item { source, pass, .. } = &items[index as usize];
            self.scan(source, top..top + height, |_, face, row, columns| {
                let start = (row - top) * width;
                let position = face.position();
                for column in columns {
                    let i = start + column;
                    let depth = rays[row - top].depth(face.axis, position, column);
                    if (depth as f32) < depths[i] {
                        let point = rays[row - top].point(depth, column);
                        let color = face.color(*pass, point, &self.shading);
                        blend(&mut rgba[i * 4..i * 4 + 3], color);
                    }
                }
            });
        }
    }

    /// Finds the pixels of a box in some rows, face by face.
    fn scan(
        &self,
        source: &SceneBox3d,
        rows: std::ops::Range<usize>,
        mut draw: impl FnMut(usize, &Face, usize, std::ops::Range<usize>),
    ) {
        let Some(visible) = self.scene.visible_box(source) else {
            return;
        };
        let corners = self.corners(&visible);
        for (number, face) in self.faces(source, &visible) {
            let outline = self.outline(&corners, face.axis, face.is_upper);
            if outline.count < 3 {
                continue;
            }
            let covered = outline.rows(rows.end);
            for row in covered.start.max(rows.start)..covered.end {
                let columns = outline.columns(row, self.scene.width_px as usize);
                if !columns.is_empty() {
                    draw(number, &face, row, columns);
                }
            }
        }
    }
}

/// The pixels of a frame.
pub(crate) fn render(scene: &Viewport3dScene) -> Vec<u8> {
    let view = scene.view();
    let renderer = Renderer {
        scene,
        near: view.depth_range()[0],
        view,
        shading: Shading {
            bevel: bevel_um(scene),
            height: scene.max_exploded_z_um * scene.z_scale,
        },
    };
    let [width, height] = [scene.width_px as usize, scene.height_px as usize];
    let items = renderer.items();
    let mut bands: Vec<Vec<u32>> = vec![Vec::new(); height.div_ceil(BAND_ROWS)];
    for (i, item) in items.iter().enumerate() {
        let [first, end] = item.rows.map(|row| row as usize);
        for band in &mut bands[first / BAND_ROWS..=(end - 1) / BAND_ROWS] {
            band.push(i as u32);
        }
    }

    let [r, g, b] = BACKGROUND;
    let mut rgba = [r, g, b, 255].repeat(width * height);
    rgba.par_chunks_mut(width * 4 * BAND_ROWS)
        .zip(&bands)
        .enumerate()
        .for_each(|(i, (band, visible))| renderer.draw_band(band, i * BAND_ROWS, &items, visible));
    rgba
}
