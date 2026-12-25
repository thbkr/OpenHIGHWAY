//! What the cells of a PDK are for, as declared in `schemas/pdk/*.yaml`.

use openhighway_core::{CoreError, Result};
use openhighway_workspace::Workspace;
use serde::Deserialize;
use std::path::Path;

/// Descriptors of the supported PDKs.
const INCLUDED: [&str; 3] = [
    include_str!("../../../schemas/pdk/sky130hd.yaml"),
    include_str!("../../../schemas/pdk/asap7.yaml"),
    include_str!("../../../schemas/pdk/ihp-sg13g2.yaml"),
];
/// Descriptors of other PDKs, or better ones for these, in the workspace.
const DIRECTORY: &str = "schemas/pdk";

/// The part of a descriptor that matters here.
#[derive(Debug, Default, Deserialize)]
struct Descriptor {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    cell_categories: CellCategories,
    #[serde(default)]
    manufacturable: Option<bool>,
}

impl Descriptor {
    /// That of a PDK, if anybody declared one. A descriptor in the workspace goes first.
    fn load(workspace_root: &Path, pdk: &str) -> Result<Option<Self>> {
        let is_pdk = |descriptor: &Self| {
            let mut names = std::iter::once(&descriptor.id).chain(&descriptor.aliases);
            names.any(|name| name.eq_ignore_ascii_case(pdk))
        };
        for (path, text) in files_of_workspace(workspace_root) {
            let descriptor = parse(&text)
                .map_err(|e| CoreError::Config(format!("'{path}' is not a PDK descriptor: {e}")))?;
            if is_pdk(&descriptor) {
                return Ok(Some(descriptor));
            }
        }
        let included = INCLUDED.iter().filter_map(|text| parse(text).ok());
        Ok(included.into_iter().find(is_pdk))
    }
}

/// Whether a foundry can manufacture designs for a PDK, if its descriptor says so.
pub fn is_manufacturable(workspace_root: &Path, pdk: &str) -> Option<bool> {
    Descriptor::load(workspace_root, pdk.trim())
        .ok()??
        .manufacturable
}

/// Patterns for the names of cells. A cell that matches several has the first of the categories.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct CellCategories {
    sequential: Vec<String>,
    r#macro: Vec<String>,
    buffer: Vec<String>,
    other: Vec<String>,
    combinational: Vec<String>,
}

impl CellCategories {
    /// Those of a PDK. Empty if nobody declared any. A descriptor in the workspace goes first.
    pub(crate) fn load(workspace_root: &Path, pdk: &str) -> Result<Self> {
        let descriptor = Descriptor::load(workspace_root, pdk)?;
        Ok(descriptor.unwrap_or_default().cell_categories)
    }

    pub(crate) fn of(&self, cell: &str) -> Option<&'static str> {
        let cell = cell.trim_start_matches('\\').to_ascii_lowercase();
        let categories = [
            ("sequential", &self.sequential),
            ("macro", &self.r#macro),
            ("buffer", &self.buffer),
            ("other", &self.other),
            ("combinational", &self.combinational),
        ];
        let mut categories = categories.into_iter();
        let is_match =
            |pattern: &String| matches(pattern.to_ascii_lowercase().as_bytes(), cell.as_bytes());
        let found = categories.find(|(_, patterns)| patterns.iter().any(is_match));
        found.map(|(category, _)| category)
    }
}

fn parse(text: &str) -> std::result::Result<Descriptor, serde_norway::Error> {
    serde_norway::from_str(text)
}

fn files_of_workspace(root: &Path) -> Vec<(String, String)> {
    let Ok(workspace) = Workspace::open(root) else {
        return vec![];
    };
    // Usually, there is no such directory.
    let entries = workspace.tree(DIRECTORY).unwrap_or_default().into_iter();
    let is_yaml = |path: &str| path.ends_with(".yaml") || path.ends_with(".yml");
    let paths = entries.map(|e| e.path).filter(|path| is_yaml(path));
    let texts = paths.filter_map(|path| Some((workspace.read_lossy(&path).ok()?, path)));
    texts.map(|(text, path)| (path, text)).collect()
}

/// `*` is any text, and `?` one character.
fn matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // Where to continue if what follows the last star does not match.
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if *c == b'?' || *c == text[t] => (p, t) = (p + 1, t + 1),
            _ => match star {
                Some((position, start)) => {
                    star = Some((position, start + 1));
                    (p, t) = (position + 1, start + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn included_descriptors_agree_with_the_names() {
        for text in INCLUDED {
            let descriptor = parse(text).unwrap();
            assert!(
                !descriptor.cell_categories.sequential.is_empty(),
                "{}",
                descriptor.id
            );
        }
        let none = Path::new("/none");
        let of = |pdk: &str, cell: &str| CellCategories::load(none, pdk).unwrap().of(cell);
        for (pdk, cell, category) in [
            ("sky130hd", "sky130_fd_sc_hd__sdfrtp_1", Some("sequential")),
            ("sky130A", "sky130_fd_sc_hd__dfxtp_1", Some("sequential")),
            ("sky130hd", "sky130_fd_sc_hd__dlxtp_1", Some("sequential")),
            (
                "sky130hd",
                "sky130_fd_sc_hd__dlclkp_1",
                Some("combinational"),
            ),
            ("sky130hd", "sky130_fd_sc_hd__dlygate4sd3_1", Some("buffer")),
            ("sky130hd", "sky130_sram_1rw1r_44x64_8", Some("macro")),
            ("sky130hd", "sky130_fd_sc_hd__nand2_1", None),
            ("asap7", "DFFHQNx1_ASAP7_75t_R", Some("sequential")),
            ("asap7", "BUFx2_ASAP7_75t_R", Some("buffer")),
            ("ihp-sg13g2", "sg13g2_dfrbp_1", Some("sequential")),
            ("ihp-sg13g2", "RM_IHPSG13_1P_256x48", Some("macro")),
            ("nangate45", "DFF_X1", None),
        ] {
            assert_eq!(of(pdk, cell), category, "{pdk} {cell}");
            if let Some(category) = category {
                assert_eq!(crate::yosys::category(cell), category, "{cell}");
            }
        }
    }

    #[test]
    fn descriptors_tell_what_can_be_manufactured() {
        let none = Path::new("/none");
        for (pdk, expected) in [
            ("sky130hd", Some(true)),
            ("sky130A", Some(true)),
            ("ihp-sg13g2", Some(true)),
            ("asap7", Some(false)),
            ("nangate45", None),
        ] {
            assert_eq!(is_manufacturable(none, pdk), expected, "{pdk}");
        }
    }

    #[test]
    fn patterns_are_for_whole_names() {
        for (pattern, text, expected) in [
            ("a*c", "abbc", true),
            ("a*c", "abcb", false),
            ("a*b*c", "aXbXbc", true),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("*", "", true),
            ("", "a", false),
            ("abc", "abcd", false),
        ] {
            assert_eq!(
                matches(pattern.as_bytes(), text.as_bytes()),
                expected,
                "{pattern}"
            );
        }
    }
}
