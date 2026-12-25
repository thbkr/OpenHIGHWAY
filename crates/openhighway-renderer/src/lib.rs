//! `RenderBackend` trait + multi-threaded `CpuTileBackend` (`rayon`) + `WgpuBackend` (`gpu` feature).
//!
//! Outputs compact RGBA8 framebuffers (`width * height * 4` bytes) that stream directly
//! to the UI canvas over Tauri binary IPC or Axum HTTP binary endpoints — keeping UI memory
//! and frame latency constant even for multi-gigabyte GDSII layouts.

use openhighway_core::{ComputeDeviceClass, HardwareProfile, Result};
use openhighway_viz_core::ViewportScene;

mod cpu;
#[cfg(feature = "gpu")]
mod fallback;
#[cfg(feature = "gpu")]
mod gpu;
mod picture;

pub use cpu::CpuTileBackend;
#[cfg(feature = "gpu")]
pub use gpu::{AdapterPolicy, WgpuBackend};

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
