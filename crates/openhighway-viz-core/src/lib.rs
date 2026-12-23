//! Invariant #3: Renderer-independent visualization IR (`ViewportScene`) for GDSII layouts & waveforms.
//!
//! Large GDSII files are parsed, spatially indexed (R-Tree / hierarchical grid), and LOD-culled
//! in Rust here — independent of whether the final pixels are drawn by `wgpu` (dGPU/iGPU) or `rayon` (CPU).

use openhighway_core::{OverlayMarker, ViewportRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Axis-aligned rectangle primitive in micrometers (covers >95% of Manhattan IC layout geometry).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct LayoutRect {
    pub layer: u16,
    pub datatype: u16,
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// In-memory indexed layout document.
/// TODO(Claude): Add streaming binary GDSII/OASIS parser + hierarchical R-Tree spatial index.
#[derive(Debug, Clone)]
pub struct LayoutDocument {
    pub id: String,
    pub top_cell: String,
    pub bounds_um: [f64; 4],
    pub rects: Vec<LayoutRect>,
    pub overlays: Vec<OverlayMarker>,
}

/// Compact, camera-culled, LOD-filtered render scene handed to any `RenderBackend` (GPU or CPU).
#[derive(Debug, Clone)]
pub struct ViewportScene {
    pub width_px: u32,
    pub height_px: u32,
    pub world_bounds_um: [f64; 4],
    pub visible_rects: Vec<(LayoutRect, RgbaColor)>,
    pub overlays: Vec<OverlayMarker>,
    pub culled_count: usize,
}

impl LayoutDocument {
    /// Generates a lightweight synthetic chip layout (macros, power rails, metal routing)
    /// for end-to-end renderer & UI testing without requiring an external GDSII file.
    pub fn synthetic_demo() -> Self {
        let mut rects = Vec::new();

        // Die boundary (layer 235/4)
        rects.push(LayoutRect {
            layer: 235,
            datatype: 4,
            min_x: 0.0,
            min_y: 0.0,
            max_x: 200.0,
            max_y: 200.0,
        });

        // Two SRAM macro blocks (layer 68/20)
        rects.push(LayoutRect {
            layer: 68,
            datatype: 20,
            min_x: 15.0,
            min_y: 120.0,
            max_x: 85.0,
            max_y: 185.0,
        });
        rects.push(LayoutRect {
            layer: 68,
            datatype: 20,
            min_x: 115.0,
            min_y: 120.0,
            max_x: 185.0,
            max_y: 185.0,
        });

        // Standard-cell rows (metal1 layer 68/20) & metal2/metal3 routing stripes
        for row in 0..16 {
            let y = 12.0 + row as f64 * 6.0;
            for col in 0..24 {
                let x = 12.0 + col as f64 * 7.4;
                rects.push(LayoutRect {
                    layer: 68,
                    datatype: 20,
                    min_x: x,
                    min_y: y,
                    max_x: x + 5.8,
                    max_y: y + 4.2,
                });
            }
        }
        for i in 0..20 {
            let x = 10.0 + i as f64 * 9.5;
            rects.push(LayoutRect {
                layer: 69,
                datatype: 20,
                min_x: x,
                min_y: 8.0,
                max_x: x + 1.2,
                max_y: 192.0,
            });
        }
        for i in 0..14 {
            let y = 14.0 + i as f64 * 13.0;
            rects.push(LayoutRect {
                layer: 70,
                datatype: 20,
                min_x: 8.0,
                min_y: y,
                max_x: 192.0,
                max_y: y + 1.6,
            });
        }

        Self {
            id: "demo_soc".into(),
            top_cell: "picorv32_demo".into(),
            bounds_um: [0.0, 0.0, 200.0, 200.0],
            rects,
            overlays: vec![],
        }
    }

    /// Frustum-culls and LOD-filters geometry for the requested viewport.
    pub fn extract_scene(&self, req: &ViewportRequest) -> ViewportScene {
        let [vx0, vy0, vx1, vy1] = req.world_bounds_um;
        let visible_set: HashSet<(u16, u16)> = req.visible_layers.iter().copied().collect();
        let px_width_um = ((vx1 - vx0).abs() / req.width_px.max(1) as f64).max(1e-9);
        let px_height_um = ((vy1 - vy0).abs() / req.height_px.max(1) as f64).max(1e-9);
        // Sub-pixel LOD threshold: skip shapes smaller than 0.35 px when zoomed far out.
        let min_w = px_width_um * 0.35;
        let min_h = px_height_um * 0.35;

        let mut visible_rects = Vec::new();
        let mut culled_count = 0usize;

        for r in &self.rects {
            if !visible_set.is_empty() && !visible_set.contains(&(r.layer, r.datatype)) {
                culled_count += 1;
                continue;
            }
            if r.max_x < vx0 || r.min_x > vx1 || r.max_y < vy0 || r.min_y > vy1 {
                culled_count += 1;
                continue;
            }
            if (r.max_x - r.min_x) < min_w && (r.max_y - r.min_y) < min_h {
                culled_count += 1;
                continue;
            }
            visible_rects.push((*r, default_layer_color(r.layer)));
        }

        let overlays = if req.show_overlays {
            self.overlays.clone()
        } else {
            vec![]
        };

        ViewportScene {
            width_px: req.width_px,
            height_px: req.height_px,
            world_bounds_um: req.world_bounds_um,
            visible_rects,
            overlays,
            culled_count,
        }
    }
}

pub fn default_layer_color(layer: u16) -> RgbaColor {
    match layer {
        68 => RgbaColor { r: 72, g: 149, b: 239, a: 210 },  // met1 blue
        69 => RgbaColor { r: 230, g: 97, b: 142, a: 200 },  // met2 magenta
        70 => RgbaColor { r: 82, g: 214, b: 158, a: 195 },  // met3 emerald
        71 => RgbaColor { r: 244, g: 185, b: 66, a: 195 },  // met4 amber
        235 => RgbaColor { r: 160, g: 170, b: 185, a: 90 }, // prBoundary
        _ => RgbaColor { r: 175, g: 130, b: 245, a: 180 },
    }
}
