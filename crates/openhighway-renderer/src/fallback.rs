use openhighway_core::Result;
use openhighway_viz_core::{Viewport3dScene, ViewportScene};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::{CpuTileBackend, RenderBackend, RenderedFrame};

/// A frame may fail for reasons of its own, e.g. its size. Repeated failures mean that the device
/// is gone, for example after a driver update or when a laptop switched its graphics card.
const MAX_FAILURES: u32 = 3;

/// Failures since the last frame that worked.
#[derive(Default)]
struct Failures(AtomicU32);

impl Failures {
    fn gave_up(&self) -> bool {
        self.0.load(Ordering::Relaxed) >= MAX_FAILURES
    }

    /// The frame of the GPU, unless it cannot draw it.
    fn attempt(&self, render: impl FnOnce() -> Result<RenderedFrame>) -> Option<RenderedFrame> {
        if self.gave_up() {
            return None;
        }
        match render() {
            Ok(frame) => {
                self.0.store(0, Ordering::Relaxed);
                Some(frame)
            }
            Err(e) => {
                self.0.fetch_add(1, Ordering::Relaxed);
                tracing::warn!("rendering on the CPU instead: {e}");
                None
            }
        }
    }
}

/// Renders on the GPU, and on the CPU whenever that does not work.
///
/// A driver may be fine with the flat view and not with the three-dimensional one, so that has its own
/// count. The other way round, a GPU that cannot even draw the flat one is not tried any more.
pub(crate) struct GpuWithFallback<G> {
    gpu: G,
    failures: Failures,
    failures_3d: Failures,
}

impl<G: RenderBackend> GpuWithFallback<G> {
    pub(crate) fn new(gpu: G) -> Self {
        Self {
            gpu,
            failures: Failures::default(),
            failures_3d: Failures::default(),
        }
    }

    fn gave_up_3d(&self) -> bool {
        self.failures.gave_up() || self.failures_3d.gave_up()
    }
}

impl<G: RenderBackend> RenderBackend for GpuWithFallback<G> {
    fn name(&self) -> &'static str {
        if self.failures.gave_up() {
            CpuTileBackend.name()
        } else {
            self.gpu.name()
        }
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        let frame = self.failures.attempt(|| self.gpu.render(scene));
        frame.map_or_else(|| CpuTileBackend.render(scene), Ok)
    }

    fn prefers_interactive_lod(&self) -> bool {
        if self.gave_up_3d() {
            CpuTileBackend.prefers_interactive_lod()
        } else {
            self.gpu.prefers_interactive_lod()
        }
    }

    fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame> {
        if self.gave_up_3d() {
            return CpuTileBackend.render_3d(scene);
        }
        let frame = self.failures_3d.attempt(|| self.gpu.render_3d(scene));
        frame.map_or_else(|| CpuTileBackend.render_3d(scene), Ok)
    }
}
