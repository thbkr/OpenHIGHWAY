//! Invariant #3: Renderer-independent visualization IR (`ViewportScene`) for GDSII and DEF layouts & waveforms.
//!
//! Layout files are parsed, spatially indexed (an R-tree per cell of the hierarchy), and LOD-culled
//! in Rust here — independent of whether the final pixels are drawn by `wgpu` (dGPU/iGPU) or `rayon` (CPU).

mod color;
mod def;
mod document;
mod gds;
mod geometry;
mod hierarchy;
mod index;
mod overlay;
mod pdk;
mod scene;
mod store;

pub use color::{RgbaColor, default_layer_color};
pub use document::{LayerInfo, LayoutDocument, LayoutInfo};
pub use overlay::{ProjectedOverlay, markers_path};
pub use scene::{SceneGeometry, SceneRect, ScreenTransform, ViewportScene, validate_viewport};
pub use store::{DEMO_DOCUMENT_ID, LayoutStore};
