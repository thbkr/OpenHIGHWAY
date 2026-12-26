//! Invariant #3: Renderer-independent visualization IR (`ViewportScene`) for GDSII and DEF layouts & waveforms.
//!
//! Layout files are parsed, spatially indexed (an R-tree per cell of the hierarchy), and LOD-culled
//! in Rust here — independent of whether the final pixels are drawn by `wgpu` (dGPU/iGPU) or `rayon` (CPU).
//!
//! It also checks floorplans, for the editor and for the flow backends.

mod color;
mod def;
mod document;
mod floorplan;
mod gds;
mod gds_cells;
mod gds_edit;
mod geometry;
mod heatmap;
mod hierarchy;
mod index;
mod inspect;
mod overlay;
mod pdk;
mod scene;
mod store;

pub use color::{RgbaColor, default_layer_color};
pub use def::{NetTerminal, PlacedDesign, PlacedInstance, PlacedNet, PlacedPin, Wire};
pub use document::{LayerInfo, LayoutDocument, LayoutInfo};
pub use floorplan::{
    Area, Chip, DieSize, EdgePins, MacroPower, Orientation, PlacedMacro, check_area, die_size,
    edge_pins, generate_padring, is_pin_name, macro_references, other_pins, placed_macros,
    powered_macros, validate_floorplan,
};
pub use gds_cells::{CellUse, find_cells};
pub use gds_edit::{
    MacroGdsEdit, WithoutEmptyCells, edit_macro_gds, gds_layers, remove_empty_cells,
};
pub use heatmap::{heatmap, heatmap_bins};
pub use inspect::{InspectQuery, inspect};
pub use openhighway_rtl::padring_problem;
pub use openhighway_workspace::inspect_macro_lef;
pub use overlay::{ProjectedOverlay, markers_path};
pub use scene::{SceneGeometry, SceneRect, ScreenTransform, ViewportScene, validate_viewport};
pub use store::{DEMO_DOCUMENT_ID, LayoutStore};
