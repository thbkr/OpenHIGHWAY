//! Names of PDKs, and their files on this computer.

use openhighway_runtime::installed_locations;
use std::path::{Path, PathBuf};

/// Where open_pdks, Ciel and Volare put PDKs, the best one first.
const PDK_ROOTS: [&str; 6] = [
    "%PDK_ROOT%",
    "%HOME%/.ciel",
    "%HOME%/.volare",
    r"%USERPROFILE%\.ciel",
    "/usr/local/share/pdk",
    "/usr/share/pdk",
];

/// What the tools of open_pdks call the PDK of a project, which may be named like a platform of
/// ORFS. None if there are no files for Magic and Netgen.
pub fn foundry_name(pdk: &str) -> Option<&'static str> {
    let name = pdk.trim().to_ascii_lowercase();
    match name.as_str() {
        "sky130b" => Some("sky130B"),
        name if name.starts_with("sky130") => Some("sky130A"),
        name if name.starts_with("gf180") => Some("gf180mcuD"),
        name if name.starts_with("ihp-sg13g2") || name.starts_with("sg13g2") => Some("ihp-sg13g2"),
        _ => None,
    }
}

/// The nominal supply in V of the devices that most circuits in a PDK are made of. Those for the pads of
/// sky130 and ihp-sg13g2 need 3.3 V or more, which a project has to tell.
pub fn usual_supply_v(pdk: &str) -> f64 {
    let name = pdk.trim().to_ascii_lowercase();
    if name.starts_with("gf180") {
        3.3
    } else if name.starts_with("ihp-") || name.starts_with("sg13") {
        // The cells are characterized at 1.08 V, 1.2 V and 1.32 V.
        1.2
    } else if name.starts_with("asap7") {
        // The fast corner, which ORFS uses unless a project says otherwise, has 0.77 V.
        0.7
    } else if name.starts_with("nangate45") || name.starts_with("freepdk45") {
        1.1
    } else {
        1.8
    }
}

/// Names that the PDK of a project can have in the directories of open_pdks, the best one first.
/// Empty if it cannot be a name.
pub fn pdk_names(pdk: &str) -> Vec<String> {
    let pdk = pdk.trim();
    let in_names = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
    let is_name = !pdk.is_empty() && !pdk.starts_with(['.', '-']) && pdk.chars().all(in_names);
    // The project may name a platform of ORFS instead.
    let foundry = foundry_name(pdk).filter(|name| *name != pdk);
    let names = is_name.then_some(pdk).into_iter().chain(foundry);
    names.map(String::from).collect()
}

/// Directories on this computer that can contain PDKs.
pub(crate) fn pdk_roots() -> Vec<PathBuf> {
    // Tools may be started in another directory.
    let roots = installed_locations(&PDK_ROOTS).into_iter();
    roots
        .map(|root| std::path::absolute(&root).unwrap_or(root))
        .collect()
}

/// Settings of a PDK for one tool.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PdkFile {
    pub(crate) path: PathBuf,
    pub(crate) root: PathBuf,
    /// Of the PDK.
    pub(crate) name: String,
}

/// Looks for a file of the first PDK that has it. `find` gets the directory with the files for tools, and
/// the name of the PDK.
pub(crate) fn find_pdk_file(
    pdk: &str,
    roots: &[PathBuf],
    find: impl Fn(&Path, &str) -> Option<PathBuf>,
) -> Option<PdkFile> {
    pdk_names(pdk).into_iter().find_map(|name| {
        roots.iter().find_map(|root| {
            let path = find(&root.join(&name).join("libs.tech"), &name)?;
            Some(PdkFile {
                path,
                root: root.clone(),
                name: name.clone(),
            })
        })
    })
}

/// The file of a directory that is called like the PDK. Some PDKs use another name for it, but then there is
/// only one.
pub(crate) fn named_file(directory: &Path, name: &str, extension: &str) -> Option<PathBuf> {
    let path = directory.join(format!("{name}.{extension}"));
    if path.is_file() {
        return Some(path);
    }
    let entries = std::fs::read_dir(directory).ok()?;
    let mut others = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == extension) && path.is_file());
    let only = others.next()?;
    others.next().is_none().then_some(only)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Fixture;

    #[test]
    fn platforms_have_a_foundry_pdk() {
        for name in ["sky130hd", "sky130hs", "sky130A", " SKY130hd "] {
            assert_eq!(foundry_name(name), Some("sky130A"), "{name}");
        }
        assert_eq!(foundry_name("sky130B"), Some("sky130B"));
        for name in ["gf180", "gf180mcuD"] {
            assert_eq!(foundry_name(name), Some("gf180mcuD"), "{name}");
        }
        assert_eq!(foundry_name("ihp-sg13g2"), Some("ihp-sg13g2"));
        for name in ["nangate45", "asap7", "", "tsmc65"] {
            assert_eq!(foundry_name(name), None, "{name}");
        }
    }

    #[test]
    fn pdks_have_a_usual_supply() {
        let cases = [
            ("sky130A", 1.8),
            ("sky130hd", 1.8),
            ("gf180mcuD", 3.3),
            ("gf180", 3.3),
            ("ihp-sg13g2", 1.2),
            (" IHP-SG13G2 ", 1.2),
            ("ihp-sg13cmos5l", 1.2),
            ("asap7", 0.7),
            ("nangate45", 1.1),
            ("my_pdk", 1.8),
        ];
        for (pdk, volts) in cases {
            assert_eq!(usual_supply_v(pdk), volts, "{pdk}");
        }
    }

    #[test]
    fn the_configured_name_goes_first() {
        assert_eq!(pdk_names("gf180mcuC"), ["gf180mcuC", "gf180mcuD"]);
        assert_eq!(pdk_names(" sky130A "), ["sky130A"]);
        assert_eq!(pdk_names("sky130hd"), ["sky130hd", "sky130A"]);
        assert_eq!(pdk_names("my_pdk"), ["my_pdk"]);
        for name in ["", "..", "a b", "-x", "../sky130A"] {
            assert!(pdk_names(name).is_empty(), "{name}");
        }
    }

    #[test]
    fn files_of_a_pdk_are_found_in_the_first_directory_that_has_them() {
        let fixture = Fixture::new();
        let roots = ["none", "a", "b"].map(|name| fixture.root.join(name));
        fixture.put("a/sky130A/libs.tech/klayout/tech/sky130A.lyp", "");
        fixture.put("b/sky130A/libs.tech/klayout/tech/sky130A.lyp", "");
        fixture.put("b/sky130A/libs.tech/magic/sky130A.magicrc", "");
        fixture.put("b/sky130B/libs.tech/magic/sky130B.magicrc", "");
        let find = |pdk: &str, directory: &str, extension: &str| {
            find_pdk_file(pdk, &roots, |tech, name| {
                named_file(&tech.join(directory), name, extension)
            })
        };
        let layers = find("sky130hd", "klayout/tech", "lyp").unwrap();
        assert_eq!(
            (layers.root, layers.name),
            (roots[1].clone(), "sky130A".into())
        );
        let settings = find("sky130hd", "magic", "magicrc").unwrap();
        assert_eq!(settings.root, roots[2]);
        assert_eq!(find("sky130B", "magic", "magicrc").unwrap().name, "sky130B");
        assert_eq!(find("gf180", "magic", "magicrc"), None);
        assert_eq!(find("../a/sky130A", "magic", "magicrc"), None);

        // This is how it is called there.
        fixture.put("a/gf180mcuD/libs.tech/klayout/tech/gf180mcu.lyp", "");
        fixture.put("a/gf180mcuD/libs.tech/klayout/tech/gf180mcu.lyt", "");
        let layers = find("gf180", "klayout/tech", "lyp").unwrap();
        assert!(layers.path.ends_with("gf180mcu.lyp"));
        // It is not clear which one.
        fixture.put("a/gf180mcuD/libs.tech/klayout/tech/other.lyp", "");
        assert_eq!(find("gf180", "klayout/tech", "lyp"), None);
    }
}
