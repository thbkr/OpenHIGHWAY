//! Cross-sections of the supported processes, in micrometers above the surface of the silicon.
//!
//! The metals have the thicknesses of the published process descriptions. Where those do not tell the
//! height of the dielectric between two of them, it is an approximation.

use openhighway_core::LayerMaterial3d;

use super::{Contact, Diffusion, Metal, Mim, Passivation, Poly, Via, Well};
use crate::pdk::Pdk;

pub(super) struct Level {
    /// As in the table of the PDK.
    name: &'static str,
    /// Bottom and top.
    pub(super) z: [f64; 2],
    pub(super) material: LayerMaterial3d,
    /// What a contact or via connects, the lower one first.
    pub(super) connects: Option<[&'static str; 2]>,
}

pub(super) struct Process {
    levels: &'static [Level],
    /// The first metal above the cells. What stands for cells and macros in a DEF has to fit below it.
    first_metal: &'static str,
    /// The metals that the flows put pins on. A DEF does not tell which one of them.
    pin_metals: [&'static str; 2],
}

const fn level(name: &'static str, z: [f64; 2], material: LayerMaterial3d) -> Level {
    Level {
        name,
        z,
        material,
        connects: None,
    }
}

const fn cut(
    name: &'static str,
    z: [f64; 2],
    material: LayerMaterial3d,
    connects: [&'static str; 2],
) -> Level {
    Level {
        name,
        z,
        material,
        connects: Some(connects),
    }
}

static SKY130: Process = Process {
    first_metal: "met1",
    pin_metals: ["met2", "met3"],
    levels: &[
        level("dnwell", [0.0, 0.2], Well),
        level("nwell", [0.0, 0.2], Well),
        level("pwell", [0.0, 0.2], Well),
        level("nsdm", [0.0, 0.2], Well),
        level("psdm", [0.0, 0.2], Well),
        level("hvtp", [0.0, 0.2], Well),
        level("lvtn", [0.0, 0.2], Well),
        level("diff", [0.2, 0.32], Diffusion),
        level("tap", [0.2, 0.32], Diffusion),
        level("poly", [0.32, 0.5], Poly),
        cut("licon1", [0.32, 0.94], Contact, ["poly", "li1"]),
        level("li1", [0.94, 1.04], Metal),
        cut("mcon", [1.04, 1.38], Contact, ["li1", "met1"]),
        level("met1", [1.38, 1.74], Metal),
        cut("via", [1.74, 2.01], Via, ["met1", "met2"]),
        level("met2", [2.01, 2.37], Metal),
        cut("via2", [2.37, 2.79], Via, ["met2", "met3"]),
        level("met3", [2.79, 3.64], Metal),
        // The upper plates of the capacitors are between two metals, close to the lower one.
        level("capm", [3.66, 3.78], Mim),
        cut("via3", [3.64, 4.03], Via, ["met3", "met4"]),
        level("met4", [4.03, 4.88], Metal),
        level("cap2m", [4.9, 5.02], Mim),
        cut("via4", [4.88, 5.39], Via, ["met4", "met5"]),
        level("met5", [5.39, 6.65], Metal),
        level("pad", [6.65, 7.0], Passivation),
        level("rdl", [7.0, 9.0], Metal),
    ],
};

// A height of 3.14 um has nothing to do with a circle.
#[allow(clippy::approx_constant)]
static IHP_SG13G2: Process = Process {
    first_metal: "Metal1",
    pin_metals: ["Metal2", "Metal3"],
    levels: &[
        level("Substrate", [0.0, 0.2], Well),
        level("nBuLay", [0.0, 0.2], Well),
        level("NWell", [0.0, 0.2], Well),
        level("PWell", [0.0, 0.2], Well),
        level("nSD", [0.0, 0.2], Well),
        level("pSD", [0.0, 0.2], Well),
        level("Activ", [0.2, 0.35], Diffusion),
        level("GatPoly", [0.35, 0.51], Poly),
        cut("Cont", [0.35, 1.15], Contact, ["GatPoly", "Metal1"]),
        level("Metal1", [1.15, 1.57], Metal),
        cut("Via1", [1.57, 2.11], Via, ["Metal1", "Metal2"]),
        level("Metal2", [2.11, 2.6], Metal),
        cut("Via2", [2.6, 3.14], Via, ["Metal2", "Metal3"]),
        level("Metal3", [3.14, 3.63], Metal),
        cut("Via3", [3.63, 4.17], Via, ["Metal3", "Metal4"]),
        level("Metal4", [4.17, 4.66], Metal),
        cut("Via4", [4.66, 5.2], Via, ["Metal4", "Metal5"]),
        level("Metal5", [5.2, 5.69], Metal),
        level("MIM", [5.73, 5.88], Mim),
        cut("Vmim", [5.88, 6.54], Via, ["MIM", "TopMetal1"]),
        cut("TopVia1", [5.69, 6.54], Via, ["Metal5", "TopMetal1"]),
        level("TopMetal1", [6.54, 8.54], Metal),
        cut("TopVia2", [8.54, 11.34], Via, ["TopMetal1", "TopMetal2"]),
        level("TopMetal2", [11.34, 14.34], Metal),
        level("Passiv", [14.34, 15.84], Passivation),
    ],
};

/// The option with six metals. The others leave out some of `Metal2` to `Metal5`.
static GF180MCU: Process = Process {
    first_metal: "Metal1",
    pin_metals: ["Metal2", "Metal3"],
    levels: &[
        level("DNWELL", [0.0, 0.2], Well),
        level("Nwell", [0.0, 0.2], Well),
        level("LVPWELL", [0.0, 0.2], Well),
        level("Pplus", [0.0, 0.2], Well),
        level("Nplus", [0.0, 0.2], Well),
        level("COMP", [0.2, 0.32], Diffusion),
        level("Poly2", [0.32, 0.52], Poly),
        cut("Contact", [0.32, 1.23], Contact, ["Poly2", "Metal1"]),
        level("Metal1", [1.23, 1.77], Metal),
        cut("Via1", [1.77, 2.37], Via, ["Metal1", "Metal2"]),
        level("Metal2", [2.37, 2.91], Metal),
        cut("Via2", [2.91, 3.51], Via, ["Metal2", "Metal3"]),
        level("Metal3", [3.51, 4.05], Metal),
        cut("Via3", [4.05, 4.65], Via, ["Metal3", "Metal4"]),
        level("Metal4", [4.65, 5.19], Metal),
        cut("Via4", [5.19, 5.79], Via, ["Metal4", "Metal5"]),
        level("Metal5", [5.79, 6.33], Metal),
        cut("Via5", [6.33, 6.93], Via, ["Metal5", "MetalTop"]),
        level("MetalTop", [6.93, 7.92], Metal),
        level("Pad", [7.92, 8.92], Passivation),
    ],
};

static ASAP7: Process = Process {
    first_metal: "M1",
    pin_metals: ["M4", "M5"],
    levels: &[
        level("Well", [0.0, 0.02], Well),
        level("Nselect", [0.0, 0.02], Well),
        level("Pselect", [0.0, 0.02], Well),
        level("Fin", [0.02, 0.052], Diffusion),
        level("Active", [0.02, 0.054], Diffusion),
        level("SDT", [0.02, 0.054], Diffusion),
        level("Gate", [0.03, 0.084], Poly),
        level("LISD", [0.054, 0.1], Metal),
        level("LIG", [0.084, 0.1], Metal),
        cut("V0", [0.1, 0.136], Via, ["LISD", "M1"]),
        level("M1", [0.136, 0.172], Metal),
        cut("V1", [0.172, 0.208], Via, ["M1", "M2"]),
        level("M2", [0.208, 0.244], Metal),
        cut("V2", [0.244, 0.28], Via, ["M2", "M3"]),
        level("M3", [0.28, 0.316], Metal),
        cut("V3", [0.316, 0.364], Via, ["M3", "M4"]),
        level("M4", [0.364, 0.412], Metal),
        cut("V4", [0.412, 0.46], Via, ["M4", "M5"]),
        level("M5", [0.46, 0.508], Metal),
        cut("V5", [0.508, 0.572], Via, ["M5", "M6"]),
        level("M6", [0.572, 0.636], Metal),
        cut("V6", [0.636, 0.7], Via, ["M6", "M7"]),
        level("M7", [0.7, 0.764], Metal),
        cut("V7", [0.764, 0.844], Via, ["M7", "M8"]),
        level("M8", [0.844, 0.924], Metal),
        cut("V8", [0.924, 1.124], Via, ["M8", "M9"]),
        level("M9", [1.124, 1.624], Metal),
        // Leads to the pads, which are not in the layout.
        level("V9", [1.624, 1.824], Via),
    ],
};

static NANGATE45: Process = Process {
    first_metal: "metal1",
    pin_metals: ["metal5", "metal6"],
    levels: &[
        level("pwell", [0.0, 0.1], Well),
        level("nwell", [0.0, 0.1], Well),
        level("nimplant", [0.0, 0.1], Well),
        level("pimplant", [0.0, 0.1], Well),
        level("active", [0.1, 0.16], Diffusion),
        level("poly", [0.16, 0.245], Poly),
        cut("contact", [0.16, 0.37], Contact, ["poly", "metal1"]),
        level("metal1", [0.37, 0.5], Metal),
        cut("via1", [0.5, 0.62], Via, ["metal1", "metal2"]),
        level("metal2", [0.62, 0.76], Metal),
        cut("via2", [0.76, 0.88], Via, ["metal2", "metal3"]),
        level("metal3", [0.88, 1.02], Metal),
        cut("via3", [1.02, 1.14], Via, ["metal3", "metal4"]),
        level("metal4", [1.14, 1.42], Metal),
        cut("via4", [1.42, 1.71], Via, ["metal4", "metal5"]),
        level("metal5", [1.71, 1.99], Metal),
        cut("via5", [1.99, 2.28], Via, ["metal5", "metal6"]),
        level("metal6", [2.28, 2.56], Metal),
        cut("via6", [2.56, 2.85], Via, ["metal6", "metal7"]),
        level("metal7", [2.85, 3.65], Metal),
        cut("via7", [3.65, 4.47], Via, ["metal7", "metal8"]),
        level("metal8", [4.47, 5.27], Metal),
        cut("via8", [5.27, 6.09], Via, ["metal8", "metal9"]),
        level("metal9", [6.09, 8.09], Metal),
        cut("via9", [8.09, 10.09], Via, ["metal9", "metal10"]),
        level("metal10", [10.09, 12.09], Metal),
        // Leads to the pads, which are not in the layout.
        level("via10", [12.09, 12.59], Via),
    ],
};

impl Process {
    pub(super) fn of(pdk: &Pdk) -> Option<&'static Self> {
        Some(match pdk.id {
            "sky130" => &SKY130,
            "ihp-sg13g2" => &IHP_SG13G2,
            "gf180mcu" => &GF180MCU,
            "asap7" => &ASAP7,
            "nangate45" => &NANGATE45,
            _ => return None,
        })
    }

    pub(super) fn level(&self, name: &str) -> Option<&Level> {
        self.levels.iter().find(|level| level.name == name)
    }

    fn z(&self, name: &str) -> [f64; 2] {
        self.level(name).map_or([0.0; 2], |level| level.z)
    }

    pub(super) fn first_metal_um(&self) -> f64 {
        self.z(self.first_metal)[0]
    }

    pub(super) fn pins_um(&self) -> [f64; 2] {
        let [low, high] = self.pin_metals.map(|name| self.z(name));
        [low[0], high[1]]
    }

    /// Room for a layer that the process does not have.
    pub(super) fn above_um(&self) -> [f64; 2] {
        let top = self.levels.iter().map(|level| level.z[1]);
        let top = top.fold(0.0, f64::max);
        [top, top + 0.5]
    }

    #[cfg(test)]
    pub(super) fn levels(&self) -> &[Level] {
        self.levels
    }
}

#[cfg(test)]
impl Level {
    pub(super) fn name(&self) -> &str {
        self.name
    }
}
