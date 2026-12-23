use openhighway_core::Result;
use openhighway_viz_core::ViewportScene;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::{CpuTileBackend, RenderBackend, RenderedFrame};

/// A frame may fail for reasons of its own, e.g. its size. Repeated failures mean that the device
/// is gone, for example after a driver update or when a laptop switched its graphics card.
const MAX_FAILURES: u32 = 3;

/// Renders on the GPU, and on the CPU whenever that does not work.
pub(crate) struct GpuWithFallback<G> {
    gpu: G,
    consecutive_failures: AtomicU32,
}

impl<G: RenderBackend> GpuWithFallback<G> {
    pub(crate) fn new(gpu: G) -> Self {
        Self {
            gpu,
            consecutive_failures: AtomicU32::new(0),
        }
    }

    fn gave_up(&self) -> bool {
        self.consecutive_failures.load(Ordering::Relaxed) >= MAX_FAILURES
    }
}

impl<G: RenderBackend> RenderBackend for GpuWithFallback<G> {
    fn name(&self) -> &'static str {
        if self.gave_up() {
            CpuTileBackend.name()
        } else {
            self.gpu.name()
        }
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        if !self.gave_up() {
            match self.gpu.render(scene) {
                Ok(frame) => {
                    self.consecutive_failures.store(0, Ordering::Relaxed);
                    return Ok(frame);
                }
                Err(e) => {
                    self.consecutive_failures.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!("rendering on the CPU instead: {e}");
                }
            }
        }
        CpuTileBackend.render(scene)
    }
}
