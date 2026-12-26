//! Names of PDKs.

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
