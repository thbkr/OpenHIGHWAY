use openhighway_core::{CoreError, Result, ViewportRequest};
use std::sync::Arc;

use crate::overlay::ProjectedOverlay;

/// More than any screen; protects against requests that would exhaust the memory.
const MAX_FRAME_SIZE: u32 = 16_384;

/// Rectangle with its color, laid out so that it can be uploaded to a GPU as it is.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SceneRect {
    /// `[min_x, min_y, max_x, max_y]`
    pub bounds: [f32; 4],
    /// RGBA, not premultiplied.
    pub color: [u8; 4],
}

/// Visible shapes in painting order. Shared by consecutive frames while the user pans and zooms,
/// so renderers can keep what they derived from it.
#[derive(Debug)]
pub struct SceneGeometry {
    /// Unique within the process. A reloaded document gets new ids.
    pub id: u64,
    pub document_id: String,
    /// Added to the coordinates of `rects`, which are kept small for the sake of `f32`.
    pub origin_um: [f64; 2],
    /// In micrometers, y pointing up.
    pub rects: Vec<SceneRect>,
}

/// Compact, camera-culled, LOD-filtered render scene handed to any `RenderBackend` (GPU or CPU).
#[derive(Debug, Clone)]
pub struct ViewportScene {
    pub width_px: u32,
    pub height_px: u32,
    pub world_bounds_um: [f64; 4],
    pub geometry: Arc<SceneGeometry>,
    pub overlays: Vec<ProjectedOverlay>,
    /// Draws `overlays` on top of the geometry. In pixels, y pointing down.
    pub overlay_rects: Vec<SceneRect>,
    /// Shapes of the flattened design that are not drawn individually.
    pub culled_count: usize,
}

/// Maps `[x, y]` to `[x * scale[0] + offset[0], y * scale[1] + offset[1]]` pixels.
///
/// All renderers fill the pixels from `floor(min)` to `ceil(max)` of a rectangle, so that no shape
/// is too thin to be seen.
#[derive(Debug, Clone, Copy)]
pub struct ScreenTransform {
    pub scale: [f64; 2],
    pub offset: [f64; 2],
}

impl ScreenTransform {
    pub fn new(world_bounds_um: [f64; 4], size_px: [u32; 2]) -> Self {
        let [x0, y0, x1, y1] = world_bounds_um;
        let scale = [
            f64::from(size_px[0]) / (x1 - x0),
            // Layouts have their origin at the bottom, screens at the top.
            -f64::from(size_px[1]) / (y1 - y0),
        ];
        Self {
            scale,
            offset: [-x0 * scale[0], -y1 * scale[1]],
        }
    }

    pub fn with_origin(self, origin: [f64; 2]) -> Self {
        Self {
            scale: self.scale,
            offset: [0, 1].map(|i| self.offset[i] + origin[i] * self.scale[i]),
        }
    }

    /// `[left, top, right, bottom]` in pixels.
    pub(crate) fn project(&self, b: &[f64; 4]) -> [f32; 4] {
        let at = |i: usize, v: f64| (v * self.scale[i] + self.offset[i]) as f32;
        [at(0, b[0]), at(1, b[3]), at(0, b[2]), at(1, b[1])]
    }
}

impl ViewportScene {
    /// Transform for the coordinates in `geometry`.
    pub fn geometry_transform(&self) -> ScreenTransform {
        ScreenTransform::new(self.world_bounds_um, [self.width_px, self.height_px])
            .with_origin(self.geometry.origin_um)
    }
}

/// Rejects frame sizes and regions that cannot be rendered.
pub fn validate_viewport(req: &ViewportRequest) -> Result<()> {
    validate_frame_size(req.width_px, req.height_px)?;
    validate_region("viewport region", req.world_bounds_um)
}

pub(crate) fn validate_frame_size(width_px: u32, height_px: u32) -> Result<()> {
    let sizes = 1..=MAX_FRAME_SIZE;
    if !sizes.contains(&width_px) || !sizes.contains(&height_px) {
        return Err(CoreError::Config(format!(
            "frame size {width_px}x{height_px} is not between 1 and {MAX_FRAME_SIZE}"
        )));
    }
    Ok(())
}

pub(crate) fn validate_region(what: &str, bounds_um: [f64; 4]) -> Result<()> {
    let [x0, y0, x1, y1] = bounds_um;
    // Far beyond any wafer. Also keeps the arithmetic with these numbers finite.
    let valid = bounds_um.iter().all(|v| v.abs() < 1e9);
    if !(valid && x1 - x0 > 1e-6 && y1 - y0 > 1e-6) {
        return Err(CoreError::Config(format!("invalid {what} {bounds_um:?}")));
    }
    Ok(())
}
