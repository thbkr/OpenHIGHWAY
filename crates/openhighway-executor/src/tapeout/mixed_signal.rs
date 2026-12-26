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
use crate::analog::{LayoutCheck, analog_signoff};
use crate::pdk::foundry_name;
use crate::spice::{subcircuits, top_cell};

const NAME: &str = "Mixed-Signal Analog Integration";
const NO_MACRO: &str = "Mixed-signal project has analog circuits but no integrated hard macro in the top-level GDS — package the analog block and add it to Macros before tapeout.";
/// Names that are listed in one line.
const MAX_NAMES: usize = 5;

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

impl Subject {
    /// Whether the project has more than its digital design.
    fn has_analog_circuits(&self) -> bool {
        let project = &self.project;
        project.domain == DesignDomain::MixedSignal
            && (project.source_files.iter().any(|file| is_circuit(file))
                || project.analog_setup.is_some()
                || project.cosim_setup.is_some())
    }

    /// Judges how the analog circuits got into the final layout. None if the project has none.
    pub(super) fn analog_integration(
        &self,
        workspace: &Workspace,
        layout: Option<&Layout>,
    ) -> Option<Check> {
        self.has_analog_circuits()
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

        let analog = self.analog_names(workspace);
        let is_analog = |name: &str| analog.iter().any(|a| a.eq_ignore_ascii_case(name));
        let mut status = Status::Pass;
        if !analog.is_empty() && !integrated.iter().any(|name| is_analog(name)) {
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
                listed(&analog)
            );
        }
        let (checks, checked) = self.judge_blocks(&integrated);
        detail += &format!(" {checked}");
        match (status, checks) {
            (Status::Warn, Status::Pass) => (Status::Warn, detail),
            _ => (checks, detail),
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

    /// What DRC and LVS of the analog layouts say. They are kept for the last layout that was checked.
    fn judge_blocks(&self, integrated: &BTreeSet<String>) -> (Status, String) {
        let signoff = analog_signoff(&self.workspace_root, &self.project.id);
        let is_integrated = |about: &LayoutCheck| {
            let mut names = integrated.iter().map(String::as_str);
            names.any(|name| name.eq_ignore_ascii_case(&about.cell_name))
        };
        let drc = signoff.drc.filter(|saved| is_integrated(&saved.about));
        let lvs = signoff.lvs.filter(|saved| is_integrated(&saved.about));
        let results = [
            (
                "DRC",
                drc.map(|s| (s.result.passed, s.result.detail, s.about)),
            ),
            (
                "LVS",
                lvs.map(|s| (s.result.passed, s.result.detail, s.about)),
            ),
        ];
        let (mut missing, mut outdated, mut failed, mut passed) = (vec![], vec![], vec![], vec![]);
        for (what, result) in results {
            let Some((has_passed, detail, about)) = result else {
                missing.push(what);
                continue;
            };
            if self.is_old(&about, what == "LVS") {
                outdated.push(what);
            } else if has_passed {
                passed.push(format!("{what} of '{}'", about.cell_name));
            } else {
                failed.push(format!("{what} of '{}': {detail}", about.cell_name));
            }
        }
        if !failed.is_empty() {
            let detail = format!("The analog layout has errors. {}", failed.join(" "));
            return (Status::Fail, detail);
        }
        let mut open = Vec::new();
        if !missing.is_empty() {
            open.push(format!(
                "Analog {} {} not been run for the macro yet. Verify the layout of the analog block with Magic and Netgen.",
                missing.join(" and "),
                if missing.len() == 1 { "has" } else { "have" }
            ));
        }
        if !outdated.is_empty() {
            open.push(format!(
                "Analog {} {} outdated, because the layout, its circuits or the PDK have changed since then. Verify the layout again.",
                outdated.join(" and "),
                if outdated.len() == 1 { "is" } else { "are" }
            ));
        }
        match open.is_empty() {
            true => (Status::Pass, format!("Passed: {}.", passed.join(", "))),
            false => (Status::Warn, open.join(" ")),
        }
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
