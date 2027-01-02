//! Names and categories of the layers of the supported PDKs.
//!
//! GDSII has only numbers, and the same ones mean something else in every PDK. Which one a layout
//! was made for is taken from its path (`results/sky130hd/…`), or from the numbers it uses.

use std::collections::BTreeMap;
use std::path::Path;

use crate::def;

/// Layer and datatype of GDSII.
pub(crate) type Number = (u16, u16);

/// What a layer is for, as shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    /// Metals and local interconnect.
    Routing,
    /// Everything between two of them, including contacts.
    Via,
    /// What transistors and other devices are made of.
    Device,
    /// Outlines of whole cells.
    Cells,
    Boundary,
    Other,
}

impl Category {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::Via => "via",
            Self::Device => "device",
            Self::Cells => "cells",
            Self::Boundary => "boundary",
            Self::Other => "other",
        }
    }
}

use Category::{Boundary, Cells, Device, Other, Routing, Via};

#[derive(Debug)]
pub(crate) struct Pdk {
    /// What clients call it.
    pub(crate) id: &'static str,
    /// Parts of directory names.
    hints: &'static [&'static str],
    /// The main layers. Where a layer number has several, the first one gives its name to those
    /// that are not listed.
    layers: &'static [(&'static str, Number, Category)],
    /// What the other datatypes of these layers are for.
    purposes: &'static [(u16, &'static str)],
}

pub(crate) static SKY130: Pdk = Pdk {
    id: "sky130",
    hints: &["sky130"],
    layers: &[
        ("nwell", (64, 20), Device),
        ("dnwell", (64, 18), Device),
        ("pwell", (64, 44), Device),
        ("pwell.label", (64, 59), Device),
        ("pwell.pin", (122, 16), Device),
        ("diff", (65, 20), Device),
        ("tap", (65, 44), Device),
        ("poly", (66, 20), Device),
        ("licon1", (66, 44), Via),
        ("li1", (67, 20), Routing),
        ("mcon", (67, 44), Via),
        ("met1", (68, 20), Routing),
        ("via", (68, 44), Via),
        ("met2", (69, 20), Routing),
        ("via2", (69, 44), Via),
        ("met3", (70, 20), Routing),
        ("via3", (70, 44), Via),
        ("met4", (71, 20), Routing),
        ("via4", (71, 44), Via),
        ("met5", (72, 20), Routing),
        ("rdl", (74, 20), Routing),
        ("nsdm", (93, 44), Device),
        ("psdm", (94, 20), Device),
        ("npc", (95, 20), Device),
        ("hvtp", (78, 44), Device),
        ("hvtr", (18, 20), Device),
        ("lvtn", (125, 44), Device),
        ("hvntm", (125, 20), Device),
        ("hvi", (75, 20), Device),
        ("tunm", (80, 20), Device),
        ("ldntm", (11, 44), Device),
        ("rpm", (86, 20), Device),
        ("urpm", (79, 20), Device),
        ("capm", (89, 44), Device),
        ("cap2m", (97, 44), Device),
        ("npn", (82, 20), Device),
        ("pnp", (82, 44), Device),
        ("capacitor", (82, 64), Device),
        ("inductor", (82, 24), Device),
        ("pad", (76, 20), Other),
        ("text", (83, 44), Other),
        ("li1.fill", (56, 28), Routing),
        ("met1.fill", (36, 28), Routing),
        ("met2.fill", (41, 28), Routing),
        ("met3.fill", (34, 28), Routing),
        ("met4.fill", (51, 28), Routing),
        ("met5.fill", (59, 28), Routing),
        ("poly.fill", (28, 28), Device),
        ("diff.fill", (23, 28), Device),
        ("areaid.standardc", (81, 4), Other),
        ("areaid.diode", (81, 23), Other),
        ("areaid.lowTapDensity", (81, 14), Other),
        ("areaid.seal", (81, 1), Other),
        ("areaid.core", (81, 2), Other),
        ("prBoundary", (235, 4), Boundary),
        ("boundary", (236, 0), Boundary),
    ],
    purposes: &[
        (4, "boundary"),
        (5, "label"),
        (10, "blockage"),
        (13, "res"),
        (14, "cut"),
        (15, "short"),
        (16, "pin"),
        (23, "net"),
        (25, "probe"),
    ],
};

pub(crate) static IHP_SG13G2: Pdk = Pdk {
    id: "ihp-sg13g2",
    hints: &["sg13g2", "ihp"],
    layers: &[
        ("Activ", (1, 0), Device),
        ("GatPoly", (5, 0), Device),
        ("Cont", (6, 0), Via),
        ("nSD", (7, 0), Device),
        ("Metal1", (8, 0), Routing),
        ("Passiv", (9, 0), Other),
        ("Metal2", (10, 0), Routing),
        ("pSD", (14, 0), Device),
        ("Via1", (19, 0), Via),
        ("RES", (24, 0), Device),
        ("SRAM", (25, 0), Other),
        ("TRANS", (26, 0), Other),
        ("IND", (27, 0), Device),
        ("SalBlock", (28, 0), Device),
        ("Via2", (29, 0), Via),
        ("Metal3", (30, 0), Routing),
        ("NWell", (31, 0), Device),
        ("nBuLay", (32, 0), Device),
        ("EmWind", (33, 0), Device),
        ("MIM", (36, 0), Device),
        ("EdgeSeal", (39, 0), Boundary),
        ("Substrate", (40, 0), Device),
        ("dfpad", (41, 0), Other),
        ("ThickGateOx", (44, 0), Device),
        ("PWell", (46, 0), Device),
        ("Via3", (49, 0), Via),
        ("Metal4", (50, 0), Routing),
        ("HeatTrans", (51, 0), Other),
        ("DigiSub", (60, 0), Other),
        ("NoDRC", (62, 0), Other),
        ("TEXT", (63, 0), Other),
        ("Via4", (66, 0), Via),
        ("Metal5", (67, 0), Routing),
        ("Recog", (99, 0), Other),
        ("TopVia1", (125, 0), Via),
        ("TopMetal1", (126, 0), Routing),
        ("PolyRes", (128, 0), Device),
        ("Vmim", (129, 0), Via),
        ("TopVia2", (133, 0), Via),
        ("TopMetal2", (134, 0), Routing),
        ("NoMetFiller", (160, 0), Other),
        ("prBoundary", (189, 0), Boundary),
        ("prBoundary.boundary", (189, 4), Boundary),
    ],
    purposes: &[
        (1, "label"),
        (2, "pin"),
        (3, "net"),
        (4, "boundary"),
        (20, "mask"),
        (21, "block"),
        (22, "filler"),
        (23, "nofill"),
        (24, "slit"),
        (25, "text"),
        (29, "res"),
    ],
};

pub(crate) static GF180MCU: Pdk = Pdk {
    id: "gf180mcu",
    hints: &["gf180"],
    layers: &[
        ("PR_bndry", (0, 0), Boundary),
        ("DNWELL", (12, 0), Device),
        ("Nwell", (21, 0), Device),
        ("COMP", (22, 0), Device),
        ("Poly2", (30, 0), Device),
        ("Pplus", (31, 0), Device),
        ("Nplus", (32, 0), Device),
        ("Contact", (33, 0), Via),
        ("Metal1", (34, 0), Routing),
        ("Via1", (35, 0), Via),
        ("Metal2", (36, 0), Routing),
        ("Pad", (37, 0), Other),
        ("Via2", (38, 0), Via),
        ("Via3", (40, 0), Via),
        ("Via4", (41, 0), Via),
        ("Metal3", (42, 0), Routing),
        ("Metal4", (46, 0), Routing),
        ("SAB", (49, 0), Device),
        ("MetalTop", (53, 0), Routing),
        ("Dualgate", (55, 0), Device),
        ("Resistor", (62, 0), Device),
        ("Metal5", (81, 0), Routing),
        ("Via5", (82, 0), Via),
        ("LVPWELL", (204, 0), Device),
    ],
    purposes: &[(4, "dummy"), (10, "label")],
};

pub(crate) static ASAP7: Pdk = Pdk {
    id: "asap7",
    hints: &["asap7"],
    layers: &[
        ("Well", (1, 0), Device),
        ("Fin", (2, 0), Device),
        ("Gate", (7, 0), Device),
        ("Dummy", (8, 0), Device),
        ("GCut", (10, 0), Device),
        ("Active", (11, 0), Device),
        ("Nselect", (12, 0), Device),
        ("Pselect", (13, 0), Device),
        ("LIG", (16, 0), Routing),
        ("LISD", (17, 0), Routing),
        ("V0", (18, 0), Via),
        ("M1", (19, 0), Routing),
        ("M2", (20, 0), Routing),
        ("V1", (21, 0), Via),
        ("V2", (25, 0), Via),
        ("M3", (30, 0), Routing),
        ("V3", (35, 0), Via),
        ("M4", (40, 0), Routing),
        ("V4", (45, 0), Via),
        ("M5", (50, 0), Routing),
        ("V5", (55, 0), Via),
        ("M6", (60, 0), Routing),
        ("V6", (65, 0), Via),
        ("M7", (70, 0), Routing),
        ("V7", (75, 0), Via),
        ("M8", (80, 0), Routing),
        ("V8", (85, 0), Via),
        ("SDT", (88, 0), Device),
        ("M9", (90, 0), Routing),
        ("V9", (95, 0), Via),
        ("SLVT", (97, 0), Device),
        ("LVT", (98, 0), Device),
        ("SRAMDRC", (99, 0), Other),
        ("Boundary", (100, 0), Boundary),
        ("TEXT", (101, 0), Other),
        ("Die area", (235, 0), Boundary),
        ("Die area", (235, 5), Boundary),
    ],
    purposes: &[(2, "label"), (251, "pin")],
};

pub(crate) static NANGATE45: Pdk = Pdk {
    id: "nangate45",
    hints: &["nangate45", "freepdk45"],
    layers: &[
        ("active", (1, 0), Device),
        ("pwell", (2, 0), Device),
        ("nwell", (3, 0), Device),
        ("nimplant", (4, 0), Device),
        ("pimplant", (5, 0), Device),
        ("vtg", (6, 0), Device),
        ("vth", (7, 0), Device),
        ("thkox", (8, 0), Device),
        ("poly", (9, 0), Device),
        ("contact", (10, 0), Via),
        ("metal1", (11, 0), Routing),
        ("via1", (12, 0), Via),
        ("metal2", (13, 0), Routing),
        ("via2", (14, 0), Via),
        ("metal3", (15, 0), Routing),
        ("via3", (16, 0), Via),
        ("metal4", (17, 0), Routing),
        ("via4", (18, 0), Via),
        ("metal5", (19, 0), Routing),
        ("via5", (20, 0), Via),
        ("metal6", (21, 0), Routing),
        ("via6", (22, 0), Via),
        ("metal7", (23, 0), Routing),
        ("via7", (24, 0), Via),
        ("metal8", (25, 0), Routing),
        ("via8", (26, 0), Via),
        ("metal9", (27, 0), Routing),
        ("via9", (28, 0), Via),
        ("metal10", (29, 0), Routing),
        ("via10", (30, 0), Via),
        ("Outline", (235, 0), Boundary),
        ("comment", (239, 0), Other),
    ],
    purposes: &[],
};

pub(crate) static ALL: [&Pdk; 5] = [&SKY130, &IHP_SG13G2, &GF180MCU, &ASAP7, &NANGATE45];

impl Pdk {
    /// Number of a layer by its name in LEF and DEF.
    pub(crate) fn number(&self, name: &str) -> Option<Number> {
        let known = self.layers.iter().find(|(n, ..)| *n == name);
        known.map(|(_, number, _)| *number)
    }

    pub(crate) fn describe(&self, number: Number) -> Option<(String, Category)> {
        let exact = self.layers.iter().find(|(_, n, _)| *n == number);
        if let Some((name, _, category)) = exact {
            return Some((name.to_string(), *category));
        }
        let (name, _, category) = self.layers.iter().find(|(_, n, _)| n.0 == number.0)?;
        let purpose = self.purposes.iter().find(|(d, _)| *d == number.1);
        let name = match purpose {
            Some((_, purpose)) => format!("{name}.{purpose}"),
            None => format!("{name}.{}", number.1),
        };
        Some((name, *category))
    }

    /// The main layer that a number belongs to, and what its shapes are for if they are not the layer
    /// itself: `("met1", Some("pin"))`. The purpose is empty if it has no name.
    pub(crate) fn role(&self, number: Number) -> Option<(&'static str, Option<&'static str>)> {
        if let Some((name, ..)) = self.layers.iter().find(|(_, n, _)| *n == number) {
            return Some(match name.split_once('.') {
                Some((name, purpose)) => (name, Some(purpose)),
                None => (name, None),
            });
        }
        let (name, ..) = self.layers.iter().find(|(_, n, _)| n.0 == number.0)?;
        let purpose = self.purposes.iter().find(|(d, _)| *d == number.1);
        Some((name, Some(purpose.map_or("", |(_, purpose)| purpose))))
    }

    #[cfg(test)]
    pub(crate) fn layers(&self) -> &[(&'static str, Number, Category)] {
        self.layers
    }

    fn has(&self, number: Number) -> bool {
        self.layers.iter().any(|(_, n, _)| *n == number)
    }

    /// How many of the layers are its own.
    fn matches(&self, layers: &[Number]) -> usize {
        layers.iter().filter(|number| self.has(**number)).count()
    }

    /// The PDK that a layout uses. None if that is not clear.
    pub(crate) fn detect(path: Option<&Path>, layers: &[Number]) -> Option<&'static Pdk> {
        // Every DEF gets these, whatever its PDK.
        let own = layers
            .iter()
            .filter(|n| **n != def::DIE && n.0 != def::CORE.0);
        let layers = &own.copied().collect::<Vec<_>>()[..];
        // The directory next to the file says most: a project may be in one named after another PDK.
        for part in path.into_iter().flat_map(Path::iter).rev() {
            let part = part.to_string_lossy().to_ascii_lowercase();
            let mut named = ALL.iter().filter(|pdk| {
                let is_named = pdk.hints.iter().any(|hint| part.contains(hint));
                is_named && pdk.matches(layers) > 0
            });
            if let (Some(pdk), None) = (named.next(), named.next()) {
                return Some(pdk);
            }
        }
        let mut found: Vec<_> = ALL.iter().map(|pdk| (pdk.matches(layers), *pdk)).collect();
        found.sort_by_key(|(matches, _)| std::cmp::Reverse(*matches));
        let is_clear = found[0].0 > found[1].0 && found[0].0 * 2 >= layers.len();
        is_clear.then_some(found[0].1)
    }
}

/// Names the layers of a layout.
#[derive(Default)]
pub(crate) struct LayerNames<'a> {
    pub(crate) pdk: Option<&'static Pdk>,
    /// Names that the file itself has.
    pub(crate) own: Option<&'a BTreeMap<Number, String>>,
}

impl LayerNames<'_> {
    pub(crate) fn describe(&self, number: Number) -> Option<(String, Category)> {
        let known = match number {
            def::CORE => Some(("Core area", Boundary)),
            def::FILLERS => Some(("Fill / tap", Cells)),
            def::CELLS => Some(("Cells", Cells)),
            def::MACROS => Some(("Macros", Cells)),
            // They are shapes on the metals.
            def::PINS => Some(("Pins", Routing)),
            def::DIE if self.pdk.is_none_or(|pdk| !pdk.has(number)) => Some(("Die area", Boundary)),
            _ => None,
        };
        if let Some((name, category)) = known {
            return Some((name.into(), category));
        }
        if let Some(name) = self.own.and_then(|names| names.get(&number)) {
            let known = self.pdk.and_then(|pdk| pdk.describe(number));
            let category = known.map_or_else(|| category_of(name), |(_, category)| category);
            return Some((name.clone(), category));
        }
        self.pdk?.describe(number)
    }
}

/// Guess for the layers of other technologies, by what they are called in most of them.
fn category_of(name: &str) -> Category {
    let name = name.to_ascii_lowercase();
    let numbered = |prefix: &str| {
        let rest = name.strip_prefix(prefix);
        rest.is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
    };
    let has = |part: &str| name.contains(part);
    if has("via") || has("cut") || has("cont") || numbered("v") || numbered("ct") {
        Via
    } else if has("met") || numbered("m") || numbered("li") || numbered("c") || has("rdl") {
        Routing
    } else if has("bound") || has("outline") {
        Boundary
    } else {
        Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(pdk: &'static Pdk, number: Number) -> (String, &'static str) {
        let (name, category) = pdk.describe(number).unwrap();
        (name, category.as_str())
    }

    #[test]
    fn names_layers_by_pdk() {
        for (pdk, number, name, category) in [
            (&SKY130, (67, 20), "li1", "routing"),
            (&SKY130, (68, 20), "met1", "routing"),
            (&SKY130, (68, 16), "met1.pin", "routing"),
            (&SKY130, (68, 44), "via", "via"),
            (&SKY130, (71, 44), "via4", "via"),
            (&SKY130, (66, 20), "poly", "device"),
            (&SKY130, (65, 20), "diff", "device"),
            (&SKY130, (235, 4), "prBoundary", "boundary"),
            (&SKY130, (72, 99), "met5.99", "routing"),
            (&IHP_SG13G2, (8, 0), "Metal1", "routing"),
            (&IHP_SG13G2, (134, 2), "TopMetal2.pin", "routing"),
            (&IHP_SG13G2, (133, 0), "TopVia2", "via"),
            (&IHP_SG13G2, (5, 22), "GatPoly.filler", "device"),
            (&IHP_SG13G2, (189, 4), "prBoundary.boundary", "boundary"),
            (&GF180MCU, (34, 0), "Metal1", "routing"),
            (&GF180MCU, (30, 0), "Poly2", "device"),
            (&GF180MCU, (0, 0), "PR_bndry", "boundary"),
            (&ASAP7, (19, 0), "M1", "routing"),
            (&ASAP7, (19, 251), "M1.pin", "routing"),
            (&ASAP7, (18, 0), "V0", "via"),
            (&ASAP7, (100, 0), "Boundary", "boundary"),
            (&NANGATE45, (11, 0), "metal1", "routing"),
            (&NANGATE45, (30, 0), "via10", "via"),
            (&NANGATE45, (9, 0), "poly", "device"),
        ] {
            assert_eq!(describe(pdk, number), (name.into(), category), "{number:?}");
        }
        assert!(SKY130.describe((1, 0)).is_none());
    }

    #[test]
    fn no_number_is_listed_twice() {
        for pdk in ALL {
            let mut numbers: Vec<_> = pdk.layers.iter().map(|(_, n, _)| *n).collect();
            numbers.sort_unstable();
            let all = numbers.len();
            numbers.dedup();
            assert_eq!(numbers.len(), all, "{:?}", pdk.hints);
        }
    }

    #[test]
    fn detects_the_pdk() {
        let hint = |path: &str, layers: &[Number]| {
            Pdk::detect(Some(Path::new(path)), layers).map(|pdk| pdk.hints[0])
        };
        // These numbers exist in several PDKs.
        let shared = [(19, 0), (30, 0), (10, 0)];
        assert_eq!(
            hint("results/asap7/top/6_final.gds", &shared),
            Some("asap7")
        );
        assert_eq!(
            hint("results/ihp-sg13g2/top/6_final.gds", &shared),
            Some("sg13g2")
        );
        assert_eq!(
            hint("results/nangate45/top/6_final.gds", &shared),
            Some("nangate45")
        );
        assert_eq!(hint("top.gds", &shared), None);
        // The name of a directory further up does not count, nor one that cannot be true.
        let gds = "/home/me/sky130/work/results/gf180/top.gds";
        assert_eq!(hint(gds, &[(34, 0), (36, 0)]), Some("gf180"));
        assert_eq!(hint("asap7/top.gds", &[(68, 20), (69, 20)]), Some("sky130"));

        let layers = |pdk: &Pdk| -> Vec<_> { pdk.layers.iter().map(|(_, n, _)| *n).collect() };
        for pdk in ALL {
            assert_eq!(hint("top.gds", &layers(pdk)), Some(pdk.hints[0]));
        }
        assert_eq!(hint("top.gds", &[(68, 20), (500, 0), (501, 0)]), None);
        assert_eq!(hint("top.gds", &[]), None);
    }

    #[test]
    fn names_what_is_no_layer_of_a_pdk() {
        for pdk in [None, Some(&SKY130), Some(&ASAP7)] {
            let names = LayerNames { pdk, own: None };
            let describe = |number| {
                let (name, category) = names.describe(number).unwrap();
                (name, category.as_str())
            };
            assert_eq!(describe((10_000, 0)), ("Core area".into(), "boundary"));
            assert_eq!(describe((10_000, 1)), ("Fill / tap".into(), "cells"));
            assert_eq!(describe((10_000, 2)), ("Cells".into(), "cells"));
            assert_eq!(describe((10_000, 3)), ("Macros".into(), "cells"));
            assert_eq!(describe((10_000, 4)), ("Pins".into(), "routing"));
            assert_eq!(describe(def::DIE).1, "boundary");
        }
        assert!(LayerNames::default().describe((5, 0)).is_none());
    }

    #[test]
    fn guesses_the_category_of_unknown_names() {
        for (name, category) in [
            ("MET3", "routing"),
            ("M12", "routing"),
            ("metal2", "routing"),
            ("VIA23", "via"),
            ("v4", "via"),
            ("contact", "via"),
            ("OVERLAP", "other"),
        ] {
            assert_eq!(category_of(name).as_str(), category, "{name}");
        }
    }
}
