//! The extracted netlist of a layout, which can take the place of the schematic in simulations.

use openhighway_core::{AnalogSimView, CoreError, ProjectManifest, Result};
use openhighway_workspace::{Workspace, is_plain_path};
use std::ops::Range;

use crate::spice::{PortMatch, Subcircuit, subcircuit_header, subcircuits};

/// The path of the extracted netlist of a project, if it is to be simulated instead of the schematic.
pub fn extracted_netlist(project: &ProjectManifest) -> Result<Option<String>> {
    let setup = project.analog_setup.as_ref();
    let Some(setup) = setup.filter(|s| s.sim_view == AnalogSimView::PostLayoutPex) else {
        return Ok(None);
    };
    let path = setup.pex_netlist_path.as_deref().unwrap_or_default().trim();
    if path.is_empty() {
        return Err(CoreError::Config(
            "the post-layout view has no netlist: extract the parasitics of the layout first, or simulate the schematic".into(),
        ));
    }
    let is_inside = !path.starts_with('/') && !path.split('/').any(|part| part == "..");
    if !is_inside || !is_plain_path(path) {
        return Err(CoreError::Config(format!(
            "invalid path of the post-layout netlist '{path}'"
        )));
    }
    Ok(Some(path.into()))
}

/// Fails if there is no such file in the workspace.
pub fn check_file(workspace: &Workspace, path: &str) -> Result<()> {
    let start = workspace.read_start(path, 1);
    if start.is_ok_and(|bytes| !bytes.is_empty()) {
        return Ok(());
    }
    Err(CoreError::Config(format!(
        "the post-layout netlist '{path}' is not in the workspace: extract the parasitics of the layout again, or simulate the schematic"
    )))
}

/// The extracted circuit.
#[derive(Debug)]
pub struct Circuit {
    pub cell: Subcircuit,
    /// What is outside of subcircuits, such as parameters.
    globals: String,
    /// Subcircuits that it uses. They are moved into it, because the schematic may have others with
    /// the same names.
    inner: String,
    body: String,
}

impl Circuit {
    /// It has the name of the top cell, unless that is the one of the testbench.
    pub fn of(netlist: &str, path: &str, top: &str) -> Result<Self> {
        let mut found = subcircuits(netlist);
        let is_top = |s: &Subcircuit| s.name.eq_ignore_ascii_case(top);
        let index = found.iter().position(is_top).or_else(|| {
            let is_used = |name: &str| {
                let mut uses = found.iter().flat_map(|s| &s.uses);
                uses.any(|used| used.eq_ignore_ascii_case(name))
            };
            let mut unused = found.iter().enumerate().filter(|(_, s)| !is_used(&s.name));
            match (unused.next(), unused.next()) {
                (Some((index, _)), None) => Some(index),
                _ => None,
            }
        });
        let Some(index) = index else {
            return Err(CoreError::Config(format!(
                "the post-layout netlist '{path}' has no subcircuit '{top}'"
            )));
        };
        let cell = found.remove(index);
        let lines: Vec<&str> = netlist.lines().collect();
        let text = |range: Range<usize>| -> String {
            let lines = lines[range].iter();
            lines.map(|line| format!("{line}\n")).collect()
        };
        let mut globals = String::new();
        for (number, line) in lines.iter().enumerate() {
            let is_inside = |s: &Subcircuit| s.lines.contains(&number);
            if !is_inside(&cell) && !found.iter().any(is_inside) {
                globals += &format!("{line}\n");
            }
        }
        Ok(Self {
            globals,
            inner: found.into_iter().map(|s| text(s.lines)).collect(),
            body: text(cell.header.end..cell.lines.end),
            cell,
        })
    }

    /// The netlist with the ports in the order of the schematic, which testbenches rely on.
    pub fn netlist(&self, schematic: Option<&Subcircuit>, path: &str) -> Result<String> {
        let mut ports = self.cell.ports.clone();
        let mut parameters = &self.cell.parameters;
        if let Some(schematic) = schematic {
            let matching = PortMatch::of(&schematic.ports, &ports);
            if !matching.is_complete() {
                let list = |what: &str, ports: &[String]| match ports {
                    [] => String::new(),
                    ports => format!("; only in the {what}: {}", ports.join(", ")),
                };
                return Err(CoreError::Config(format!(
                    "the post-layout netlist '{path}' has other ports than the schematic of '{}', so that the testbench cannot use it{}{}. Correct the labels in the layout, and extract it again",
                    self.cell.name,
                    list("schematic", &matching.missing),
                    list("layout", &matching.extra)
                )));
            }
            ports = matching.ordered;
            if parameters.is_empty() {
                parameters = &schematic.parameters;
            }
        }
        let header = subcircuit_header(&self.cell.name, &ports, parameters);
        Ok(format!(
            "* From {path}\n{}{header}\n{}{}",
            self.globals, self.inner, self.body
        ))
    }
}
