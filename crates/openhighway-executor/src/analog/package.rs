//! Makes a hard macro of an analog layout, which digital flows can place and route.

use openhighway_core::{
    CoreError, MacroLefInfo, MacroPinRole, MacroPowerConfig, MacroReference,
    PackageAnalogMacroRequest, PackageAnalogMacroResponse, ProjectManifest, Result,
};
use openhighway_rtl::lexer::is_identifier;
use openhighway_rtl::macro_pins::{Pin, classify, listed, verilog};
use openhighway_viz_core::{
    MacroGdsEdit, edit_macro_gds, inspect_macro_lef, is_pin_name, remove_empty_cells,
};
use openhighway_workspace::{ProjectDirs, Workspace, is_plain_path, pin_shapes};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

use super::reference::Reference;
use super::views::{Cell, annotate_lef, liberty};
use super::{Layout, MAX_LAYOUT_BYTES, UNSUPPORTED, cell_name, fetch, is_supported};
use crate::live_log::LiveLog;
use crate::pdk::foundry_name;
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
        let given = request.output_dir.as_deref().map(str::trim);
        let output = match given.filter(|dir| !dir.is_empty()) {
            Some(dir) => match workspace.relative_path(dir)?.as_str() {
                "" => name.to_string(),
                dir if is_plain_path(dir) => format!("{dir}/{name}"),
                dir => {
                    return Err(CoreError::Config(format!(
                        "'{dir}' cannot be the directory of the macro: it must have no spaces and special characters"
                    )));
                }
            },
            // Projects of the same workspace may have macros with the same name.
            None => {
                let dirs = ProjectDirs::find(&workspace, &project.id, &project.source_files)?;
                format!("{}/{name}", dirs.generated_file("macros", name))
            }
        };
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

    /// Another project may have a macro at the same place, or somebody may have made one by hand. Its files
    /// get other names, and the warning tells which.
    fn keep_others(&self, workspace: &Workspace) -> Result<Option<String>> {
        let path = |extension: &str| format!("{}.{extension}", self.output);
        let first_line = |extension: &str| {
            let start = workspace.read_start(&path(extension), 4096).ok()?;
            let text = String::from_utf8_lossy(&start).into_owned();
            Some(text.lines().next().unwrap_or_default().to_string())
        };
        let (id, layout) = (&self.request.project.id, self.layout.path.as_str());
        let mut signed = ["bb.v", "lib"].into_iter().filter_map(first_line);
        if signed.any(|line| is_own(&line, id, layout)) {
            return Ok(None);
        }
        let mut kept = Vec::new();
        for path in ["lef", "gds", "lib", "bb.v"].map(path) {
            if path != layout && workspace.read_start(&path, 1).is_ok() {
                workspace.keep(&path)?;
                kept.push(path);
            }
        }
        Ok((!kept.is_empty()).then(|| {
            format!(
                "There was another macro at the same place, which project '{id}' has not made. Its files {} were renamed to '.bak'. If another project uses it, choose another output directory for this one, and give the files their names back.",
                listed(&kept)
            )
        }))
    }

    /// Writes all files of the macro.
    fn write(&self, made: &Made, ports: &[String]) -> Result<PackageAnalogMacroResponse> {
        let workspace = Workspace::open(&self.layout.workspace_root)?;
        let name = &self.layout.cell;
        let raw = inspect_macro_lef(&workspace, &made.lef)?;
        let (pins, mut warnings) = classify(&raw, &self.request.pins);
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
            outline_layer: outline_layer(&made.pdk),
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
        warnings.extend(self.keep_others(&workspace)?);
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
            supply_v: supply_voltage(&self.request.project, &made.pdk),
        };
        let (lib_path, verilog_path) = (path("lib"), path("bb.v"));
        let layout = &self.layout.path;
        for (path, comment, text) in [
            (&verilog_path, ["//", ""], verilog(name, &pins, &[])),
            (&lib_path, ["/*", " */"], liberty(&cell, &pins)),
        ] {
            let text = signed(comment, layout, &self.request.project.id, &text);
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
        let (power, problem) = supply(&info, &pins);
        warnings.extend(problem);
        if let Some(power) = &power {
            let shapes = pin_shapes(&workspace, &lef_path, name)?;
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

/// Whether the first line of a generated file belongs to a project, or to a layout if it was written by a
/// version that did not name the project.
fn is_own(first_line: &str, project_id: &str, layout: &str) -> bool {
    match first_line.split_once(" for project ") {
        Some((_, rest)) => rest.starts_with(&format!("{}, checksum ", quoted(project_id))),
        None => first_line.contains(&format!(" from {layout}, checksum ")),
    }
}

/// In one line, and without an end of the comment.
fn quoted(project_id: &str) -> String {
    let id = project_id.replace(|c: char| c.is_control() || "'*/".contains(c), "_");
    format!("'{id}'")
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

/// Of a generated file after its first line.
fn checksum(text: &str) -> String {
    let hash = Sha256::digest(text);
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Generated text with a comment in front that tells whether someone has changed it since.
fn signed([start, end]: [&str; 2], layout: &str, project_id: &str, text: &str) -> String {
    let (project, checksum) = (quoted(project_id), checksum(text));
    format!(
        "{start} Generated by OpenHIGHWAY from {layout} for project {project}, checksum {checksum}{end}\n{text}"
    )
}

fn is_as_generated(file: &[u8]) -> bool {
    let text = String::from_utf8_lossy(file);
    let lines = text.split_once('\n');
    lines.is_some_and(|(first, rest)| first.contains(&format!("checksum {}", checksum(rest))))
}

/// Writes a file that users complete by hand. If they did, the old one is kept.
fn replace(workspace: &Workspace, path: &str, text: &str) -> Result<Option<String>> {
    let old = workspace.read_start(path, MAX_LAYOUT_BYTES).ok();
    let old = old.filter(|old| old != text.as_bytes() && !is_as_generated(old));
    let mut warning = None;
    if let Some(old) = old {
        let kept = format!("{path}.bak");
        workspace.write_bytes(&kept, &old, true)?;
        warning = Some(format!(
            "{path} had changes made by hand. The previous version is now {kept}."
        ));
    }
    workspace.write(path, text, true)?;
    Ok(warning)
}

/// The pins that the power grid is connected to, and what is wrong with them.
fn supply(info: &MacroLefInfo, pins: &[Pin]) -> (Option<MacroPowerConfig>, Option<String>) {
    let names = |role| -> Vec<String> {
        let own = pins.iter().filter(|pin| pin.spec.role == role);
        own.flat_map(Pin::bits).collect()
    };
    let (power, ground) = (names(MacroPinRole::Power), names(MacroPinRole::Ground));
    let (Some(vdd), Some(gnd)) = (power.first(), ground.first()) else {
        let what = match (power.is_empty(), ground.is_empty()) {
            (true, true) => "power and ground pins",
            (true, false) => "power pin",
            _ => "ground pin",
        };
        return (
            None,
            Some(format!(
                "The macro '{}' has no {what}, so it will not be connected to the power grid.",
                info.macro_name
            )),
        );
    };
    if let Some(pin) = [vdd, gnd].into_iter().find(|pin| !is_pin_name(pin)) {
        return (
            None,
            Some(format!(
                "The supply pin '{pin}' has a name that cannot be connected to the power grid automatically. Use letters, digits and '_'."
            )),
        );
    }
    let problem = (power.len() > 1 || ground.len() > 1).then(|| {
        format!(
            "The macro has several supply pins ({}). Only {vdd} and {gnd} are connected to the power grid.",
            listed(&[power.clone(), ground.clone()].concat())
        )
    });
    let config = MacroPowerConfig {
        vdd_pin: vdd.clone(),
        gnd_pin: gnd.clone(),
        connect_pdn: true,
    };
    (Some(config), problem)
}

/// Metal layers of sky130 that have straps of the power grid above them.
const SKY130_STRAP_PINS: [&str; 2] = ["met4", "met5"];
/// The straps on met5 are connected by vias of 0.8 µm, which need more room on met4 the more current
/// there is. Pins of 1 µm got none at all, and the flow stopped with `PSM-0069`.
const SKY130_SUPPLY_WIDTH_UM: f64 = 2.0;

/// Tells which supply pins are too narrow for vias of the power grid, if that is known for the PDK.
fn narrow_supply(
    shapes: &[(String, String, [f64; 4])],
    power: &MacroPowerConfig,
    pdk: &str,
) -> Option<String> {
    if !foundry_name(pdk).is_some_and(|name| name.starts_with("sky130")) {
        return None;
    }
    let width = |pin: &str| {
        let own = shapes
            .iter()
            .filter(|(name, layer, _)| name == pin && SKY130_STRAP_PINS.contains(&layer.as_str()));
        let widths = own.map(|(_, _, [x0, y0, x1, y1])| (x1 - x0).min(y1 - y0));
        widths.reduce(f64::max)
    };
    let pins = [power.vdd_pin.as_str(), power.gnd_pin.as_str()];
    let narrow = pins.into_iter().filter_map(|pin| {
        let width = width(pin).filter(|width| *width < SKY130_SUPPLY_WIDTH_UM - 1e-6)?;
        Some(format!("{pin} ({width:.3} um)"))
    });
    let narrow: Vec<String> = narrow.collect();
    (!narrow.is_empty()).then(|| {
        format!(
            "The supply pins {} are narrow. The power grid may have no room for its vias on them, so that the flow stops with PDN-0233 or PSM-0069. Make them at least {SKY130_SUPPLY_WIDTH_UM} um wide in the layout.",
            listed(&narrow)
        )
    })
}

/// Layer and datatype for the outline of placement and routing. LibreLane refuses macros without one.
fn outline_layer(pdk: &str) -> [u16; 2] {
    match foundry_name(pdk) {
        Some(name) if name.starts_with("gf180") => [0, 0],
        Some(name) if name.starts_with("ihp") => [189, 4],
        _ => [235, 4],
    }
}

/// The voltage of the project, or else the usual one of its PDK.
fn supply_voltage(project: &ProjectManifest, pdk: &str) -> f64 {
    let configured = project.config.get("vdd_v").and_then(|value| match value {
        serde_json::Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    });
    let usual = match foundry_name(pdk) {
        Some(name) if name.starts_with("gf180") => 3.3,
        Some(name) if name.starts_with("ihp") => 1.2,
        _ => 1.8,
    };
    configured
        .filter(|volts| (0.1..=100.0).contains(volts))
        .unwrap_or(usual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openhighway_core::MacroPinSpec;

    #[test]
    fn changes_of_users_are_noticed() {
        let file = signed(["/*", " */"], "a.gds", "p", "library (a) {\n}\n");
        assert!(
            file.starts_with("/* Generated by OpenHIGHWAY from a.gds for project 'p', checksum ")
        );
        assert!(is_as_generated(file.as_bytes()));
        assert!(is_as_generated(file.replace("a.gds", "b.gds").as_bytes()));
        assert!(!is_as_generated(file.replace("(a)", "(b)").as_bytes()));
        assert!(!is_as_generated(b""));
    }

    #[test]
    fn macros_belong_to_a_project() {
        for id in ["p", "it's a */ project\n"] {
            let file = signed(["/*", " */"], "a.gds", id, "library (a) {\n}\n");
            assert_eq!(file.matches("*/").count(), 1);
            let line = file.lines().next().unwrap();
            assert!(is_own(line, id, "b.gds"), "{line}");
            assert!(!is_own(line, "other", "a.gds"), "{line}");
        }
        // Of earlier versions.
        let line = "// Generated by OpenHIGHWAY from ip/a.gds, checksum 0123456789abcdef";
        assert!(is_own(line, "p", "ip/a.gds"));
        assert!(!is_own(line, "p", "a.gds"));
        assert!(!is_own("module stage (", "p", "a.gds"));
    }

    #[test]
    fn narrow_supply_pins_are_told() {
        let shape = |pin: &str, layer: &str, box_um: [f64; 4]| (pin.into(), layer.into(), box_um);
        let power = r#"{"vdd_pin": "VDD", "gnd_pin": "VSS"}"#;
        let power: MacroPowerConfig = serde_json::from_str(power).unwrap();
        // The widest shape on the layers of the power grid counts.
        let shapes = [
            shape("VDD", "met4", [0.0, 0.0, 50.0, 1.0]),
            shape("VDD", "met4", [0.0, 8.0, 50.0, 9.6]),
            shape("VDD", "met1", [0.0, 0.0, 50.0, 5.0]),
            shape("VSS", "met5", [0.0, 0.0, 2.0, 50.0]),
            shape("vin", "met4", [0.0, 0.0, 0.3, 0.3]),
        ];
        let warning = narrow_supply(&shapes, &power, "sky130A").unwrap();
        assert!(warning.contains("VDD (1.600 um)"), "{warning}");
        assert!(!warning.contains("VSS (") && warning.contains("PDN-0233"));
        assert_eq!(narrow_supply(&shapes[2..], &power, "sky130A"), None);
        assert_eq!(narrow_supply(&shapes, &power, "gf180mcuD"), None);
    }

    #[test]
    fn supply_pins_are_connected_if_there_are_both() {
        let info = MacroLefInfo {
            lef_path: String::new(),
            macro_name: "stage".into(),
            width_um: 1.0,
            height_um: 1.0,
            class_name: None,
            pins: vec![],
            power_pins: vec![],
            ground_pins: vec![],
        };
        let supply = |pins: &[(&str, MacroPinRole)]| {
            let pins = pins.iter().map(|(name, role)| Pin {
                spec: MacroPinSpec {
                    name: name.to_string(),
                    role: *role,
                    bus_width: None,
                    capacitance_pf: None,
                },
                range: None,
            });
            let (power, problem) = supply(&info, &pins.collect::<Vec<_>>());
            let power = power.map(|p| (p.vdd_pin, p.gnd_pin, p.connect_pdn));
            (power, problem.unwrap_or_default())
        };
        use MacroPinRole::{DigitalIn, Ground, Power};
        let both = Some(("avdd".to_string(), "vss".to_string(), true));
        let pins = [("vss", Ground), ("avdd", Power), ("en", DigitalIn)];
        assert_eq!(supply(&pins), (both.clone(), String::new()));
        let (power, problem) = supply(&[("vss", Ground), ("avdd", Power), ("dvdd", Power)]);
        assert_eq!(power, both);
        assert!(problem.contains("(avdd, dvdd, vss)"), "{problem}");
        for (pins, text) in [
            (&[("vss", Ground)][..], "has no power pin"),
            (&[("avdd", Power)], "has no ground pin"),
            (&[], "has no power and ground pins"),
            (&[("a.b", Power), ("vss", Ground)], "'a.b'"),
        ] {
            let (power, problem) = supply(pins);
            assert!(power.is_none());
            assert!(problem.contains(text), "{problem}");
        }
    }
}
