//! Extracts a netlist with parasitics from a layout, which can take the place of the schematic.

use openhighway_core::{
    AnalogPexRequest, AnalogPexResult, CoreError, PexMode, ProjectManifest, Result,
};
use openhighway_workspace::{Workspace, is_plain_path, work_dir};
use std::path::PathBuf;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

use super::reference::{Reference, save};
use super::saved::{self, LayoutCheck, Saved};
use super::{Layout, UNSUPPORTED, cell_name, fetch, is_supported};
use crate::live_log::LiveLog;
use crate::run::blocking;
use crate::spice::{PortMatch, statements, subcircuit_header, subcircuits};

/// Name of the log.
pub(super) const NODE: &str = "analog_pex";
const DIR: &str = "pex";

const PEX: (&str, &str) = (include_str!("pex.sh"), "Magic");

const DEFAULT_CTHRESH_FF: f64 = 0.01;
const DEFAULT_RTHRESH_OHM: f64 = 10.0;

/// A checked request.
pub(super) struct Extraction {
    request: AnalogPexRequest,
    layout: Layout,
    cthresh: f64,
    /// None without resistors.
    rthresh: Option<f64>,
    /// Relative to the workspace.
    output: String,
}

/// The answer for PDKs that Magic has no rules for.
fn unsupported(request: AnalogPexRequest) -> AnalogPexResult {
    AnalogPexResult {
        supported: false,
        pdk_mapped: None,
        cell_name: cell_name(&request.project, request.cell_name.as_deref()).into(),
        mode: request.mode,
        pex_netlist_path: String::new(),
        parasitic_caps: 0,
        parasitic_resistors: 0,
        port_order_matched: false,
        schematic_ports: vec![],
        extracted_ports: vec![],
        warnings: vec![format!("Parasitics cannot be extracted. {UNSUPPORTED}")],
        duration_ms: 0,
        sources_fingerprint: None,
    }
}

/// Where the netlist goes, if it is not to replace something else.
fn output_path(
    project: &ProjectManifest,
    workspace: &Workspace,
    given: Option<&str>,
    default: String,
) -> Result<String> {
    let Some(given) = given.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(default);
    };
    let path = workspace.relative_path(given)?;
    let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
    if !["spice", "sp", "cir"].contains(&extension) || !is_plain_path(&path) {
        return Err(CoreError::Config(format!(
            "'{path}' cannot be the extracted netlist: it must end with .spice, .sp or .cir, and have no spaces and special characters"
        )));
    }
    let sources = project.source_files.iter();
    let mut sources = sources.filter_map(|source| workspace.relative_path(source).ok());
    if sources.any(|source| source == path) {
        return Err(CoreError::Config(format!(
            "'{path}' is a source of the project, which the extracted netlist must not replace"
        )));
    }
    Ok(path)
}

fn threshold(value: Option<f64>, default: f64, what: &str) -> Result<f64> {
    let value = value.unwrap_or(default);
    // More than anything that a layout can have.
    if !(0.0..=1e6).contains(&value) {
        return Err(CoreError::Config(format!(
            "the smallest {what} must be between 0 and 1e6, not {value}"
        )));
    }
    Ok(value)
}

impl Extraction {
    /// Looks into the workspace, so it blocks. The error is the answer if the PDK is not supported.
    pub(super) fn new(
        request: AnalogPexRequest,
        workspace_root: PathBuf,
    ) -> Result<std::result::Result<Self, AnalogPexResult>> {
        if !is_supported(&request.project) {
            return Ok(Err(unsupported(request)));
        }
        let project = &request.project;
        let cell = cell_name(project, request.cell_name.as_deref());
        let layout = Layout::new(project, &workspace_root, &request.layout_path, cell, DIR)?;
        let cthresh = threshold(
            request.cthresh_ff,
            DEFAULT_CTHRESH_FF,
            "capacitance (cthresh_ff)",
        )?;
        let (mode, rthresh) = match request.mode {
            PexMode::COnly => ("c_only", None),
            PexMode::Rc => {
                let what = "resistance (rthresh_ohm)";
                let ohms = threshold(request.rthresh_ohm, DEFAULT_RTHRESH_OHM, what)?;
                ("rc", Some(ohms))
            }
        };
        let default = format!("{}/{DIR}/{cell}_pex_{mode}.spice", work_dir(&project.id));
        let workspace = Workspace::open(&workspace_root)?;
        let output = output_path(project, &workspace, request.output_path.as_deref(), default)?;
        Ok(Ok(Self {
            request,
            layout,
            cthresh,
            rthresh,
            output,
        }))
    }

    pub(super) async fn run(
        &self,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<AnalogPexResult> {
        let start = Instant::now();
        let project = &self.request.project;
        let (layout, request) = (self.layout.clone(), self.request.clone());
        let (about, sources_fingerprint) = blocking(move || {
            let fingerprint = layout.fingerprint(&request.project, &request.layout_path);
            Ok((LayoutCheck::of(&layout, &request.project.pdk), fingerprint))
        })
        .await?;
        // Without the schematic, only the order of the ports is unknown.
        let (reference, problem) = match Reference::find(&self.layout, project, None, cancel, log)
            .await
        {
            Ok(reference) => (Some(reference), None),
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(CoreError::Config(problem) | CoreError::Runtime(problem)) => (None, Some(problem)),
            Err(e) => (None, Some(e.to_string())),
        };
        let ports = reference.as_ref().map_or(&[][..], |r| &r.ports);
        let cthresh = self.cthresh.to_string();
        let rthresh = self.rthresh.map(|ohms| ohms.to_string());
        let env = [
            ("ANALOG_CTHRESH", cthresh.as_str()),
            ("ANALOG_RTHRESH", rthresh.as_deref().unwrap_or_default()),
        ];
        let run = self.layout.run(PEX, ports, &env, &[], cancel, log);
        let (runtime, finished) = run.await?;
        let netlist = fetch(&self.layout, &*runtime, &finished, "netlist").await?;
        let path = self.layout.workspace_root.join(netlist);
        let netlist =
            blocking(move || Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned()));
        let netlist = Netlist::adapt(
            &netlist.await?,
            &self.layout.cell,
            reference.as_ref(),
            &self.description(),
        )?;
        save(&self.layout.workspace_root, &self.output, netlist.text).await?;

        let mut warnings = reference.as_ref().map_or(vec![], |r| r.warnings.clone());
        if let Some(problem) = problem {
            warnings.push(format!(
                "The order of the ports could not be compared to the schematic, because {problem}."
            ));
        }
        warnings.extend(netlist.warnings);
        let mut result = AnalogPexResult {
            supported: true,
            pdk_mapped: finished.value("pdk").map(String::from),
            cell_name: self.layout.cell.clone(),
            mode: self.request.mode,
            pex_netlist_path: self.output.clone(),
            parasitic_caps: netlist.capacitors,
            parasitic_resistors: netlist.resistors,
            port_order_matched: netlist.is_order_matched,
            schematic_ports: reference.map_or(vec![], |r| r.ports),
            extracted_ports: netlist.extracted_ports,
            warnings,
            duration_ms: start.elapsed().as_millis() as u64,
            sources_fingerprint,
        };
        let (root, id) = (self.layout.workspace_root.clone(), project.id.clone());
        let saved = Saved {
            result: result.clone(),
            about,
        };
        let save = move || saved::update(&root, &id, |signoff| signoff.pex = Some(saved));
        if let Err(e) = blocking(save).await {
            let warning = format!("The result could not be saved for reports: {e}");
            result.warnings.push(warning);
        }
        Ok(result)
    }

    fn description(&self) -> String {
        let mut text = format!(
            "* Generated by OpenHIGHWAY with Magic from {}\n* Parasitics: capacitances from {} fF",
            self.layout.path, self.cthresh
        );
        if let Some(ohms) = self.rthresh {
            text += &format!(", resistances from {ohms} ohm");
        }
        text
    }
}

/// An extracted netlist that can take the place of the schematic.
#[derive(Debug, PartialEq)]
struct Netlist {
    text: String,
    capacitors: u64,
    resistors: u64,
    /// As Magic has them.
    extracted_ports: Vec<String>,
    /// The ports are now those of the schematic, in its order.
    is_order_matched: bool,
    warnings: Vec<String>,
}

impl Netlist {
    fn adapt(
        netlist: &str,
        cell: &str,
        reference: Option<&Reference>,
        description: &str,
    ) -> Result<Self> {
        let found = subcircuits(netlist);
        let own = found.iter().find(|s| s.name.eq_ignore_ascii_case(cell));
        let own = own.ok_or_else(|| {
            CoreError::Runtime(format!(
                "Magic wrote a netlist without the subcircuit '{cell}'"
            ))
        })?;
        let mut warnings = Vec::new();
        let mut ports = own.ports.clone();
        let mut parameters = own.parameters.clone();
        let mut is_order_matched = false;
        if let Some(reference) = reference {
            let matching = PortMatch::of(&reference.ports, &own.ports);
            is_order_matched = matching.is_complete();
            if is_order_matched {
                ports = matching.ordered;
            } else {
                warnings.extend(explain(&matching));
            }
            if !reference.parameters.is_empty() {
                // Instances may set them.
                parameters = reference.parameters.clone();
                warnings.push(format!(
                    "The schematic has parameters ({}), which have no effect on the extracted netlist: sizes are those of the layout.",
                    parameters.join(" ")
                ));
            }
        }
        let (mut capacitors, mut resistors) = (0, 0);
        for statement in statements(netlist) {
            let mut words = statement.text.split_whitespace();
            let device = words.next().unwrap_or_default().to_ascii_lowercase();
            // Those of the schematic have the name of a model instead of a value.
            let is_value = |word: &str| word.starts_with(|c: char| c.is_ascii_digit() || c == '.');
            if words.nth(2).is_some_and(is_value) {
                match device.as_bytes().first() {
                    Some(b'c') => capacitors += 1,
                    Some(b'r') => resistors += 1,
                    _ => {}
                }
            }
        }
        // What Magic says in front of it is about files that do not exist any more.
        let lines: Vec<&str> = netlist.lines().collect();
        let before = lines[..own.header.start]
            .iter()
            .filter(|line| !line.starts_with('*'));
        let mut text = format!("{description}\n");
        for line in before {
            text += &format!("{line}\n");
        }
        text += &subcircuit_header(cell, &ports, &parameters);
        text += "\n";
        for line in &lines[own.header.end..] {
            text += &format!("{line}\n");
        }
        Ok(Self {
            text,
            capacitors,
            resistors,
            extracted_ports: own.ports.clone(),
            is_order_matched,
            warnings,
        })
    }
}

/// What to do about ports that are not the same.
fn explain(matching: &PortMatch) -> Vec<String> {
    let mut warnings = Vec::new();
    if !matching.missing.is_empty() {
        warnings.push(format!(
            "The layout has no ports {}, which the schematic has. Put labels with these names on the pins of the layout, and extract again.",
            matching.missing.join(", ")
        ));
    }
    if !matching.extra.is_empty() {
        let mut text = format!(
            "The layout has the ports {}, which the schematic does not have. Remove their labels, or add pins to the schematic.",
            matching.extra.join(", ")
        );
        if matching.extra.iter().any(|port| port == "VSUBS") {
            text += " VSUBS is the substrate, which is not connected to any label: it needs a substrate contact on a net with a label.";
        }
        let is_split = |port: &String| {
            port.rsplit_once("_uq")
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        if matching.extra.iter().any(is_split) {
            text += " Names with '_uq' are of labels that are on several nets, which are not connected to each other.";
        }
        warnings.push(text);
    }
    warnings.push(
        "Testbenches cannot use the extracted netlist in place of the schematic before the ports are the same."
            .into(),
    );
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXTRACTED: &str = "\
* NGSPICE file created from openhighway_flat.ext - technology: sky130A

.subckt stage vss In OUT
+ vdd
X0 OUT In vss vss nch w=1 l=0.15
R0 OUT OUT.t0 12.5
R5 vdd vss res_model w=1 l=2
C0 OUT vss 0.12f
C1 In vss 1.5e-02f **FLOATING
C2 vdd vss cap_model w=1 l=2
.ends
";

    fn reference(ports: &str, parameters: &str) -> Reference {
        let words = |text: &str| text.split_whitespace().map(String::from).collect();
        Reference {
            ports: words(ports),
            parameters: words(parameters),
            netlist: String::new(),
            library_cells: vec![],
            warnings: vec![],
        }
    }

    #[test]
    fn ports_get_the_order_of_the_schematic() {
        let schematic = reference("in out VDD VSS", "");
        let netlist = Netlist::adapt(EXTRACTED, "stage", Some(&schematic), "* Mine").unwrap();
        assert!(netlist.is_order_matched);
        assert_eq!(netlist.warnings, [""; 0]);
        assert_eq!(netlist.extracted_ports, ["vss", "In", "OUT", "vdd"]);
        let start = "* Mine\n\n.subckt stage In OUT vdd vss\nX0 OUT In vss vss";
        assert!(netlist.text.starts_with(start), "{}", netlist.text);
        // Devices are none.
        assert_eq!((netlist.capacitors, netlist.resistors), (2, 1));
    }

    #[test]
    fn other_ports_are_explained() {
        let schematic = reference("in out vdd vss bias", "w=1u");
        let netlist = EXTRACTED.replace("+ vdd", "+ vdd VSUBS in_uq0");
        let netlist = Netlist::adapt(&netlist, "stage", Some(&schematic), "* Mine").unwrap();
        assert!(!netlist.is_order_matched);
        let header = ".subckt stage vss In OUT vdd VSUBS in_uq0 w=1u\n";
        assert!(netlist.text.contains(header), "{}", netlist.text);
        let warnings = netlist.warnings.join("\n");
        for text in [
            "no ports bias,",
            "the ports VSUBS, in_uq0,",
            "substrate contact",
            "several nets",
            "(w=1u)",
        ] {
            assert!(warnings.contains(text), "{text} is not in {warnings}");
        }
        let netlist = Netlist::adapt(EXTRACTED, "stage", None, "* Mine").unwrap();
        assert!(!netlist.is_order_matched);
        assert!(netlist.text.contains(".subckt stage vss In OUT vdd\n"));
        assert!(Netlist::adapt(EXTRACTED, "other", None, "* Mine").is_err());
    }
}
