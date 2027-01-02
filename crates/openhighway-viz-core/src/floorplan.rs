//! Placement of hard macros, I/O pins and pads: checking a plan, and what the flow backends
//! need to turn one into their own files.

mod padring;
mod pins;
mod placement;
mod power;
mod validate;

pub use openhighway_rtl::is_pin_name;
pub use openhighway_workspace::{Area, DieSize, check_area, die_size};
pub use padring::{Chip, generate_padring};
pub use pins::{EdgePins, edge_pins, other_pins};
pub use placement::{Orientation, PlacedMacro, macro_references, placed_macros};
pub use power::{MacroPower, powered_macros};
pub use validate::validate_floorplan;

#[cfg(test)]
mod tests;
