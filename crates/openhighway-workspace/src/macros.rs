//! Finds the hard macros among files that a project is created from.

use openhighway_core::{MacroLefInfo, MacroPowerConfig};

use crate::lef::block_macros;
use crate::paths::has_extension;

/// Views of hard macros: outlines, layouts and timing.
pub(crate) fn is_macro_file(path: &str) -> bool {
    is_lef(path) || is_layout(path) || has_extension(path, &["lib"])
}

/// Layouts, also those that are still being drawn with Magic.
pub(crate) fn is_layout(path: &str) -> bool {
    has_extension(path, &["oas", "oasis", "mag"]) || is_gdsii(path)
}

fn is_gdsii(path: &str) -> bool {
    has_extension(path, &["gds", "gdsii"])
}

/// Layouts that the checks of analog circuits can use, which are made with Magic. It reads no OASIS files.
pub(crate) fn is_analog_layout(path: &str) -> bool {
    has_extension(path, &["gds", "mag"])
}

pub(crate) fn is_lef(path: &str) -> bool {
    has_extension(path, &["lef"])
}

/// A macro and the positions of its files.
#[derive(Debug, PartialEq)]
pub(crate) struct Found {
    pub(crate) name: String,
    pub(crate) lef: usize,
    pub(crate) gds: Option<usize>,
    pub(crate) lib: Option<usize>,
    pub(crate) power: Option<MacroPowerConfig>,
}

/// Name of a file without its extension.
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// What comes after the name of a macro in the name of a file, such as `_TT_1p8V_25C`. None if it is the
/// file of something else.
fn corner<'a>(stem: &'a str, name: &str) -> Option<&'a str> {
    let is_same = stem.get(..name.len())?.eq_ignore_ascii_case(name);
    let rest = &stem[name.len()..];
    (is_same && !rest.starts_with(|c: char| c.is_ascii_alphanumeric())).then_some(rest)
}

/// Typical conditions come first, and then the highest voltage, which cells are usually made for.
fn preference(corner: &str) -> (bool, bool, std::cmp::Reverse<u32>) {
    let corner = corner.to_ascii_lowercase();
    let mut words = corner.split(|c: char| !c.is_ascii_alphanumeric());
    let is_typical = words.any(|word| ["tt", "typ", "typical", "nom"].contains(&word));
    let is_warm = corner
        .split('_')
        .any(|word| word.starts_with("25c") || word == "025c");
    let voltage = corner.split('_').find_map(|word| {
        let (volts, rest) = word.split_once(['v', 'p'])?;
        let millivolts: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let millivolts = format!("{millivolts:0<3}").get(..3)?.parse::<u32>().ok()?;
        Some(volts.parse::<u32>().ok()?.min(100) * 1000 + millivolts)
    });
    let voltage = std::cmp::Reverse(voltage.unwrap_or(0));
    (!is_typical, !is_warm, voltage)
}

/// The main supply is the first one, such as `VDD!` before `VDDARRAY!`.
fn power(info: &MacroLefInfo) -> Option<MacroPowerConfig> {
    Some(MacroPowerConfig {
        vdd_pin: info.power_pins.first()?.clone(),
        gnd_pin: info.ground_pins.first()?.clone(),
        connect_pdn: true,
    })
}

/// The macros in LEF files, each with the layout and the timing library that are named like it. `files`
/// has a path and a text for each, which only LEF files need. The first of several macros of one name
/// counts. Not all flows can add a macro from an OASIS file to a chip, so it does not get one.
pub(crate) fn find_macros(files: &[(&str, &str)]) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    for (lef, (path, text)) in files.iter().enumerate().filter(|(_, file)| is_lef(file.0)) {
        for info in block_macros(text) {
            if found.iter().any(|other| other.name == info.macro_name) {
                continue;
            }
            let layouts = |name: &str| {
                let mut files = files.iter();
                files.position(|(gds, _)| is_gdsii(gds) && stem(gds).eq_ignore_ascii_case(name))
            };
            found.push(Found {
                gds: layouts(&info.macro_name).or_else(|| layouts(stem(path))),
                lib: None,
                lef,
                power: power(&info),
                name: info.macro_name,
            });
        }
    }
    let libraries = files.iter().enumerate();
    let mut libraries: Vec<(usize, &str)> = libraries
        .filter(|(_, (path, _))| has_extension(path, &["lib"]))
        .map(|(i, (path, _))| (i, stem(path)))
        .collect();
    libraries.sort_by_key(|(_, stem)| *stem);
    let names: Vec<String> = found.iter().map(|found| found.name.clone()).collect();
    for macro_ in &mut found {
        let own = libraries.iter().filter_map(|(i, stem)| {
            let rest = corner(stem, &macro_.name)?;
            // `ram_big_tt` belongs to `ram_big`, not to `ram`.
            let is_other =
                |name: &String| name.len() > macro_.name.len() && corner(stem, name).is_some();
            (!names.iter().any(is_other)).then_some((preference(rest), *i))
        });
        macro_.lib = own
            .min_by_key(|(preference, _)| *preference)
            .map(|(_, i)| i);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lef(name: &str, class: &str) -> String {
        format!(
            "MACRO {name}\n CLASS {class} ;\n SIZE 9 BY 9 ;\n PIN VDDARRAY!\n USE POWER ;\n END VDDARRAY!\n \
             PIN VDD!\n USE POWER ;\n END VDD!\n PIN VSS!\n USE GROUND ;\n END VSS!\nEND {name}\n"
        )
    }

    #[test]
    fn layouts_have_many_formats() {
        for name in [
            "a.gds",
            "a.gdsii",
            "a.oas",
            "a.oasis",
            "a.mag",
            "ip/A.OAS",
            "b.v1.Oasis",
        ] {
            assert!(is_layout(name) && is_macro_file(name), "{name}");
        }
        for name in [
            "a.lef",
            "a.lib",
            "a.def",
            "a.oas.gz",
            "oas",
            "a.oas/b.v",
            "aoas",
            "",
        ] {
            assert!(!is_layout(name), "{name}");
        }
    }

    #[test]
    fn macros_are_made_of_gdsii() {
        let lefs = [lef("ram", "BLOCK"), lef("pll", "BLOCK")];
        let files = [
            ("ip/ram.lef", lefs[0].as_str()),
            ("ip/ram.oas", ""),
            ("ip/pll.lef", &lefs[1]),
            ("ip/pll.oasis", ""),
            ("ip/pll.gdsii", ""),
        ];
        let found = find_macros(&files);
        let layouts: Vec<_> = found.iter().map(|m| (m.lef, m.gds)).collect();
        assert_eq!(layouts, [(0, None), (2, Some(4))]);
    }

    #[test]
    fn views_belong_to_the_macro_in_their_name() {
        let ram = lef("ram", "BLOCK");
        // One file with several, in which the cells of a library do not count.
        let more = lef("ram_big", "BLOCK") + &lef("inv_1", "CORE") + &lef("pll", "BLOCK");
        let files = [
            ("ip/ram.gds", ""),
            ("ip/ram_ss_1p08V_125C.lib", ""),
            ("ip/ram_typ_1p20V_25C.lib", ""),
            ("ip/ram_big_tt_025C_1v80.lib", ""),
            ("ip/ram_big__tt_025C_5v00.lib", ""),
            ("ip/ram_big__tt_125C_5v00.lib", ""),
            ("ip/ram.lef", ram.as_str()),
            ("old/ram.lef", &ram),
            ("ip/more.lef", &more),
            ("ip/PLL.gds", ""),
            ("ip/more.gds", ""),
            ("tech.lef", "LAYER met1 TYPE ROUTING ; END met1"),
            ("broken.lef", "MACRO x"),
        ];
        let found = find_macros(&files);
        let views: Vec<_> = found
            .iter()
            .map(|m| (m.name.as_str(), m.lef, m.gds, m.lib))
            .collect();
        assert_eq!(
            views,
            [
                ("ram", 6, Some(0), Some(2)),
                ("ram_big", 8, Some(10), Some(4)),
                ("pll", 8, Some(9), None),
            ]
        );
        let power = found[0].power.as_ref().unwrap();
        assert_eq!(
            (power.vdd_pin.as_str(), power.gnd_pin.as_str()),
            ("VDD!", "VSS!")
        );
    }
}
