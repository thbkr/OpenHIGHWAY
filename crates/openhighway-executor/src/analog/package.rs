//! Makes a hard macro of an analog layout, which digital flows can place and route.

use openhighway_core::{
    CoreError, MacroKind, MacroPinRole, MacroReference, PackageAnalogMacroRequest,
    PackageAnalogMacroResponse, Result,
};
use openhighway_rtl::lexer::is_identifier;
use openhighway_rtl::macro_pins::{Pin, classify_in_design, listed, verilog};
use openhighway_viz_core::{MacroGdsEdit, edit_macro_gds, inspect_macro_lef, remove_empty_cells};
use openhighway_workspace::{Workspace, analog_supply_v, pin_shapes};
use std::path::PathBuf;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

use super::reference::Reference;
use super::views::{Cell, annotate_lef, liberty};
use super::{Layout, UNSUPPORTED, cell_name, fetch, is_supported};
use crate::live_log::LiveLog;
use crate::macro_files::{
    MAX_LAYOUT_BYTES, keep_others, narrow_supply, outline_layer, output_path, replace, rtl, signed,
    supply,
};
use crate::run::blocking;

/// Name of the log.
pub(super) const NODE: &str = "analog_package";
const DIR: &str = "package";

const PACKAGE: (&str, &str) = (include_str!("package.sh"), "Magic");

const DEFAULT_LEAKAGE_MW: f64 = 0.1;
/// A checked request.
#[derive(Clone)]
pub(super) struct Package {
    request: PackageAnalogMacroRequest,
    layout: Layout,
    /// Paths of the results without their extensions, relative to the workspace.
    output: String,
}

/// What Magic made, relative to the workspace.
struct Made {
    lef: String,
    /// Of a layout that is not a GDSII file.
    gds: Option<String>,
    /// How far the layout has to be moved, in micrometers.
    origin: [f64; 2],
    pdk: String,
}

impl Package {
    /// Looks into the workspace, so it blocks.
    pub(super) fn new(request: PackageAnalogMacroRequest, workspace_root: PathBuf) -> Result<Self> {
        let project = &request.project;
        if !is_supported(project) {
            return Err(CoreError::Config(format!(
                "macros cannot be made for the PDK '{}'. {UNSUPPORTED}",
                project.pdk
            )));
        }
        let name = cell_name(project, request.macro_name.as_deref());
        if !is_identifier(name) {
            return Err(CoreError::Config(format!(
                "'{name}' cannot be the name of a macro: it must be a Verilog identifier"
            )));
        }
        let layout = Layout::new(project, &workspace_root, &request.layout_path, name, DIR)?;
        let is_amount = |value: Option<f64>| value.is_none_or(|v| (0.0..=1e6).contains(&v));
        if !is_amount(request.leakage_power_mw) {
            return Err(CoreError::Config(
                "the leakage power must be between 0 and 1e6 mW".into(),
            ));
        }
        if let Some(pin) = request.pins.iter().find(|p| !is_amount(p.capacitance_pf)) {
            return Err(CoreError::Config(format!(
                "the capacitance of the pin '{}' must be between 0 and 1e6 pF",
                pin.name
            )));
        }
        let workspace = Workspace::open(&workspace_root)?;
        let dir = request.output_dir.as_deref();
        let output = output_path(&workspace, project, dir, &layout.path, name)?;
        Ok(Self {
            request,
            layout,
            output,
        })
    }

    pub(super) async fn run(
        &self,
        cancel: &CancellationToken,
        log: &mut LiveLog,
    ) -> Result<PackageAnalogMacroResponse> {
        let start = Instant::now();
        let project = &self.request.project;
        // To find pins that got lost. The layout alone is enough for the macro.
        let ports = match Reference::find(&self.layout, project, None, cancel, log).await {
            Ok(reference) => reference.ports,
            Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
            Err(_) => vec![],
        };
        let given = self.request.pins.iter().map(|pin| pin.name.trim().into());
        let labels: Vec<String> = given.chain(ports.clone()).collect();
        let hide = if self.request.add_obstructions {
            "1"
        } else {
            ""
        };
        let env = [("ANALOG_HIDE", hide)];
        let run = self.layout.run(PACKAGE, &labels, &env, &[], cancel, log);
        let (runtime, finished) = run.await?;
        let made = Made {
            lef: fetch(&self.layout, &*runtime, &finished, "lef").await?,
            gds: match finished.value("gds") {
                Some(_) => Some(fetch(&self.layout, &*runtime, &finished, "gds").await?),
                None => None,
            },
            origin: finished
                .value("origin")
                .and_then(parse_origin)
                .ok_or_else(|| CoreError::Runtime("Magic gave no origin of the macro".into()))?,
            pdk: finished.value("pdk").unwrap_or_default().into(),
        };
        let own = self.clone();
        let mut response = blocking(move || own.write(&made, &ports)).await?;
        response.duration_ms = start.elapsed().as_millis() as u64;
        Ok(response)
    }

    /// Writes all files of the macro.
    fn write(&self, made: &Made, ports: &[String]) -> Result<PackageAnalogMacroResponse> {
        let workspace = Workspace::open(&self.layout.workspace_root)?;
        let name = &self.layout.cell;
        let raw = inspect_macro_lef(&workspace, &made.lef)?;
        let sources = rtl(&workspace, &self.request.project);
        let (pins, mut warnings) = classify_in_design(&raw, &self.request.pins, &sources);
        check_names(&pins)?;
        let is_missing =
            |port: &&String| !raw.pins.iter().any(|p| p.name.eq_ignore_ascii_case(port));
        let missing: Vec<&String> = ports.iter().filter(is_missing).collect();
        if !missing.is_empty() {
            warnings.push(format!(
                "The macro has no pins {}, which the schematic has. Put labels with these names on the pins of the layout.",
                listed(&missing)
            ));
        }

        let path = |extension: &str| format!("{}.{extension}", self.output);
        let (lef_path, gds_path) = (path("lef"), path("gds"));
        let source = made.gds.as_ref().unwrap_or(&self.layout.path);
        let gds = workspace.read_start(source, MAX_LAYOUT_BYTES + 1)?;
        if gds.len() as u64 > MAX_LAYOUT_BYTES {
            return Err(CoreError::Config(format!("'{source}' has more than 1 GiB")));
        }
        // Magic has already moved its own one, but writes the current time into it.
        let (move_um, keep_dates) = match made.gds {
            Some(_) => ([0.0; 2], false),
            None => (made.origin, true),
        };
        let edit = MacroGdsEdit {
            cell: name,
            move_um,
            outline_layer: Some(outline_layer(&made.pdk).unwrap_or([235, 4])),
            size_um: [raw.width_um, raw.height_um],
            keep_dates,
        };
        let clean = remove_empty_cells(gds.clone(), name)?;
        if !clean.removed.is_empty() {
            warnings.push(format!(
                "The cells {} of the layout are empty, so the macro does not have them. Flows would stop because of them.",
                listed(&clean.removed)
            ));
        }
        if !clean.missing.is_empty() {
            warnings.push(format!(
                "The layout refers to the cells {}, but does not contain them, so the macro is not complete. Export it together with the cells of its libraries.",
                listed(&clean.missing)
            ));
        }
        let edited = edit_macro_gds(clean.gds, &edit)?;
        if gds_path == self.layout.path && edited != gds {
            return Err(CoreError::Config(format!(
                "the macro would replace its own layout '{gds_path}' by one with another origin or outline, or without its empty cells. Choose another output directory"
            )));
        }
        let (project_id, layout) = (&self.request.project.id, &self.layout.path);
        warnings.extend(keep_others(&workspace, &self.output, project_id, layout)?);
        if gds_path != self.layout.path {
            workspace.write_bytes(&gds_path, &edited, true)?;
        }

        let lef = String::from_utf8_lossy(&workspace.read_start(&made.lef, MAX_LAYOUT_BYTES)?)
            .into_owned();
        workspace.write(&lef_path, &annotate_lef(&lef, &pins), true)?;
        let info = inspect_macro_lef(&workspace, &lef_path)?;
        if info.macro_name != *name {
            return Err(CoreError::Runtime(format!(
                "Magic wrote a LEF of '{}' instead of '{name}'",
                info.macro_name
            )));
        }
        let unreachable = info.pins.iter().filter(|pin| pin.bounds_um.is_none());
        let unreachable: Vec<&str> = unreachable.map(|pin| pin.name.as_str()).collect();
        if !unreachable.is_empty() {
            warnings.push(format!(
                "The pins {} are not on a layer for wires, so nothing can be connected to them.",
                listed(&unreachable)
            ));
        }

        let cell = Cell {
            name,
            area_um2: info.width_um * info.height_um,
            leakage_mw: self.request.leakage_power_mw.unwrap_or(DEFAULT_LEAKAGE_MW),
            supply_v: analog_supply_v(&self.request.project),
        };
        let (lib_path, verilog_path) = (path("lib"), path("bb.v"));
        for (path, comment, text) in [
            (&verilog_path, ["//", ""], verilog(name, &pins, &[])),
            (&lib_path, ["/*", " */"], liberty(&cell, &pins)),
        ] {
            let text = signed(comment, &format!("from {layout}"), project_id, &text);
            warnings.extend(replace(&workspace, path, &text)?);
        }
        let outputs = pins.iter().filter(|pin| {
            [MacroPinRole::DigitalOut, MacroPinRole::DigitalInout].contains(&pin.spec.role)
        });
        let outputs: Vec<&str> = outputs.map(|pin| pin.spec.name.as_str()).collect();
        if !outputs.is_empty() {
            warnings.push(format!(
                "The .lib has no timing of the digital outputs {}, so paths that begin there are not checked. Add timing arcs after a characterization.",
                listed(&outputs)
            ));
        }
        let shapes = pin_shapes(&workspace, &lef_path, name)?;
        let (power, problem) = supply(&info, &pins, &shapes);
        warnings.extend(problem);
        if let Some(power) = &power {
            warnings.extend(narrow_supply(&shapes, power, &made.pdk));
        }
        Ok(PackageAnalogMacroResponse {
            macro_name: name.clone(),
            macro_reference: MacroReference {
                name: name.clone(),
                lef_path: lef_path.clone(),
                gds_path: gds_path.clone(),
                lib_path: Some(lib_path.clone()),
                origin_um: None,
                orientation: None,
                power,
                kind: Some(MacroKind::Analog),
            },
            lef_path,
            gds_path,
            lib_path,
            blackbox_verilog_path: verilog_path,
            width_um: info.width_um,
            height_um: info.height_um,
            pins: pins.into_iter().map(|pin| pin.spec).collect(),
            warnings,
            duration_ms: 0,
        })
    }
}

fn parse_origin(text: &str) -> Option<[f64; 2]> {
    let mut numbers = text.split_whitespace().map(str::parse);
    Some([numbers.next()?.ok()?, numbers.next()?.ok()?])
}

/// Names of labels can have characters that no other tool can read.
fn check_names(pins: &[Pin]) -> Result<()> {
    if pins.is_empty() {
        return Err(CoreError::Config(
            "the layout has no pins. Put labels with their names on it".into(),
        ));
    }
    let is_printable = |name: &str| {
        name.chars()
            .all(|c| c.is_ascii_graphic() && !"\"\\;(){}".contains(c))
    };
    match pins.iter().find(|pin| !is_printable(&pin.spec.name)) {
        Some(pin) => Err(CoreError::Config(format!(
            "'{}' cannot be the name of a pin. Change its label in the layout",
            pin.spec.name
        ))),
        None => Ok(()),
    }
}
