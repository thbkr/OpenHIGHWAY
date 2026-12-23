//! GDSII numbers for the layer names of a DEF, so that a layer has the same number and color in the
//! layouts of all stages.

use crate::pdk::{ASAP7, GF180MCU, IHP_SG13G2, NANGATE45, SKY130};

/// Drawn like the boundary layer of SKY130.
pub(crate) const DIE: (u16, u16) = (235, 4);

/// Layer for what has no counterpart in GDSII. Not used by any PDK.
const VIRTUAL: u16 = 10_000;
/// Area with rows for standard cells.
pub(crate) const CORE: (u16, u16) = (VIRTUAL, 0);
/// Fill, tap and decoupling cells.
pub(crate) const FILLERS: (u16, u16) = (VIRTUAL, 1);
pub(crate) const CELLS: (u16, u16) = (VIRTUAL, 2);
pub(crate) const MACROS: (u16, u16) = (VIRTUAL, 3);
/// Terminals of the design, on any layer.
pub(crate) const PINS: (u16, u16) = (VIRTUAL, 4);

/// First number for names of unknown technologies.
const UNKNOWN: u16 = 1000;

/// Numbers for all layer names of a file. Never the same for two of them.
pub(super) fn gds_numbers(names: &[String]) -> Vec<(u16, u16)> {
    let has = |name: &str| names.iter().any(|n| n == name);
    let pdk = if has("met1") {
        &SKY130
    } else if has("TopMetal1") {
        &IHP_SG13G2
    } else if has("Metal1") {
        &GF180MCU
    } else if has("M1") {
        &ASAP7
    } else {
        &NANGATE45
    };
    let number = |(i, name): (usize, &String)| {
        // In the order of the file, which usually is that of the stack.
        let unknown = (UNKNOWN + i.min(8000) as u16, 0);
        pdk.number(name).unwrap_or(unknown)
    };
    names.iter().enumerate().map(number).collect()
}
