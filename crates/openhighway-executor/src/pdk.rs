//! Names of PDKs.

pub(crate) use openhighway_workspace::foundry_name;

/// Names that the PDK of a project can have in the directories of open_pdks, the best one first.
/// Empty if it cannot be a name.
pub(crate) fn pdk_names(pdk: &str) -> Vec<String> {
    let pdk = pdk.trim();
    let in_names = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
    let is_name = !pdk.is_empty() && !pdk.starts_with(['.', '-']) && pdk.chars().all(in_names);
    // The project may name a platform of ORFS instead.
    let foundry = foundry_name(pdk).filter(|name| *name != pdk);
    let names = is_name.then_some(pdk).into_iter().chain(foundry);
    names.map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_configured_name_goes_first() {
        assert_eq!(pdk_names("gf180mcuC"), ["gf180mcuC", "gf180mcuD"]);
        assert_eq!(pdk_names(" sky130A "), ["sky130A"]);
        assert_eq!(pdk_names("sky130hd"), ["sky130hd", "sky130A"]);
        assert_eq!(pdk_names("my_pdk"), ["my_pdk"]);
        for name in ["", "..", "a b", "-x"] {
            assert!(pdk_names(name).is_empty(), "{name}");
        }
    }
}
