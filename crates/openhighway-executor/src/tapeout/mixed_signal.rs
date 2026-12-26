//! Whether the analog circuits of a mixed-signal project are a part of its top-level layout. A digital
//! flow neither needs nor misses them, so nothing else would tell.

use openhighway_core::DesignDomain;
use openhighway_rtl::used_macros;
use openhighway_viz_core::{CellUse, find_cells};
use openhighway_workspace::{Workspace, is_circuit};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;

use super::readiness::{Check, Status};
use super::subject::{Layout, Subject};
use crate::analog::{LayoutCheck, analog_signoff, is_packaged};
use crate::pdk::foundry_name;
use crate::spice::{subcircuits, top_cell};

const NAME: &str = "Mixed-Signal Analog Integration";
const NO_MACRO: &str = "Mixed-signal project has analog circuits but no integrated hard macro in the top-level GDS — package the analog block and add it to Macros before tapeout.";
/// Names that are listed in one line.
const MAX_NAMES: usize = 5;

/// Analog macros in the order of their names, for each thing that there is to say about them.
type Findings<'a> = BTreeMap<String, Vec<&'a str>>;

/// `integrated macro 'amp'`, `integrated macros 'amp', 'bias'`
fn quoted(names: &[&str]) -> String {
    let plural = if names.len() == 1 { "" } else { "s" };
    let names = names.iter().map(|name| format!("'{name}'"));
    format!("integrated macro{plural} {}", listed(names))
}

/// `amp, bias and 2 more`
fn listed<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> String {
    let names: Vec<S> = names.into_iter().collect();
    let shown: Vec<&str> = names.iter().take(MAX_NAMES).map(AsRef::as_ref).collect();
    let shown = shown.join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Whether a macro is a memory by its name, such as `sky130_sram_1kbyte_1rw1r_32x256_8`, `fakeram45_64x32` or
/// `RM_IHPSG13_1P_256x48_c2_bm_bist`. In a mixed-signal project, all others may be analog.
fn is_memory(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mut words = name.split(|c: char| !c.is_ascii_alphabetic());
    words.any(|word| {
        word.ends_with("ram") || word.ends_with("rom") || ["rm", "regfile"].contains(&word)
    })
}

impl Subject {
    /// Whether the project has more than its digital design.
    fn has_analog_circuits(&self, workspace: &Workspace) -> bool {
        let project = &self.project;
        project.domain == DesignDomain::MixedSignal
            && (project.source_files.iter().any(|file| is_circuit(file))
                || project.analog_setup.is_some()
                || project.cosim_setup.is_some()
                || project.macros.iter().any(|used| !is_memory(&used.name))
                || self.packaged_macros(workspace).next().is_some())
    }

    /// Macros of the project that were made of analog layouts, whatever their circuits are called.
    fn packaged_macros(&self, workspace: &Workspace) -> impl Iterator<Item = String> {
        let macros = self.project.macros.iter();
        let made_here = macros.filter(|used| is_packaged(workspace, &used.gds_path));
        made_here.map(|used| used.name.trim().to_string())
    }

    /// Judges how the analog circuits got into the final layout. None if the project has none.
    pub(super) fn analog_integration(
        &self,
        workspace: &Workspace,
        layout: Option<&Layout>,
    ) -> Option<Check> {
        self.has_analog_circuits(workspace)
            .then(|| Check::required(NAME, self.judge_integration(workspace, layout)))
    }

    fn judge_integration(
        &self,
        workspace: &Workspace,
        layout: Option<&Layout>,
    ) -> (Status, String) {
        let names = self.project.macros.iter().map(|m| m.name.trim());
        let names: Vec<&str> = names.filter(|name| !name.is_empty()).collect();
        if names.is_empty() {
            return (Status::Fail, NO_MACRO.into());
        }
        let cells = layout.and_then(|layout| {
            let file = workspace.open_file(&layout.path).ok()?;
            Some((layout, find_cells(BufReader::new(file), &names).ok()?))
        });
        let (integrated, mut detail) = match cells {
            Some((layout, cells)) => match self.in_layout(&names, &layout.path, &cells) {
                Ok(found) => found,
                Err(problem) => return (Status::Fail, problem),
            },
            None => match self.in_rtl(workspace, &names) {
                Ok(found) => found,
                Err(result) => return result,
            },
        };

        let circuits = self.analog_names(workspace);
        let mut analog = circuits.clone();
        analog.extend(self.packaged_macros(workspace));
        let is_analog = |name: &str| analog.iter().any(|a| a.eq_ignore_ascii_case(name));
        let blocks = integrated.iter().map(String::as_str);
        let blocks: Vec<&str> = blocks.filter(|name| is_analog(name)).collect();
        let mut status = Status::Pass;
        if !analog.is_empty() && blocks.is_empty() {
            // Another one, such as a memory, does not replace it.
            let left_out = names.iter().filter(|name| is_analog(name));
            let left_out: Vec<&&str> = left_out.collect();
            if !left_out.is_empty() {
                detail += &format!(
                    " The analog macro is not among them: {}. Instantiate it in the RTL of '{}', and run the flow again.",
                    listed(left_out),
                    self.top()
                );
                return (Status::Fail, detail);
            }
            status = Status::Warn;
            detail += &format!(
                " None of them is named like an analog circuit of the project ({}). Check that the analog block is among them.",
                listed(&circuits)
            );
        }
        let all = || integrated.iter().map(String::as_str).collect();
        let (checks, checked) = match blocks.is_empty() {
            true => self.judge_blocks(all(), false),
            false => self.judge_blocks(blocks, true),
        };
        match checks {
            Status::Pass => (status, format!("{detail} {checked}")),
            // What is left to do comes first.
            _ => (checks, format!("{checked} {detail}")),
        }
    }

    /// The macros that the final layout has, or else why it is not complete.
    fn in_layout(
        &self,
        names: &[&str],
        path: &str,
        cells: &BTreeMap<String, CellUse>,
    ) -> Result<(BTreeSet<String>, String), String> {
        let placed = cells.iter().filter(|(_, cell)| cell.is_placed);
        let (whole, empty): (Vec<_>, Vec<_>) = placed.partition(|(_, cell)| cell.has_content);
        if !empty.is_empty() {
            let empty = listed(empty.iter().map(|(name, _)| name));
            return Err(format!(
                "The top-level GDS '{path}' has only an empty cell for {empty}: the layout of the macro was not merged. Check its GDS file in Macros, and run the flow again."
            ));
        }
        if whole.is_empty() {
            return Err(format!(
                "The top-level GDS '{path}' has none of the hard macros of the project ({}). Instantiate the analog macro in the RTL of '{}', and run the flow again.",
                listed(names),
                self.top()
            ));
        }
        let found: BTreeSet<String> = whole.iter().map(|(name, _)| name.to_string()).collect();
        let detail = format!("Hard macros in the top-level GDS: {}.", listed(&found));
        Ok((found, detail))
    }

    /// The macros that the layout is going to have, if there is none yet or it cannot be read.
    fn in_rtl(
        &self,
        workspace: &Workspace,
        names: &[&str],
    ) -> Result<(BTreeSet<String>, String), (Status, String)> {
        let used = used_macros(workspace, &self.project);
        let top = self.top();
        if used.names.is_empty() {
            let names = listed(names);
            return Err(match used.is_complete {
                true => (
                    Status::Fail,
                    format!(
                        "The RTL of '{top}' has no instance of the hard macros of the project ({names}). Instantiate the analog macro, and run the flow again."
                    ),
                ),
                false => (
                    Status::Warn,
                    format!(
                        "It is not known whether '{top}' has an instance of the hard macros of the project ({names}): there is no layout that can be read, and the RTL could not be read completely."
                    ),
                ),
            });
        }
        let detail = format!(
            "Hard macros in the RTL of '{top}': {}.",
            listed(&used.names)
        );
        Ok((used.names, detail))
    }

    /// Names of the analog circuits of the project. Empty if they cannot be told.
    fn analog_names(&self, workspace: &Workspace) -> BTreeSet<String> {
        let top = top_cell(&self.project).map(String::from);
        let mut names: BTreeSet<String> = top.into_iter().collect();
        let sources = self.project.source_files.iter();
        for file in sources.filter(|file| is_circuit(file)) {
            let name = file.rsplit('/').next().unwrap_or(file);
            let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
            if ["sch", "sym"].contains(&extension.to_ascii_lowercase().as_str()) {
                names.insert(stem.to_string());
            } else if let Ok(text) = workspace.read_lossy(file) {
                names.extend(subcircuits(&text).into_iter().map(|circuit| circuit.name));
            }
        }
        names
    }

    /// What DRC and LVS say about the layouts of the analog macros. A chip with one that nobody has checked is
    /// not ready, however clean the digital part is.
    ///
    /// If it is not known which of the macros are analog, those that were checked are, or else all but
    /// memories.
    fn judge_blocks(&self, mut macros: Vec<&str>, are_analog: bool) -> (Status, String) {
        let signoff = analog_signoff(&self.workspace_root, &self.project.id);
        if !are_analog {
            let is_checked =
                |name: &&str| signoff.drc_of(name).is_some() || signoff.lvs_of(name).is_some();
            let checked: Vec<&str> = macros.iter().copied().filter(is_checked).collect();
            let others = macros.iter().copied().filter(|name| !is_memory(name));
            let others: Vec<&str> = others.collect();
            if !checked.is_empty() {
                macros = checked;
            } else if !others.is_empty() {
                macros = others;
            }
        }
        let (mut missing, mut outdated) = (Findings::new(), Findings::new());
        let (mut failed, mut passed) = (Vec::new(), Vec::new());
        for name in macros {
            let drc = signoff.drc_of(name);
            let drc = drc.map(|s| (s.result.passed, &s.result.detail, &s.about));
            let lvs = signoff.lvs_of(name);
            let lvs = lvs.map(|s| (s.result.passed, &s.result.detail, &s.about));
            let (mut not_done, mut old) = (Vec::new(), Vec::new());
            for (what, result) in [("DRC", drc), ("LVS", lvs)] {
                match result {
                    None => not_done.push(what),
                    Some((_, _, about)) if self.is_old(about, what == "LVS") => old.push(what),
                    Some((true, ..)) => passed.push(format!("{what} of '{name}'")),
                    Some((false, detail, _)) => {
                        failed.push(format!("{what} of '{name}': {detail}"))
                    }
                }
            }
            for (checks, findings) in [(not_done, &mut missing), (old, &mut outdated)] {
                if !checks.is_empty() {
                    findings.entry(checks.join("/")).or_default().push(name);
                }
            }
        }

        let mut open = Vec::new();
        if !failed.is_empty() {
            open.push(format!(
                "The analog layout has errors. {}",
                failed.join(" ")
            ));
        }
        for (checks, names) in &missing {
            open.push(format!(
                "Analog {checks} has not been verified for {}. Verify the layout with Magic and Netgen before tapeout.",
                quoted(names)
            ));
        }
        for (checks, names) in &outdated {
            open.push(format!(
                "Analog {checks} is outdated for {}, because the layout, its circuits or the PDK have changed since then. Verify the layout again.",
                quoted(names)
            ));
        }
        let status = match (open.is_empty(), failed.is_empty() && missing.is_empty()) {
            (true, _) => return (Status::Pass, format!("Passed: {}.", passed.join(", "))),
            (false, true) => Status::Outdated,
            (false, false) => Status::Fail,
        };
        (status, open.join(" "))
    }

    /// Whether a check says nothing about the analog layout as it is now.
    fn is_old(&self, about: &LayoutCheck, needs_schematic: bool) -> bool {
        // The digital backend may have another name for the same PDK.
        let of = |pdk: &str| foundry_name(pdk).map_or(pdk.trim().to_string(), String::from);
        let changed = self.changed_since(about.started_at);
        of(&about.pdk) != of(&self.project.pdk)
            || !about.is_current(&self.workspace_root)
            || (needs_schematic && changed.iter().any(|file| is_circuit(file)))
    }
}
