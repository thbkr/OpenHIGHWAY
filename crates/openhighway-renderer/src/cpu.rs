use openhighway_core::Result;
use openhighway_viz_core::{SceneRect, ScreenTransform, Viewport3dScene, ViewportScene};
use rayon::prelude::*;

use crate::{BACKGROUND, RenderBackend, RenderedFrame, cpu3d};

/// Rows rendered by one task.
const BAND_ROWS: usize = 16;

/// Multi-threaded CPU scanline/tile rasterizer powered by `rayon`.
/// Guarantees OpenHIGHWAY always renders layouts cleanly even on headless VMs or old GPU drivers.
pub struct CpuTileBackend;

/// Pixels `x0..x1` x `y0..y1`.
#[derive(Clone, Copy)]
struct PixelRect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    color: [u8; 4],
}

/// Does the same as the vertex shader of `WgpuBackend`, in the same precision.
fn project(rect: &SceneRect, t: &ScreenTransform, [w, h]: [u32; 2]) -> Option<PixelRect> {
    let axis = |i: usize, size: u32| {
        let at = |v: f32| v * t.scale[i] as f32 + t.offset[i] as f32;
        let (a, b) = (at(rect.bounds[i]), at(rect.bounds[i + 2]));
        // Casts saturate, which clips at zero.
        let (low, high) = (a.min(b).floor() as u32, a.max(b).ceil() as u32);
        (low, high.min(size))
    };
    let ((x0, x1), (y0, y1)) = (axis(0, w), axis(1, h));
    (x0 < x1 && y0 < y1).then_some(PixelRect {
        x0,
        y0,
        x1,
        y1,
        color: rect.color,
    })
}

fn blend(dst: &mut [u8], color: [u8; 4]) {
    let alpha = u32::from(color[3]);
    for (d, c) in dst.iter_mut().zip(&color[..3]) {
        *d = ((u32::from(*c) * alpha + u32::from(*d) * (255 - alpha) + 127) / 255) as u8;
    }
}

impl RenderBackend for CpuTileBackend {
    fn name(&self) -> &'static str {
        "rayon-cpu"
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        let size = [scene.width_px, scene.height_px];
        let geometry = scene.geometry_transform();
        let pixels = ScreenTransform {
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
        };
        // `collect` keeps the painting order.
        let mut rects: Vec<PixelRect> = scene
            .geometry
            .rects
            .par_iter()
            .filter_map(|r| project(r, &geometry, size))
            .collect();
        rects.extend(
            scene
                .overlay_rects
                .iter()
                .filter_map(|r| project(r, &pixels, size)),
        );

        let [width, height] = size.map(|s| s as usize);
        let mut bands: Vec<Vec<u32>> = vec![Vec::new(); height.div_ceil(BAND_ROWS)];
        for (i, rect) in rects.iter().enumerate() {
            let last = (rect.y1 as usize - 1) / BAND_ROWS;
            for band in &mut bands[rect.y0 as usize / BAND_ROWS..=last] {
                band.push(i as u32);
            }
        }

        let [r, g, b] = BACKGROUND;
        let mut rgba = [r, g, b, 255].repeat(width * height);
        let row_bytes = width * 4;
        rgba.par_chunks_mut(row_bytes * BAND_ROWS)
            .zip(&bands)
            .enumerate()
            .for_each(|(index, (band, visible))| {
                let top = index * BAND_ROWS;
                let rows = band.len() / row_bytes;
                for rect in visible.iter().map(|i| &rects[*i as usize]) {
                    let y0 = (rect.y0 as usize).max(top) - top;
                    let y1 = (rect.y1 as usize - top).min(rows);
                    for row in band.chunks_exact_mut(row_bytes).take(y1).skip(y0) {
                        let span = &mut row[rect.x0 as usize * 4..rect.x1 as usize * 4];
                        for pixel in span.chunks_exact_mut(4) {
                            blend(pixel, rect.color);
                        }
                    }
                }
            });

        Ok(RenderedFrame {
            width_px: scene.width_px,
            height_px: scene.height_px,
            rgba,
            backend_name: self.name(),
            rendered_primitives: rects.len(),
        })
    }

    fn prefers_interactive_lod(&self) -> bool {
        true
    }

    fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame> {
        Ok(RenderedFrame {
            width_px: scene.width_px,
            height_px: scene.height_px,
            rgba: cpu3d::render(scene),
            backend_name: self.name(),
            rendered_primitives: scene.primitives(),
        })
    }
}
