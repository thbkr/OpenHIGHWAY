//! Looks into the netlist of the analog part, and changes it so that a co-simulation can include it.

use openhighway_core::{CoreError, Result};
use openhighway_workspace::Workspace;
use std::collections::{BTreeSet, VecDeque};

use super::{MAX_CIRCUIT_BYTES, PDK_LINK};
use crate::spice::{Statement, is_model_file, pdk_file, resolve_include, statements};

/// What matters about a netlist and the files that it includes.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Contents {
    /// Files of the workspace, the netlist first.
    pub(super) files: Vec<String>,
    /// Some files are not in the workspace, so that there may be more of everything below.
    pub(super) is_partial: bool,
    /// Words of the devices outside of subcircuits in lower case, among them all nodes.
    pub(super) names: BTreeSet<String>,
    /// Cells and models of devices that are used, in lower case.
    pub(super) used: BTreeSet<String>,
    /// Those that are defined.
    pub(super) defined: BTreeSet<String>,
    /// It loads the models of the PDK itself.
    pub(super) loads_models: bool,
    /// It sets the parameter `VDD`.
    pub(super) sets_vdd: bool,
    /// Only the results that it asks for are saved.
    pub(super) has_save: bool,
}

/// The words of a statement, which are separated by more than spaces: `B1 a 0 V=V(in)*2`
fn words(statement: &str) -> impl Iterator<Item = &str> {
    let words = statement.split(|c: char| c.is_whitespace() || "(),={}'\"".contains(c));
    words.filter(|word| !word.is_empty())
}

/// The file that a statement loads, and the section of it unless it is all of it.
fn loaded_file(statement: &str) -> Option<(&str, Option<&str>)> {
    let (card, rest) = statement.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    let (file, after) = match rest.strip_prefix(['"', '\'']) {
        Some(quoted) => quoted.split_once(['"', '\''])?,
        None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
    };
    let section = after.split_whitespace().next();
    let loaded = match card.to_ascii_lowercase().as_str() {
        ".include" | ".inc" => Some((file, None)),
        // Without a section, it is the start of one.
        ".lib" => section.map(|section| (file, Some(section))),
        _ => None,
    };
    loaded.filter(|(file, _)| !file.is_empty())
}

/// Finds a file that another one of the workspace includes: next to it, or else in the workspace.
fn find(workspace: &Workspace, from: &str, file: &str) -> Option<String> {
    let mut candidates = [resolve_include(from, file), file.to_string()].into_iter();
    candidates.find(|path| !path.starts_with('/') && workspace.read_start(path, 1).is_ok())
}

/// The cell or model that a device is an instance of, in lower case.
fn cell_of(statement: &Statement) -> Option<String> {
    let kind = statement.text.chars().next()?.to_ascii_lowercase();
    // Nodes, after which the name of the model follows.
    let nodes = match kind {
        'x' => return statement.instance_of(),
        'd' => 2,
        'j' | 'z' | 'q' => 3,
        'm' => 4,
        _ => return None,
    };
    let words = statement.text.split_whitespace().skip(1 + nodes);
    let mut words = words.take_while(|word| !word.contains('='));
    let model = match kind {
        // The substrate may come first.
        'q' => words.find(|word| word.starts_with(|c: char| c.is_ascii_alphabetic())),
        _ => words.next(),
    };
    model.map(str::to_ascii_lowercase)
}

impl Contents {
    /// Reads a netlist and everything that it includes. `models` are the names of the files with the
    /// models of the PDK.
    pub(super) fn read(workspace: &Workspace, path: &str, text: &str, models: &[String]) -> Self {
        let mut found = Self::default();
        found.follow(workspace, path, text, models);
        found
    }

    /// Adds the definitions of another netlist, which has nothing else.
    pub(super) fn add_library(
        &mut self,
        workspace: &Workspace,
        path: &str,
        text: &str,
        models: &[String],
    ) {
        let (loads_models, sets_vdd) = (self.loads_models, self.sets_vdd);
        self.follow(workspace, path, text, models);
        // The circuit and the co-simulation decide about them.
        (self.loads_models, self.sets_vdd) = (loads_models, sets_vdd);
    }

    fn follow(&mut self, workspace: &Workspace, path: &str, text: &str, models: &[String]) {
        let mut waiting = VecDeque::from([(path.to_string(), Some(text.to_string()))]);
        while let Some((path, text)) = waiting.pop_front() {
            if self.files.contains(&path) {
                continue;
            }
            let text = text.or_else(|| {
                let bytes = workspace.read_start(&path, MAX_CIRCUIT_BYTES).ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            });
            for file in self.scan(&text.unwrap_or_default()) {
                if is_model_file(&file, models) {
                    self.loads_models = true;
                } else if let Some(file) = find(workspace, &path, &file) {
                    waiting.push_back((file, None));
                } else {
                    self.is_partial = true;
                }
            }
            self.files.push(path);
        }
    }

    /// Cells and models of devices that are used but not defined, in lower case.
    pub(super) fn undefined(&self) -> BTreeSet<String> {
        self.used.difference(&self.defined).cloned().collect()
    }

    /// Adds what one file contains. Returns the files that it includes.
    fn scan(&mut self, text: &str) -> Vec<String> {
        let mut included = Vec::new();
        let (mut depth, mut in_control) = (0u32, false);
        for statement in statements(text) {
            let mut words = words(&statement.text);
            let card = words.next().unwrap_or_default().to_ascii_lowercase();
            match card.as_str() {
                ".control" => in_control = true,
                ".endc" => in_control = false,
                _ if in_control => {}
                ".subckt" => {
                    depth += 1;
                    self.defined
                        .extend(words.next().map(str::to_ascii_lowercase));
                }
                ".ends" => depth = depth.saturating_sub(1),
                ".model" => self
                    .defined
                    .extend(words.next().map(str::to_ascii_lowercase)),
                ".save" => self.has_save = true,
                ".param" if depth == 0 => {
                    self.sets_vdd |= words.any(|word| word.eq_ignore_ascii_case("vdd"));
                }
                ".include" | ".inc" | ".lib" => {
                    included.extend(loaded_file(&statement.text).map(|(file, _)| file.into()));
                }
                _ if card.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                    self.used.extend(cell_of(&statement));
                    if depth == 0 {
                        self.names.extend(words.map(str::to_ascii_lowercase));
                    }
                }
                _ => {}
            }
        }
        included
    }

    /// The nodes of the bits of a bus, the lowest one first. Both notations are common: `dac_0` and
    /// `dac[0]`.
    pub(super) fn nodes(&self, node: &str, width: u32) -> Vec<String> {
        if width == 1 {
            return vec![node.into()];
        }
        let name = node.to_ascii_lowercase();
        let in_brackets = (0..width).any(|bit| self.names.contains(&format!("{name}[{bit}]")));
        let bits = (0..width).map(|bit| match in_brackets {
            true => format!("{node}[{bit}]"),
            false => format!("{node}_{bit}"),
        });
        bits.collect()
    }

    /// Whether a node may exist. Those inside of subcircuits have a name with a dot.
    pub(super) fn may_have(&self, node: &str) -> bool {
        self.is_partial || node.contains('.') || self.names.contains(&node.to_ascii_lowercase())
    }
}

/// How a netlist has to be changed.
pub(super) struct Changes<'a> {
    /// Where the changed netlist goes, relative to the workspace.
    pub(super) dir: &'a str,
    /// Files with models whose lines are taken out, because the co-simulation loads them.
    pub(super) replaced: &'a [String],
}

impl Changes<'_> {
    /// Takes out what would keep a netlist from being a part of another one: its `.control` section,
    /// which would run simulations of its own, and the models of a fixed corner. None if nothing
    /// has to be changed. The second value tells the user what was left out.
    pub(super) fn apply(
        &self,
        workspace: &Workspace,
        path: &str,
        text: &str,
    ) -> Option<(String, Vec<String>)> {
        let (changed, has_control, has_models) = self.rewrite(workspace, path, text);
        let mut notes = Vec::new();
        if has_control {
            notes.push(format!(
                "The `.control` section of '{path}' was left out, because the co-simulation runs a transient analysis of its own. Measurements have to be `.meas` cards."
            ));
        }
        if has_models {
            notes.push(format!(
                "'{path}' loads device models of the PDK itself. Those of the chosen corner were used instead."
            ));
        }
        (has_control || has_models).then_some((changed, notes))
    }

    /// The netlist for the other directory, and whether a `.control` section and models were taken out.
    pub(super) fn rewrite(
        &self,
        workspace: &Workspace,
        path: &str,
        text: &str,
    ) -> (String, bool, bool) {
        let (mut has_control, mut has_models) = (false, false);
        let mut in_control = false;
        let mut changed = format!("* Generated by OpenHIGHWAY from {path}\n");
        for line in text.lines() {
            let word = line.split_whitespace().next().unwrap_or_default();
            if word.eq_ignore_ascii_case(".control") {
                (has_control, in_control) = (true, true);
            }
            changed += &if in_control {
                format!("* {line}")
            } else {
                match loaded_file(line.trim_start()) {
                    Some((file, _)) if is_model_file(file, self.replaced) => {
                        has_models = true;
                        format!("* loaded by the co-simulation: {line}")
                    }
                    // It is included from another directory now.
                    Some((file, section)) => match (find(workspace, path, file), section) {
                        (Some(file), None) => {
                            format!(".include \"{}\"", path_from(self.dir, &file))
                        }
                        (Some(file), Some(section)) => {
                            format!(".lib \"{}\" {section}", path_from(self.dir, &file))
                        }
                        // Exported schematics can have variables. The PDK is only linked for its models.
                        (None, section) if !self.replaced.is_empty() => {
                            match (pdk_file(file, PDK_LINK), section) {
                                (Some(file), None) => format!(".include \"{file}\""),
                                (Some(file), Some(section)) => format!(".lib \"{file}\" {section}"),
                                (None, _) => line.into(),
                            }
                        }
                        (None, _) => line.into(),
                    },
                    None => line.into(),
                }
            };
            changed.push('\n');
            in_control &= !word.eq_ignore_ascii_case(".endc");
        }
        (changed, has_control, has_models)
    }
}

/// Path of a file for a netlist in a directory. Both are relative to the workspace.
pub(super) fn path_from(dir: &str, path: &str) -> String {
    match path.strip_prefix(dir).and_then(|p| p.strip_prefix('/')) {
        _ if path.starts_with('/') => path.into(),
        Some(inside) => inside.into(),
        None => format!("{}{path}", "../".repeat(dir.split('/').count())),
    }
}

/// Fails unless a text can be a node in a generated netlist.
pub(super) fn check_node(node: &str, pin: &str) -> Result<()> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || "_.#[]<>:/+-".contains(c);
    let problem = if node.is_empty() || !node.chars().all(is_name) {
        "is not the name of a node"
    } else if ["0", "gnd"].iter().any(|g| node.eq_ignore_ascii_case(g)) {
        "is the ground, which cannot be a signal"
    } else {
        return Ok(());
    };
    Err(CoreError::Config(format!(
        "the bridge of '{pin}' cannot be connected: '{node}' {problem}"
    )))
}

#[cfg(test)]
mod tests {
    use super::super::tests::Dir;
    use super::*;

    const NETLIST: &str = "\
* Sensor front end
.include parts/dac.inc
.lib \"/pdk/libs.tech/ngspice/models.lib\" tt
.param VDD=1.8
Vin vin 0 1.0
Bcmp comp 0 V = V(vin) > V(vdac) ? 1.8 : 0
Xdac dac[0] dac[1] vdac dac2
M1 x vin 0 0 nch W=1u
Q1 c b 0 npn_model
.save v(vdac)
.control
tran 1n 1u
Rnot not_a_node 0 1k
.endc
.end
";

    #[test]
    fn netlists_are_read_with_what_they_include() {
        let part = ".subckt dac2 a b out\nR1 a out 2k\nX2 b out other\n.ends\n";
        let dir = Dir::new("contents", &[("ana/parts/dac.inc", part)]);
        let workspace = Workspace::open(&dir.0).unwrap();
        let models = ["models.lib".to_string()];
        let found = Contents::read(&workspace, "ana/top.spice", NETLIST, &models);
        assert_eq!(found.files, ["ana/top.spice", "ana/parts/dac.inc"]);
        assert!(found.loads_models && found.sets_vdd && found.has_save && !found.is_partial);
        assert_eq!(
            Vec::from_iter(found.undefined()),
            ["nch", "npn_model", "other"]
        );
        assert!(found.may_have("VDAC") && found.may_have("xdac.n1"));
        assert!(!found.may_have("not_a_node") && !found.may_have("a"));
        assert_eq!(found.nodes("dac", 2), ["dac[0]", "dac[1]"]);
        assert_eq!(found.nodes("code", 2), ["code_0", "code_1"]);
        assert_eq!(found.nodes("comp", 1), ["comp"]);

        // Files of other places may have more nodes.
        let found = Contents::read(&workspace, "top.spice", NETLIST, &[]);
        assert!(found.is_partial && found.may_have("anything"));
    }

    #[test]
    fn netlists_lose_what_the_cosimulation_does() {
        let dir = Dir::new("changes", &[("ana/parts/dac.inc", "")]);
        let workspace = Workspace::open(&dir.0).unwrap();
        let changes = Changes {
            dir: ".openhighway-work/p/cosim",
            replaced: &["models.lib".into()],
        };
        let changed = changes.apply(&workspace, "ana/top.spice", NETLIST);
        let (text, notes) = changed.unwrap();
        assert_eq!(notes.len(), 2, "{notes:?}");
        for line in [
            "* Generated by OpenHIGHWAY from ana/top.spice",
            ".include \"../../../ana/parts/dac.inc\"",
            "* loaded by the co-simulation: .lib \"/pdk/libs.tech/ngspice/models.lib\" tt",
            "* .control",
            "* tran 1n 1u",
            "* .endc",
            ".save v(vdac)",
            ".end",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} is not in\n{text}");
        }
        let plain = "R1 a 0 1k\n.include parts/dac.inc\n";
        assert!(changes.apply(&workspace, "ana/top.spice", plain).is_none());
    }

    #[test]
    fn files_are_found_from_the_netlist() {
        let dir = ".openhighway-work/p/cosim";
        assert_eq!(path_from(dir, "a/b.spice"), "../../../a/b.spice");
        assert_eq!(path_from(dir, "/pdk/b.spice"), "/pdk/b.spice");
        let own = format!("{dir}/analog.spice");
        assert_eq!(path_from(dir, &own), "analog.spice");
        let loaded = loaded_file(".LIB 'a b.lib' tt");
        assert_eq!(loaded, Some(("a b.lib", Some("tt"))));
        assert_eq!(loaded_file(".lib tt"), None);
        assert_eq!(loaded_file(".inc x.inc"), Some(("x.inc", None)));
    }

    #[test]
    fn nodes_are_checked() {
        for node in ["comp", "xdac.n0", "dac[3]", "in+", "net#1"] {
            assert!(check_node(node, "a").is_ok(), "{node}");
        }
        for node in ["", "a b", "a\n.include x", "0", "GND", "v(a)", "a;b", "$x"] {
            assert!(check_node(node, "a").is_err(), "{node}");
        }
    }
}
