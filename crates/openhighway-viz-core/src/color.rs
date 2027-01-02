use openhighway_core::OverlayKind;

use crate::def;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> RgbaColor {
    RgbaColor { r, g, b, a }
}

/// For layers without a color of their own, so that neighbouring layers can be told apart.
const PALETTE: [RgbaColor; 8] = [
    rgba(175, 130, 245, 180),
    rgba(240, 128, 88, 180),
    rgba(96, 200, 216, 180),
    rgba(200, 208, 96, 180),
    rgba(224, 120, 208, 180),
    rgba(120, 180, 104, 180),
    rgba(200, 160, 128, 180),
    rgba(128, 152, 232, 180),
];

pub fn default_layer_color((layer, datatype): (u16, u16)) -> RgbaColor {
    match layer {
        _ if (layer, datatype) == def::CORE => rgba(88, 120, 176, 45),
        _ if (layer, datatype) == def::FILLERS => rgba(120, 128, 140, 50),
        _ if (layer, datatype) == def::CELLS => rgba(108, 156, 132, 120),
        _ if (layer, datatype) == def::MACROS => rgba(196, 152, 96, 140),
        _ if (layer, datatype) == def::PINS => rgba(250, 250, 250, 230),
        _ if is_background((layer, datatype)) => rgba(160, 170, 185, 40),
        64 => rgba(96, 104, 80, 90),    // nwell
        65 => rgba(112, 176, 96, 170),  // diffusion
        66 => rgba(208, 80, 72, 180),   // poly
        67 => rgba(136, 128, 208, 180), // local interconnect
        68 => rgba(72, 149, 239, 210),  // met1 blue
        69 => rgba(230, 97, 142, 200),  // met2 magenta
        70 => rgba(82, 214, 158, 195),  // met3 emerald
        71 => rgba(244, 185, 66, 195),  // met4 amber
        72 => rgba(160, 220, 240, 170), // met5
        layer => PALETTE[usize::from(layer) % PALETTE.len()],
    }
}

/// Boundary, marker and implant layers cover whole cells and would hide the wires if they were
/// drawn over them.
fn is_background(layer: (u16, u16)) -> bool {
    matches!(
        layer,
        // SKY130: boundaries and area markers; hvtp, nsdm, psdm, npc and pwell
        (81, 1..) | (235 | 236, _) | (78 | 93, 44) | (94 | 95, 20) | (122, 16)
        // IHP SG13G2: prBoundary
        | (189, _)
    )
}

/// Sort key: background first, then cells and their wires, and pins on top. Metals of the same rank
/// are sorted by number, which follows the metal stack in most PDKs.
pub(crate) fn paint_order(layer: (u16, u16)) -> u32 {
    match layer {
        _ if is_background(layer) => 0,
        def::CORE | def::FILLERS | def::CELLS | def::MACROS => 1,
        def::PINS => 3,
        _ => 2,
    }
}

pub(crate) fn overlay_color(kind: OverlayKind) -> RgbaColor {
    match kind {
        OverlayKind::DrcViolation => rgba(255, 72, 72, 255),
        OverlayKind::TimingPath => rgba(255, 200, 40, 255),
        OverlayKind::AntennaViolation => rgba(255, 136, 32, 255),
        OverlayKind::MacroBoundary => rgba(64, 224, 224, 255),
    }
}
