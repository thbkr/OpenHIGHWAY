//! `RenderBackend` trait + multi-threaded `CpuTileBackend` (`rayon`) + `WgpuBackend` hook.
//!
//! Outputs compact RGBA8 framebuffers (`width * height * 4` bytes) that stream directly
//! to the UI canvas over Tauri binary IPC or Axum HTTP binary endpoints — keeping UI memory
//! and frame latency constant even for multi-gigabyte GDSII layouts.

use openhighway_core::{ComputeDeviceClass, HardwareProfile, Result};
use openhighway_viz_core::ViewportScene;
use rayon::prelude::*;

/// Rendered RGBA8 frame ready for zero-JSON binary transfer to the UI canvas.
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width_px: u32,
    pub height_px: u32,
    /// Tightly packed RGBA8 bytes (`width_px * height_px * 4`).
    pub rgba: Vec<u8>,
    pub backend_name: &'static str,
    pub rendered_primitives: usize,
}

pub trait RenderBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame>;
}

/// Selects the optimal render backend automatically from the probed `HardwareProfile`.
pub fn select_render_backend(profile: &HardwareProfile) -> Box<dyn RenderBackend> {
    match profile.device_class {
        ComputeDeviceClass::DiscreteGpu | ComputeDeviceClass::IntegratedGpu => {
            #[cfg(feature = "gpu")]
            {
                if let Ok(gpu) = WgpuBackend::try_new() {
                    return Box::new(gpu);
                }
            }
            Box::new(CpuTileBackend)
        }
        ComputeDeviceClass::CpuFallback => Box::new(CpuTileBackend),
    }
}

/// Multi-threaded CPU scanline/tile rasterizer powered by `rayon`.
/// Guarantees OpenHIGHWAY always renders layouts cleanly even on headless VMs or old GPU drivers.
pub struct CpuTileBackend;

impl RenderBackend for CpuTileBackend {
    fn name(&self) -> &'static str {
        "rayon-cpu"
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        let w = scene.width_px as usize;
        let h = scene.height_px as usize;
        let [vx0, vy0, vx1, vy1] = scene.world_bounds_um;
        let world_w = (vx1 - vx0).max(1e-9);
        let world_h = (vy1 - vy0).max(1e-9);

        // Pre-project rectangles into screen-space pixel bounds once.
        let projected: Vec<([usize; 4], [u8; 4])> = scene
            .visible_rects
            .iter()
            .filter_map(|(r, c)| {
                let x0 = (((r.min_x - vx0) / world_w) * w as f64).floor().max(0.0) as usize;
                let x1 = (((r.max_x - vx0) / world_w) * w as f64).ceil().min(w as f64) as usize;
                // Flip Y so +Y is up in layout coordinates.
                let y0 = (((vy1 - r.max_y) / world_h) * h as f64).floor().max(0.0) as usize;
                let y1 = (((vy1 - r.min_y) / world_h) * h as f64).ceil().min(h as f64) as usize;
                if x0 < x1 && y0 < y1 {
                    Some(([x0, y0, x1, y1], [c.r, c.g, c.b, c.a]))
                } else {
                    None
                }
            })
            .collect();

        // Dark background (#0B1020) rasterized row-by-row in parallel across CPU cores.
        let mut rgba = vec![0u8; w * h * 4];
        rgba.par_chunks_exact_mut(w * 4)
            .enumerate()
            .for_each(|(y, row)| {
                for px in row.chunks_exact_mut(4) {
                    px[0] = 11;
                    px[1] = 16;
                    px[2] = 32;
                    px[3] = 255;
                }
                for &([x0, y0, x1, y1], color) in &projected {
                    if y >= y0 && y < y1 {
                        let alpha = color[3] as u16;
                        let inv_a = 255 - alpha;
                        for x in x0..x1 {
                            let idx = x * 4;
                            row[idx] = ((color[0] as u16 * alpha + row[idx] as u16 * inv_a) / 255) as u8;
                            row[idx + 1] =
                                ((color[1] as u16 * alpha + row[idx + 1] as u16 * inv_a) / 255) as u8;
                            row[idx + 2] =
                                ((color[2] as u16 * alpha + row[idx + 2] as u16 * inv_a) / 255) as u8;
                            row[idx + 3] = 255;
                        }
                    }
                }
            });

        Ok(RenderedFrame {
            width_px: scene.width_px,
            height_px: scene.height_px,
            rgba,
            backend_name: self.name(),
            rendered_primitives: projected.len(),
        })
    }
}

/// GPU-accelerated instanced layout renderer (`wgpu`: Metal / Vulkan / DX12).
/// TODO(Claude): Implement headless offscreen render target + instanced rectangle WGSL pipeline
/// with persistent GPU vertex buffers keyed by `LayoutDocument::id`.
#[cfg(feature = "gpu")]
pub struct WgpuBackend;

#[cfg(feature = "gpu")]
impl WgpuBackend {
    pub fn try_new() -> Result<Self> {
        Ok(Self)
    }
}

#[cfg(feature = "gpu")]
impl RenderBackend for WgpuBackend {
    fn name(&self) -> &'static str {
        "wgpu-gpu"
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        // Fallback delegate until Claude completes the WGSL instanced render pass.
        CpuTileBackend.render(scene)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::ViewportRequest;
    use openhighway_viz_core::LayoutDocument;

    #[test]
    fn cpu_tile_backend_renders_demo_layout() {
        let doc = LayoutDocument::synthetic_demo();
        let req = ViewportRequest {
            document_id: doc.id.clone(),
            width_px: 320,
            height_px: 240,
            world_bounds_um: doc.bounds_um,
            visible_layers: vec![],
            show_overlays: true,
        };
        let scene = doc.extract_scene(&req);
        let frame = CpuTileBackend.render(&scene).unwrap();
        assert_eq!(frame.rgba.len(), 320 * 240 * 4);
        assert!(frame.rendered_primitives > 100);
    }
}
