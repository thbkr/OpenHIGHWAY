//! Which layers of a power grid belong to a chip, and which ones to the blocks in it.

use openhighway_core::ProjectManifest;
use serde_json::Value;

use crate::pdk::foundry_name;

/// The setting for blocks that become a part of a larger chip. Both digital backends have it.
pub const BUILD_AS_MACRO: &str = "build_as_macro";

/// Whether the design leaves the highest straps to the chip around it.
pub fn is_built_as_macro(project: &ProjectManifest) -> bool {
    match project.config.get(BUILD_AS_MACRO) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.trim() == "true",
        _ => false,
    }
}

/// Layers of the usual power grid of a PDK, or of a platform of ORFS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrapLayers {
    /// The highest one with straps. They bring the power of a chip to its macros, so a macro that uses it for
    /// itself gets none.
    pub top: &'static str,
    /// The highest one that is left to a design in such a chip, which has its supply pins there.
    pub below: &'static str,
}

/// None if the power grid is not known.
pub fn strap_layers(pdk: &str) -> Option<StrapLayers> {
    let [top, below] = match (foundry_name(pdk), pdk.trim()) {
        (Some("sky130A" | "sky130B"), _) => ["met5", "met4"],
        (Some("gf180mcuD"), _) => ["Metal5", "Metal4"],
        (Some("ihp-sg13g2"), _) => ["TopMetal2", "TopMetal1"],
        (_, "nangate45") => ["metal7", "metal6"],
        (_, "asap7") => ["M6", "M5"],
        _ => return None,
    };
    Some(StrapLayers { top, below })
}

/// The layers for wires in a PDK, or in a platform of ORFS, from the lowest one. None if they are not known.
pub fn routing_layers(pdk: &str) -> Option<&'static [&'static str]> {
    Some(match (foundry_name(pdk), pdk.trim()) {
        (Some("sky130A" | "sky130B"), _) => &["li1", "met1", "met2", "met3", "met4", "met5"],
        (Some("gf180mcuD"), _) => &["Metal1", "Metal2", "Metal3", "Metal4", "Metal5"],
        (Some("ihp-sg13g2"), _) => &[
            "Metal1",
            "Metal2",
            "Metal3",
            "Metal4",
            "Metal5",
            "TopMetal1",
            "TopMetal2",
        ],
        (_, "nangate45") => &[
            "metal1", "metal2", "metal3", "metal4", "metal5", "metal6", "metal7", "metal8",
            "metal9", "metal10",
        ],
        (_, "asap7") => &["M1", "M2", "M3", "M4", "M5", "M6", "M7", "M8", "M9"],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_grids_have_a_top_layer() {
        for (pdk, layers) in [
            ("sky130hd", ["met5", "met4"]),
            ("sky130hs", ["met5", "met4"]),
            ("sky130A", ["met5", "met4"]),
            ("gf180", ["Metal5", "Metal4"]),
            ("gf180mcuD", ["Metal5", "Metal4"]),
            ("ihp-sg13g2", ["TopMetal2", "TopMetal1"]),
            ("nangate45", ["metal7", "metal6"]),
            ("asap7", ["M6", "M5"]),
        ] {
            let found = strap_layers(pdk).unwrap();
            assert_eq!([found.top, found.below], layers, "{pdk}");
            let wires = routing_layers(pdk).unwrap();
            assert!(layers.iter().all(|layer| wires.contains(layer)), "{pdk}");
        }
        assert_eq!(strap_layers("tsmc65"), None);
    }
}
