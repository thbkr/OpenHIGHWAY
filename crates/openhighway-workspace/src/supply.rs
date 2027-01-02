//! Which of the supply pins of a macro is the main one, that a power grid is connected to.

use std::cmp::Reverse;

/// Usual names of main supplies. The first ones win if a macro has several.
const MAIN_POWER: [&str; 8] = [
    "vccd1", "vpwr", "vdd", "avdd", "dvdd", "vdd18", "vcc", "vddce",
];
const MAIN_GROUND: [&str; 7] = ["vssd1", "vgnd", "vss", "avss", "dvss", "gnd", "vsse"];
/// Connections of wells and of the substrate. They only set the voltage of the bulk below the transistors,
/// and mostly have no metal at all.
const BULK: [&str; 13] = [
    "vpb",
    "vnb",
    "vsub",
    "vsubs",
    "vwell",
    "vnw",
    "vpw",
    "nwell",
    "pwell",
    "sub",
    "substrate",
    "body",
    "bulk",
];

/// Whether wires can be connected on a layer: `met4`, `Metal4`, `TopMetal2` or `M4`, but neither a well nor
/// a local interconnect.
pub fn is_metal_layer(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let is_numbered = |rest: &str| rest.starts_with(|c: char| c.is_ascii_digit());
    name.starts_with("met")
        || name.starts_with("topmetal")
        || name.strip_prefix('m').is_some_and(is_numbered)
}

/// The names of global nets end with `!`.
fn plain(name: &str) -> String {
    name.trim_end_matches('!').to_ascii_lowercase()
}

pub(crate) fn is_bulk(name: &str) -> bool {
    BULK.contains(&plain(name).as_str())
}

/// Whether a pin has the name of a main supply, for files that do not tell what a pin is for.
pub(crate) fn is_main_power(name: &str) -> bool {
    MAIN_POWER.contains(&plain(name).as_str())
}

pub(crate) fn is_main_ground(name: &str) -> bool {
    MAIN_GROUND.contains(&plain(name).as_str())
}

/// Sorts the power pins, or the ground pins, of a macro so that the best one for a power grid comes first:
/// no connection of a well, on a layer for wires, and with the most usual name. Of other names, the
/// shortest one wins, as in `VDDX` and `VDDX_ARRAY`.
pub fn sort_supply_pins(pins: &mut [String], has_metal: impl Fn(&str) -> bool) {
    pins.sort_by_cached_key(|pin| {
        let name = plain(pin);
        // Names with another number come after all that are listed.
        let family = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
        let find = |names: &[&str]| {
            let position = |name: &str| names.iter().position(|main| *main == name);
            position(&name).or_else(|| Some(names.len() + position(family)?))
        };
        let rank = find(&MAIN_POWER).or_else(|| find(&MAIN_GROUND));
        // `Reverse`, because false comes first.
        (
            is_bulk(pin),
            Reverse(has_metal(pin)),
            rank.unwrap_or(usize::MAX),
            pin.len(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_supplies_come_first() {
        // Those with a `*` have no metal.
        let best = |pins: &[&str]| {
            let names = pins.iter().map(|pin| pin.trim_end_matches('*'));
            let mut names: Vec<String> = names.map(String::from).collect();
            sort_supply_pins(&mut names, |name| pins.contains(&name));
            names.remove(0)
        };
        for (pins, expected) in [
            (&["VPB*", "VPWR"][..], "VPWR"),
            (&["VNB*", "VGND"], "VGND"),
            // Also if the well can be reached, or the main supply cannot.
            (&["VPB", "VPWR"], "VPWR"),
            (&["VPB", "VPWR*"], "VPWR"),
            (&["VSUB", "BULK", "BODY", "AVSS"], "AVSS"),
            (&["VWELL", "VDDX"], "VDDX"),
            (&["VPB"], "VPB"),
            // What cannot be reached is no use, whatever its name.
            (&["VDD*", "VDDIO"], "VDDIO"),
            (&["VPWR*", "AVDD"], "AVDD"),
            (&["VCC", "VDD18", "DVDD", "AVDD", "vdd", "VPWR"], "VPWR"),
            (&["VCC", "VDD18", "DVDD", "AVDD", "vdd"], "vdd"),
            (&["VCC", "VDD18", "DVDD", "AVDD"], "AVDD"),
            (&["VCC", "VDD18"], "VDD18"),
            (&["GND", "DVSS", "AVSS", "VSS", "VGND"], "VGND"),
            (&["GND", "DVSS", "AVSS"], "AVSS"),
            (&["VDDARRAY!", "VDD!"], "VDD!"),
            (&["VDD33", "VCC"], "VCC"),
            (&["VPP", "VDD33"], "VDD33"),
            (&["VDDX_ARRAY", "VDDX"], "VDDX"),
            (&["VPP", "VHV"], "VPP"),
        ] {
            assert_eq!(best(pins), expected, "{pins:?}");
        }
    }

    #[test]
    fn wells_are_no_layers_for_wires() {
        for (layer, expected) in [
            ("met1", true),
            ("met5", true),
            ("Metal4", true),
            ("MetalTop", true),
            ("TopMetal2", true),
            ("metal10", true),
            ("M4", true),
            ("li1", false),
            ("nwell", false),
            ("pwell", false),
            ("mcon", false),
            ("poly", false),
        ] {
            assert_eq!(is_metal_layer(layer), expected, "{layer}");
        }
    }
}
