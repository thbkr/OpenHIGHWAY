//! Finds layouts that were drawn for another PDK than that of the project. Magic drops layers that it does
//! not know, and takes those that mean something else in its PDK for what they are there.

use openhighway_core::{CoreError, Result};
use openhighway_viz_core::gds_layers;
use openhighway_workspace::Workspace;
use std::collections::BTreeSet;

use crate::macro_files::MAX_LAYOUT_BYTES;
use crate::pdk::foundry_name;

/// Layers and datatypes that circuits are drawn on: wells, devices, contacts and wires.
struct Technology {
    /// How the names of its PDKs start.
    name: &'static str,
    layers: &'static [[u16; 2]],
}

#[rustfmt::skip]
const TECHNOLOGIES: [Technology; 3] = [
    Technology {
        name: "sky130",
        layers: &[
            [64, 20], [65, 20], [65, 44], [66, 20], [66, 44], [67, 20], [67, 44], [68, 20], [68, 44],
            [69, 20], [69, 44], [70, 20], [70, 44], [71, 20], [71, 44], [72, 20],
        ],
    },
    Technology {
        name: "gf180mcu",
        layers: &[
            [21, 0], [22, 0], [30, 0], [31, 0], [32, 0], [33, 0], [34, 0], [35, 0], [36, 0], [38, 0],
            [40, 0], [41, 0], [42, 0], [46, 0], [81, 0],
        ],
    },
    Technology {
        name: "ihp-sg13g2",
        layers: &[
            [1, 0], [5, 0], [6, 0], [8, 0], [10, 0], [14, 0], [19, 0], [29, 0], [30, 0], [31, 0],
            [49, 0], [50, 0], [66, 0], [67, 0], [125, 0], [126, 0], [133, 0], [134, 0],
        ],
    },
];
/// With fewer layers, there is nothing to tell from.
const MIN_LAYERS: usize = 3;

fn technology(pdk: &str) -> Option<&'static Technology> {
    let name = foundry_name(pdk)?;
    TECHNOLOGIES.iter().find(|t| name.starts_with(t.name))
}

/// What is wrong if most layers only exist in another PDK.
fn mismatch(layers: &BTreeSet<[u16; 2]>, pdk: &str) -> Option<String> {
    let own = technology(pdk)?;
    let used = |t: &Technology| -> Vec<[u16; 2]> {
        let known = t.layers.iter().filter(|layer| layers.contains(*layer));
        known.copied().collect()
    };
    let shared = used(own);
    let others = TECHNOLOGIES.iter().filter(|t| t.name != own.name);
    let (other, used) = others
        .map(|t| (t, used(t)))
        .max_by_key(|(_, used)| used.len())?;
    // The PDKs use a few numbers for different things.
    if used.len() < MIN_LAYERS || shared.len() * 3 > used.len() {
        return None;
    }
    let count = used.len();
    let list: Vec<String> = used
        .iter()
        .take(4)
        .map(|[l, d]| format!("{l}/{d}"))
        .collect();
    Some(format!(
        "it has {count} layers of {} (such as {}), but only {} of {}",
        other.name,
        list.join(", "),
        shared.len(),
        own.name
    ))
}

/// The technology in the second line of a `.mag` file.
fn mag_mismatch(start: &str, pdk: &str) -> Option<String> {
    let line = start.lines().nth(1)?;
    let name = line.strip_prefix("tech ")?.trim();
    let (drawn, own) = (technology(name)?, technology(pdk)?);
    (drawn.name != own.name).then(|| format!("its technology is {name}"))
}

/// Fails if a layout does not fit to the PDK of the project.
pub(super) fn check(workspace: &Workspace, path: &str, pdk: &str) -> Result<()> {
    let problem = if path.ends_with(".mag") {
        let start = workspace.read_start(path, 1024)?;
        mag_mismatch(&String::from_utf8_lossy(&start), pdk)
    } else {
        // Magic explains better what is wrong with a file that cannot be read.
        let layout = workspace.read_start(path, MAX_LAYOUT_BYTES)?;
        let layers = gds_layers(&layout).ok();
        layers.and_then(|layers| mismatch(&layers, pdk))
    };
    match problem {
        Some(problem) => Err(CoreError::Config(format!(
            "the layout '{path}' was drawn for another PDK than '{pdk}': {problem}. Choose the PDK of the layout in the project, or another layout"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers(list: &[[u16; 2]]) -> BTreeSet<[u16; 2]> {
        list.iter().copied().collect()
    }

    #[test]
    fn layouts_of_other_pdks_are_recognized() {
        let pdks = [("sky130hd", 0), ("gf180mcuD", 1), ("ihp-sg13g2", 2)];
        for (pdk, own) in pdks {
            for (i, drawn) in TECHNOLOGIES.iter().enumerate() {
                let problem = mismatch(&layers(drawn.layers), pdk);
                assert_eq!(problem.is_some(), i != own, "{pdk}: {problem:?}");
            }
        }
        // An NMOS transistor, with the numbers of ihp that are something else in gf180.
        let nmos = [[1, 0], [5, 0], [6, 0], [8, 0], [30, 0], [189, 4]];
        assert_eq!(mismatch(&layers(&nmos), "ihp-sg13g2"), None);
        assert_eq!(
            mismatch(&layers(&nmos), "gf180mcuD").unwrap(),
            "it has 5 layers of ihp-sg13g2 (such as 1/0, 5/0, 6/0, 8/0), but only 1 of gf180mcu"
        );
    }

    #[test]
    fn layouts_that_say_little_are_left_to_magic() {
        for list in [
            &[][..],
            &[[235, 4]],
            &[[8, 0], [10, 0]],
            &[[200, 1], [201, 1], [202, 1]],
        ] {
            assert_eq!(mismatch(&layers(list), "sky130A"), None, "{list:?}");
        }
        let all = [[1, 0], [5, 0], [6, 0], [8, 0]];
        assert_eq!(mismatch(&layers(&all), "tsmc65"), None);
    }

    #[test]
    fn magic_files_name_their_technology() {
        let mag = "magic\ntech gf180mcuD\nmagscale 1 5\n";
        assert_eq!(
            mag_mismatch(mag, "sky130A").as_deref(),
            Some("its technology is gf180mcuD")
        );
        assert_eq!(mag_mismatch(mag, "gf180mcuC"), None);
        assert_eq!(mag_mismatch("magic\ntech sky130B\n", "sky130hd"), None);
        assert_eq!(mag_mismatch("magic\ntech scmos\n", "sky130A"), None);
        assert_eq!(mag_mismatch("magic\n", "sky130A"), None);
    }
}
