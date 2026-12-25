//! Placement of hard macros, I/O pins and pads: reading macros, checking a plan, and what the flow backends
//! need to turn one into their own files.

mod area;
mod lef;
mod padring;
mod pins;
mod placement;
mod power;
mod validate;

pub use area::{Area, DieSize, check_area, die_size};
pub use lef::inspect_macro_lef;
pub use padring::generate_padring;
pub use pins::{EdgePins, edge_pins, other_pins};
pub use placement::{Orientation, PlacedMacro, macro_references, placed_macros};
pub use power::{MacroPower, is_pin_name, powered_macros};
pub use validate::validate_floorplan;

#[cfg(test)]
mod tests;
