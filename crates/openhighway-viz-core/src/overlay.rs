//! Projection of DRC, timing and other markers to the screen.

use openhighway_core::{CoreError, OverlayKind, OverlayMarker, Result};
use std::path::{Path, PathBuf};

use crate::color::overlay_color;
use crate::scene::{SceneRect, ScreenTransform};

/// Markers keep this size when zoomed out: most violations are far smaller than a pixel.
const MIN_SIZE_PX: f32 = 9.0;
const BORDER_PX: f32 = 2.0;
const FILL_ALPHA: u8 = 70;

/// Position of a visible marker on screen, e.g. for hit testing.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedOverlay {
    /// `OverlayMarker::id`
    pub id: String,
    pub kind: OverlayKind,
    /// `[left, top, right, bottom]` in pixels. May extend beyond the viewport.
    pub bounds_px: [f32; 4],
}

/// File with the markers of a layout: a JSON list of `OverlayMarker` next to it.
pub fn markers_path(layout: &Path) -> PathBuf {
    let mut path = layout.as_os_str().to_owned();
    path.push(".markers.json");
    path.into()
}

pub(crate) fn read_markers(layout: &Path) -> Result<Vec<OverlayMarker>> {
    match std::fs::read(markers_path(layout)) {
        Ok(json) => Ok(serde_json::from_slice(&json)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(CoreError::Io(e)),
    }
}

pub(crate) fn project(
    markers: &[OverlayMarker],
    transform: &ScreenTransform,
    size_px: [u32; 2],
) -> Vec<ProjectedOverlay> {
    let [width, height] = size_px.map(|s| s as f32);
    markers
        .iter()
        .filter_map(|marker| {
            let [x0, y0, x1, y1] = transform.project(&marker.bounds_um);
            let grow = |low: f32, high: f32| {
                let missing = (MIN_SIZE_PX - (high - low)).max(0.0) / 2.0;
                (low - missing, high + missing)
            };
            let ((left, right), (top, bottom)) = (grow(x0, x1), grow(y0, y1));
            // Written so that invalid (NaN) positions are dropped as well.
            let visible = left < width && right > 0.0 && top < height && bottom > 0.0;
            visible.then(|| ProjectedOverlay {
                id: marker.id.clone(),
                kind: marker.kind,
                bounds_px: [left, top, right, bottom],
            })
        })
        .collect()
}

/// Rectangles in pixels that draw the markers: a frame, filled for violations.
pub(crate) fn quads(overlays: &[ProjectedOverlay], size_px: [u32; 2]) -> Vec<SceneRect> {
    let mut quads = Vec::with_capacity(overlays.len() * 5);
    for overlay in overlays {
        let color = overlay_color(overlay.kind);
        let solid = [color.r, color.g, color.b, color.a];
        // Coordinates far outside carry no information, but lose precision on the GPU.
        let [w, h] = size_px.map(|s| s as f32 + 2.0 * BORDER_PX);
        let [x0, y0, x1, y1] = overlay.bounds_px;
        let (x0, x1) = (x0.max(-2.0 * BORDER_PX).round(), x1.min(w).round());
        let (y0, y1) = (y0.max(-2.0 * BORDER_PX).round(), y1.min(h).round());
        let mut add = |bounds, color| quads.push(SceneRect { bounds, color });
        // Timing paths span large areas that should stay readable.
        if matches!(
            overlay.kind,
            OverlayKind::DrcViolation | OverlayKind::AntennaViolation
        ) {
            add([x0, y0, x1, y1], [color.r, color.g, color.b, FILL_ALPHA]);
        }
        add([x0, y0, x1, y0 + BORDER_PX], solid);
        add([x0, y1 - BORDER_PX, x1, y1], solid);
        add([x0, y0, x0 + BORDER_PX, y1], solid);
        add([x1 - BORDER_PX, y0, x1, y1], solid);
    }
    quads
}
