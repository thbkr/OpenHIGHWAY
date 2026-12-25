//! A picture of the layout, without any window or GPU.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use openhighway_core::{Result, ViewportRequest};
use openhighway_renderer::{CpuTileBackend, RenderBackend};
use openhighway_viz_core::LayoutStore;

const SIZE_PX: [u32; 2] = [1024, 768];
/// Free space around the layout.
const BORDER: f64 = 0.03;

pub(super) struct Snapshot {
    pub(super) document_id: String,
    pub(super) png_base64: String,
    /// Width and height of the layout.
    pub(super) size_um: [f64; 2],
}

/// Draws all layers of a layout.
pub(super) fn draw(layouts: &LayoutStore, document_id: &str) -> Result<Snapshot> {
    let document = layouts.open(document_id)?;
    let [x0, y0, x1, y1] = document.bounds_um;
    let size_um = [x1 - x0, y1 - y0];
    // The same scale in both directions.
    let scale = [0, 1].map(|i| size_um[i] / f64::from(SIZE_PX[i]));
    let scale = scale[0].max(scale[1]).max(1e-6) * (1.0 + 2.0 * BORDER);
    let half = SIZE_PX.map(|pixels| f64::from(pixels) * scale / 2.0);
    let middle = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
    let scene = document.extract_scene(&ViewportRequest {
        document_id: document_id.into(),
        width_px: SIZE_PX[0],
        height_px: SIZE_PX[1],
        world_bounds_um: [
            middle[0] - half[0],
            middle[1] - half[1],
            middle[0] + half[0],
            middle[1] + half[1],
        ],
        visible_layers: vec![],
        show_overlays: false,
    })?;
    let png = CpuTileBackend.render(&scene)?.to_png()?;
    Ok(Snapshot {
        document_id: document_id.into(),
        png_base64: BASE64_STANDARD.encode(png),
        size_um,
    })
}
