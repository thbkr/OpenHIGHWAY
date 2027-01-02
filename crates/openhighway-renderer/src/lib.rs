//! `RenderBackend` trait + multi-threaded `CpuTileBackend` (`rayon`) + `WgpuBackend` (`gpu` feature).
//!
//! Outputs compact RGBA8 framebuffers (`width * height * 4` bytes) that stream directly
//! to the UI canvas over Tauri binary IPC or Axum HTTP binary endpoints — keeping UI memory
//! and frame latency constant even for multi-gigabyte GDSII layouts.

use openhighway_core::{
    ComputeDeviceClass, HardwareProfile, Result, SaveLayout3dPngRequest, SaveLayout3dPngResponse,
    Viewport3dRequest,
};
use openhighway_viz_core::{
    LayoutDocument, MAX_3D_BOXES, MAX_3D_BOXES_INTERACTIVE_CPU, Viewport3dScene, ViewportScene,
};
use openhighway_workspace::export_file;

mod cpu;
mod cpu3d;
#[cfg(feature = "gpu")]
mod fallback;
#[cfg(feature = "gpu")]
mod gpu;
#[cfg(feature = "gpu")]
mod gpu3d;
mod picture;

pub use cpu::CpuTileBackend;
#[cfg(feature = "gpu")]
pub use gpu::{AdapterPolicy, WgpuBackend};
pub use picture::encode_png;

/// Dark background (#0B1020).
const BACKGROUND: [u8; 3] = [11, 16, 32];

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

    /// Whether it needs scenes with less detail to keep up while the user moves a three-dimensional view.
    fn prefers_interactive_lod(&self) -> bool {
        false
    }

    fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame>;
}

/// Draws a three-dimensional view of a layout, with as much detail as the backend can handle in the situation.
pub fn render_layout_3d(
    backend: &dyn RenderBackend,
    document: &LayoutDocument,
    request: &Viewport3dRequest,
) -> Result<RenderedFrame> {
    let max_boxes = match request.interactive && backend.prefers_interactive_lod() {
        true => MAX_3D_BOXES_INTERACTIVE_CPU,
        false => MAX_3D_BOXES,
    };
    backend.render_3d(&document.extract_scene_3d(request, max_boxes)?)
}

/// Draws a three-dimensional view of a layout in full detail into a PNG file, anywhere on this computer. A
/// file that is there is replaced in one step, or stays as it is if that fails.
pub fn save_layout_3d_png(
    backend: &dyn RenderBackend,
    document: &LayoutDocument,
    request: &SaveLayout3dPngRequest,
) -> Result<SaveLayout3dPngResponse> {
    let viewport = Viewport3dRequest {
        interactive: false,
        ..request.viewport.clone()
    };
    let frame = render_layout_3d(backend, document, &viewport)?;
    let picture = encode_png(&frame)?;
    export_file(&request.output_path, &picture)?;
    Ok(SaveLayout3dPngResponse {
        output_path: request.output_path.clone(),
        width_px: frame.width_px,
        height_px: frame.height_px,
        bytes_written: picture.len() as u64,
        backend_name: frame.backend_name.into(),
        rendered_primitives: frame.rendered_primitives,
    })
}

/// Selects the optimal render backend automatically from the probed `HardwareProfile`.
///
/// The CPU takes over if the GPU cannot be initialized, and also later if it stops working.
pub fn select_render_backend(profile: &HardwareProfile) -> Box<dyn RenderBackend> {
    match profile.device_class {
        ComputeDeviceClass::DiscreteGpu | ComputeDeviceClass::IntegratedGpu => {
            #[cfg(feature = "gpu")]
            {
                let cache_bytes = profile.recommended_tile_cache_mib << 20;
                if let Ok(gpu) = WgpuBackend::try_new(AdapterPolicy::HardwareOnly, cache_bytes) {
                    return Box::new(fallback::GpuWithFallback::new(gpu));
                }
            }
            Box::new(CpuTileBackend)
        }
        ComputeDeviceClass::CpuFallback => Box::new(CpuTileBackend),
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests3d;
