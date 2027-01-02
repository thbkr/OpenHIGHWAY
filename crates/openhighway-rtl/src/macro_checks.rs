//! What is wrong with the macros of a project, as far as its sources and the LEF files tell. Tools find
//! most of this only after minutes, and some of it at the end of the flow.

use openhighway_core::{DiagnosticSeverity, MacroKind, MacroReference, ProjectManifest, Result};
use openhighway_workspace::{
    Workspace, inspect_macro_lef, is_built_as_macro, is_verilog, is_verilog_header, macro_layers,
    map_setting, named_macro, pin_extents, strap_layers,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use crate::classify::{File, is_included};
use crate::code::{Item, items};
use crate::macro_channels::narrow_channel_problems;
use crate::macro_pins::listed;
use crate::preflight::text;
use crate::structure::{DesignInstances, Outline, is_standard_cell, outline};

#[derive(Debug, Clone, PartialEq)]
pub struct MacroProblem {
    pub severity: DiagnosticSeverity,
    pub code: &'static str,
    pub instance: Option<String>,
    /// A sentence without a period.
    pub message: String,
}

impl MacroProblem {
    fn new(
        is_error: bool,
        code: &'static str,
        instance: Option<&str>,
        message: String,
    ) -> MacroProblem {
        let severity = match is_error {
            true => DiagnosticSeverity::Error,
            false => DiagnosticSeverity::Warning,
        };
        MacroProblem {
            severity,
            code,
            instance: instance.map(String::from),
            message,
        }
    }
}

/// Checks the macros that are placed in the floorplan against the RTL, and all of them against the power grid.
pub fn placement_problems(workspace: &Workspace, project: &ProjectManifest) -> Vec<MacroProblem> {
    let mut problems = supply_pin_problems(workspace, project);
    problems.extend(blocked_strap_problems(workspace, project));
    let plan = project.floorplan.as_ref();
    if plan.is_none_or(|plan| plan.macro_placements.is_empty()) {
        return problems;
    }
    let sources = project.source_files.iter();
    let sources = sources.filter(|path| is_verilog(path) || is_verilog_header(path));
    let sources = sources.map(|path| Some((path.clone(), workspace.read_lossy(path).ok()?)));
    // What is not in some of them may be in the others.
    if let Some(sources) = sources.collect::<Option<Vec<_>>>()
        && let Some(design) = design(project, &sources)
    {
        problems.extend(instance_problems(project, &design.instances));
    }
    problems.extend(power_problems(workspace, project));
    problems.extend(narrow_channel_problems(workspace, project));
    problems
}

/// The macros of a project that its RTL has instances of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsedMacros {
    pub names: BTreeSet<String>,
    /// Whether all of the RTL was understood, so that there cannot be others.
    pub is_complete: bool,
}

/// Looks for instances of the macros of a project below its top module.
pub fn used_macros(workspace: &Workspace, project: &ProjectManifest) -> UsedMacros {
    let sources = project.source_files.iter();
    let sources = sources.filter(|path| is_verilog(path) || is_verilog_header(path));
    let texts = sources.map(|path| (path.clone(), workspace.read_lossy(path).ok()));
    let texts: Vec<(String, Option<String>)> = texts.collect();
    let is_readable = texts.iter().all(|(_, text)| text.is_some());
    let texts = texts
        .into_iter()
        .filter_map(|(path, text)| Some((path, text?)));
    let Some(design) = design(project, &texts.collect::<Vec<_>>()) else {
        return UsedMacros::default();
    };
    let is_macro = |name: &str| project.macros.iter().any(|m| m.name == name);
    let modules = design.instances.instances.iter().map(|i| &i.module_name);
    UsedMacros {
        names: modules.filter(|name| is_macro(name)).cloned().collect(),
        is_complete: is_readable && design.instances.is_complete,
    }
}

/// The design of a project as its synthesis sees it. `sources` are given by path and text. None if there
/// is no top module.
pub(crate) fn design(project: &ProjectManifest, sources: &[(String, String)]) -> Option<Outline> {
    let is_librelane = project.backend_id == "librelane";
    let (parameters, defines, extra, extra_parameters) = match is_librelane {
        true => ("", "VERILOG_DEFINES", "extra_json", "SYNTH_PARAMETERS"),
        false => (
            "verilog_top_params",
            "verilog_defines",
            "extra_mk_vars",
            "VERILOG_TOP_PARAMS",
        ),
    };
    let extra = map_setting(project, extra).unwrap_or_default();
    let words = |value: &Value| -> Vec<String> {
        match value {
            Value::Array(words) => words
                .iter()
                .filter_map(|w| Some(w.as_str()?.into()))
                .collect(),
            Value::String(text) => text.split_whitespace().map(String::from).collect(),
            _ => vec![],
        }
    };
    let extra_words = extra.get(extra_parameters).map(words).unwrap_or_default();
    let mut values: Vec<(String, String)> = match is_librelane {
        true => pairs(&extra_words),
        // ORFS reads names and values in turn.
        false => {
            let turns = extra_words.chunks_exact(2);
            turns.map(|p| (p[0].clone(), p[1].clone())).collect()
        }
    };
    let given = text(project, parameters);
    let given: Vec<String> = given.split_whitespace().map(String::from).collect();
    values.extend(pairs(&given));

    let macros: Vec<&str> = project.macros.iter().map(|m| m.name.as_str()).collect();
    let mut design = outline(sources, project.top_module.trim(), &macros, &values)?;
    // They may select other parts of the sources.
    let has_defines = !text(project, defines).is_empty() || extra.contains_key("VERILOG_DEFINES");
    design.instances.is_complete &= !has_defines;
    Some(design)
}

fn quoted(names: &[&str]) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    listed(&names)
}

fn pairs(words: &[String]) -> Vec<(String, String)> {
    let pairs = words.iter().filter_map(|word| word.split_once('='));
    pairs
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

/// Finds places in the floorplan for instances that the RTL does not have. OpenROAD stops at them
/// (`MPL-0020`).
pub(crate) fn instance_problems(
    project: &ProjectManifest,
    design: &DesignInstances,
) -> Vec<MacroProblem> {
    const CODE: &str = "unknown_macro_instance";
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let problems = placements.iter().filter_map(|placement| {
        let (name, macro_name) = (&placement.instance_name, &placement.macro_name);
        let real = design.instances.iter().filter(|i| i.module_name == *macro_name);
        let real: Vec<&str> = real.map(|i| i.instance_name.as_str()).collect();
        let hint = match real[..] {
            [] => format!("It has no instance of '{macro_name}' at all"),
            [one] => format!("The instance of '{macro_name}' is '{one}'"),
            _ => format!("The instances of '{macro_name}' are {}", quoted(&real)),
        };
        let message = match design.find(name) {
            Some(found) if found.module_name == *macro_name => return None,
            Some(found) => format!(
                "'{name}' is an instance of '{}' in the RTL, not of the macro '{macro_name}'. {hint}",
                found.module_name
            ),
            None if design.lacks(name) => {
                format!("The RTL has no instance '{name}'. {hint}")
            }
            None => {
                let message = format!(
                    "'{name}' was not found in the RTL, a part of which cannot be checked here. {hint}"
                );
                return Some(MacroProblem::new(false, CODE, Some(name), message));
            }
        };
        Some(MacroProblem::new(true, CODE, Some(name), message))
    });
    problems.collect()
}

/// Finds instances of macros without a place. LibreLane does not choose one, unlike ORFS, and stops at
/// the power grid (`PDN-0235`).
pub(crate) fn unplaced_problems(
    project: &ProjectManifest,
    design: &DesignInstances,
) -> Vec<MacroProblem> {
    let extra = map_setting(project, "extra_json").unwrap_or_default();
    let is_placed_elsewhere = ["MACROS", "MACRO_PLACEMENT_CFG"]
        .iter()
        .any(|key| extra.contains_key(*key));
    if project.backend_id != "librelane" || is_placed_elsewhere {
        return vec![];
    }
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let is_registered = |name: &str| project.macros.iter().any(|m| m.name == name);
    let is_placed = |name: &str| {
        let mut places = placements.iter();
        places.any(|place| {
            design
                .find(&place.instance_name)
                .is_some_and(|found| found.instance_name == name)
        })
    };
    let open = design.instances.iter();
    let open = open.filter(|i| is_registered(&i.module_name) && !is_placed(&i.instance_name));
    let problems = open.map(|instance| {
        let name = &instance.instance_name;
        let message = format!(
            "The macro '{}' has no place in the floorplan for its instance '{name}'. LibreLane does not \
             place macros by itself, and stops with PDN-0235. Place it in the floorplan editor",
            instance.module_name
        );
        MacroProblem::new(design.is_complete, "unplaced_macro", Some(name), message)
    });
    problems.collect()
}

/// Whether the settings of the backend already say how macros are connected. Those of another backend may
/// be left from before it was changed.
pub fn has_own_connections(project: &ProjectManifest) -> bool {
    let (key, names) = match project.backend_id.as_str() {
        // The second one is the name in OpenLane.
        "librelane" => (
            "extra_json",
            &["PDN_MACRO_CONNECTIONS", "FP_PDN_MACRO_HOOKS"][..],
        ),
        _ => {
            let script = project.config.get("PDN_TCL").and_then(Value::as_str);
            if script.is_some_and(|path| !path.trim().is_empty()) {
                return true;
            }
            ("extra_mk_vars", &["PDN_TCL"][..])
        }
    };
    map_setting(project, key)
        .is_some_and(|settings| names.iter().any(|name| settings.contains_key(*name)))
}

/// Whether a supply pin of a macro can have this name: a plain word, which also is a regular expression
/// for itself. `VDD!` is a usual name for global nets.
pub fn is_pin_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_!".contains(c))
}

/// Finds supply pins in the settings of macros that their LEF files do not have. The flow connects nothing to
/// them, so the macro gets no power, and the flow stops at the power grid or only at its end (`PSM-0069`).
pub(crate) fn supply_pin_problems(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Vec<MacroProblem> {
    if has_own_connections(project) {
        return vec![];
    }
    let mut problems = Vec::new();
    for reference in &project.macros {
        let power = reference.power.as_ref().filter(|power| power.connect_pdn);
        let Some(power) = power else { continue };
        // Those of a PDK are read when the flow starts, and other checks tell what is wrong with a file.
        let Ok(Some(info)) = named_macro(workspace, &reference.lef_path, &reference.name) else {
            continue;
        };
        for (what, pin, own) in [
            ("power", power.vdd_pin.trim(), &info.power_pins),
            ("ground", power.gnd_pin.trim(), &info.ground_pins),
        ] {
            // Names have upper and lower case in LEF files as well. Those that are missing or impossible are
            // found by other checks.
            if !is_pin_name(pin) || info.pins.iter().any(|own| own.name == pin) {
                continue;
            }
            let own: Vec<&str> = own.iter().map(String::as_str).collect();
            let hint = match own[..] {
                [] => format!("The file marks none of its pins as {what}"),
                [one] => format!("Its {what} pin is '{one}'"),
                _ => format!("Its {what} pins are {}", quoted(&own)),
            };
            let message = format!(
                "The {what} pin of the macro '{}' is set to '{pin}', but its LEF file '{}' has no such pin, so the macro would get no {what} from the grid. {hint}",
                reference.name, info.lef_path
            );
            problems.push(MacroProblem::new(
                false,
                "unknown_supply_pin",
                None,
                message,
            ));
        }
    }
    problems
}

/// Metal layers of sky130 from the lowest one up.
const SKY130_METALS: [&str; 6] = ["li1", "met1", "met2", "met3", "met4", "met5"];

/// Supply pins of a macro on the highest layer that has both nets, by the index of the layer: how far
/// they reach along x and y.
type Supplies = (usize, [f64; 2]);

/// Fails if the LEF file cannot be read. None if it does not draw them.
fn supplies(workspace: &Workspace, reference: &MacroReference) -> Result<Option<Supplies>> {
    let path = reference.lef_path.as_str();
    let info = inspect_macro_lef(workspace, path)?;
    let given = reference.power.as_ref();
    let or_own = |given: Option<&str>, own: &[String]| -> Vec<String> {
        let given = given.map(str::trim).filter(|pin| !pin.is_empty());
        given.map_or(own.to_vec(), |pin| vec![pin.into()])
    };
    let power = or_own(given.map(|p| p.vdd_pin.as_str()), &info.power_pins);
    let ground = or_own(given.map(|p| p.gnd_pin.as_str()), &info.ground_pins);
    let power: Vec<&str> = power.iter().map(String::as_str).collect();
    let ground: Vec<&str> = ground.iter().map(String::as_str).collect();
    let [power, ground] = pin_extents(workspace, path, &reference.name, [&power, &ground])?;
    let mut layers = SKY130_METALS.iter().enumerate().rev();
    Ok(layers.find_map(|(level, layer)| {
        let (power, ground) = (power.get(*layer)?, ground.get(*layer)?);
        Some((level, [power[0] + ground[0], power[1] + ground[1]]))
    }))
}

/// The layer of the straps above the supply pins of a macro if the pins run along them. In sky130, no
/// layer is left between pins on met4 and the straps on met5.
fn along_straps((level, [x, y]): Supplies, is_turned: bool) -> Option<&'static str> {
    let [x, y] = if is_turned { [y, x] } else { [x, y] };
    match level {
        0..=3 => (y > 2.0 * x).then_some("met4"),
        4 => (x > 2.0 * y).then_some("met5"),
        _ => None,
    }
}

/// Whether the flow connects the macros of the project with its usual power grid.
fn has_usual_grid(project: &ProjectManifest) -> bool {
    let has_own = match project.backend_id.as_str() {
        "orfs" => false,
        "librelane" => {
            let extra = map_setting(project, "extra_json").unwrap_or_default();
            let mut names = ["PDN_CFG", "FP_PDN_CFG"].iter();
            names.any(|name| extra.contains_key(*name))
        }
        _ => return false,
    };
    !has_own && !has_own_connections(project)
}

/// Macros of a project that use the layer of the straps that would bring them power.
#[derive(Debug, Clone)]
pub struct BlockedStraps<'a> {
    pub layer: &'static str,
    /// In the order of the project.
    pub macros: Vec<&'a MacroReference>,
}

/// Finds macros with shapes on the highest layer of the power grid, by their LEF files. None if there are none,
/// if no file can be read, or if the project has a power grid of its own.
pub fn blocked_straps<'a>(
    workspace: &Workspace,
    project: &'a ProjectManifest,
) -> Option<BlockedStraps<'a>> {
    let layers = strap_layers(&project.pdk).filter(|_| has_usual_grid(project))?;
    // A block that becomes a macro itself has no higher straps.
    let layer = match is_built_as_macro(project) {
        true => layers.below,
        false => layers.top,
    };
    let is_blocking = |reference: &&MacroReference| {
        let power = reference.power.as_ref();
        power.is_none_or(|power| power.connect_pdn)
            && macro_layers(workspace, &reference.lef_path, &reference.name)
                .is_ok_and(|used| used.contains(layer))
    };
    let macros: Vec<&MacroReference> = project.macros.iter().filter(is_blocking).collect();
    (!macros.is_empty()).then_some(BlockedStraps { layer, macros })
}

/// Finds macros that leave no space for the straps above them. The flow stops at the power grid then
/// (`PDN-0233`), or only at its end (`PSM-0069`).
pub fn blocked_strap_problems(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Vec<MacroProblem> {
    let Some(BlockedStraps { layer, macros }) = blocked_straps(workspace, project) else {
        return vec![];
    };
    let problems = macros.into_iter().map(|reference| {
        let advice = match (is_built_as_macro(project), reference.kind) {
            (true, _) => format!(
                "\"Build as Hard Macro\" leaves the straps above to the chip around this design. Turn it off, or use a macro that stays below {layer}"
            ),
            (false, Some(MacroKind::Analog)) => {
                format!("Draw its layout without {layer}, and package it again")
            }
            _ => "Run the block again with \"Build as Hard Macro\" enabled in its Flow Config, which leaves the layer to this chip, and package it again".into(),
        };
        let message = format!(
            "The macro '{}' has shapes on {layer}, the layer whose straps have to bring it power. The floorplan will probably stop with PDN-0233, or the flow with PSM-0069 at its end. {advice}",
            reference.name
        );
        MacroProblem::new(false, "macro_blocks_top_straps", None, message)
    });
    problems.collect()
}

/// Finds macros that the power grid of sky130 cannot reach. The flow stops at the power grid then
/// (`PDN-0233`), or only at its end if one of the pins happens to be connected (`PSM-0069`).
pub(crate) fn power_problems(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Vec<MacroProblem> {
    if !project.pdk.starts_with("sky130") || !has_usual_grid(project) {
        return vec![];
    }
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let mut problems = Vec::new();
    for reference in &project.macros {
        let name = reference.name.as_str();
        let given = reference.power.as_ref();
        if given.is_some_and(|power| !power.connect_pdn) {
            continue;
        }
        let mut placed = placements
            .iter()
            .filter(|p| p.macro_name == name)
            .peekable();
        if placed.peek().is_none() {
            continue;
        }
        let supplies = supplies(workspace, reference);
        let is_memory = name.starts_with("sky130_sram_");
        for placement in placed {
            let turn = placement.orientation.as_str();
            let is_turned = ["E", "W", "FE", "FW"].contains(&turn);
            let along = match supplies {
                Ok(supplies) => supplies.and_then(|supplies| along_straps(supplies, is_turned)),
                // What is known about them without their files.
                Err(_) => (is_turned && is_memory).then_some("met5"),
            };
            let instance = &placement.instance_name;
            let outcome = "The flow then stops with PDN-0233, or with PSM-0069 at its very end";
            let message = match along {
                Some(layer) if is_turned => format!(
                    "'{instance}' is turned by 90 degrees ({turn}), so the supply pins of '{name}' run along \
                     the straps on {layer} and get no power. {outcome}. Use the orientation N, S, FN or FS"
                ),
                Some(layer) => format!(
                    "The supply pins of '{name}' run along the straps on {layer}, so '{instance}' only gets \
                     power if some happen to be above them. {outcome}. E, W, FE or FW is safer"
                ),
                None if is_turned && supplies.is_err() => format!(
                    "'{instance}' is turned by 90 degrees ({turn}), and the supply pins of '{name}' cannot be \
                     checked here. It gets no power if they run along the straps on met5. {outcome}"
                ),
                None => continue,
            };
            let code = "macro_pins_along_straps";
            let is_error = is_turned && is_memory;
            problems.push(MacroProblem::new(is_error, code, Some(instance), message));
        }
    }
    problems
}

/// Beginnings of the names of memories that the PDKs have models of.
const MEMORIES: [&str; 5] = [
    "sky130_sram_",
    "gf180mcu_fd_ip_sram",
    "gf180mcu_ocd_ip_sram",
    "RM_IHPSG13_",
    "fakeram",
];

fn is_pdk_memory(module: &str) -> bool {
    MEMORIES.iter().any(|name| module.starts_with(name))
}

/// Whether a module is a cell of the PDK, such as a gate, a pad or a transistor. Memories are not among
/// them, since the flows do not know those.
fn is_pdk_cell(pdk: &str, module: &str) -> bool {
    let has_drive = |separator: &str, end: &str| {
        let name = module.split_once(end).map(|(name, _)| name);
        let drive = name.and_then(|name| name.rsplit_once(separator));
        drive.is_some_and(|(_, drive)| drive.starts_with(|c: char| c.is_ascii_digit()))
    };
    if is_pdk_memory(module) {
        return false;
    }
    is_standard_cell(module)
        || ["sky130_", "gf180mcu_", "sg13g2_", "sg13cmos5l_"]
            .iter()
            .any(|name| module.starts_with(name))
        || match pdk {
            "nangate45" => {
                let drive = module.rsplit_once("_X").map(|(_, drive)| drive);
                drive.is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
            }
            "asap7" => has_drive("x", "_ASAP7_75t_"),
            _ => false,
        }
}

/// Whether a design is complete without the source of a module, because it is a hard macro of the project or a cell
/// of the PDK.
pub(crate) fn needs_no_source(project: &ProjectManifest, module: &str) -> bool {
    project.macros.iter().any(|m| m.name == module) || is_pdk_cell(&project.pdk, module)
}

/// Settings that add modules or cells beside the sources.
const MORE_MODULES: [&str; 12] = [
    "ADDITIONAL_LEFS",
    "ADDITIONAL_LIBS",
    "ADDITIONAL_TYP_LIBS",
    "BLOCKS",
    "EXTRA_LEFS",
    "EXTRA_LIBS",
    "EXTRA_VERILOG_MODELS",
    "MACROS",
    "SYNTH_BLACKBOXES",
    "VERILOG_FILES",
    "VERILOG_FILES_BLACKBOX",
    "VERILOG_INCLUDE_DIRS",
];

fn has_more_modules(project: &ProjectManifest) -> bool {
    let key = match project.backend_id.as_str() {
        "librelane" => "extra_json",
        _ => "extra_mk_vars",
    };
    // What cannot be read may have anything.
    map_setting(project, key)
        .is_none_or(|extra| MORE_MODULES.iter().any(|name| extra.contains_key(*name)))
}

/// Finds modules that the design needs, but that neither the sources nor the PDK have. Synthesis stops
/// at them.
pub(crate) fn missing_modules(
    project: &ProjectManifest,
    files: &[File],
    design: &Outline,
) -> Vec<MacroProblem> {
    const MAX_REPORTED: usize = 20;
    if has_more_modules(project) {
        return vec![];
    }
    let mut missing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for instance in &design.instances.instances {
        let module = instance.module_name.as_str();
        let is_known = design.modules.iter().any(|name| name == module)
            || files
                .iter()
                .any(|file| file.source.primitives.contains(module))
            || needs_no_source(project, module);
        if !is_known {
            let users = missing.entry(module).or_default();
            users.push(&instance.instance_name);
        }
    }
    // It may be in a file that is only included.
    let includes = files.iter().flat_map(|file| &file.source.includes);
    let has_all = includes.clone().all(|include| {
        let mut files = files.iter();
        files.any(|file| is_included(file.path, include))
    });
    let is_certain = has_all && design.instances.is_complete;
    let problems = missing.into_iter().take(MAX_REPORTED).map(|(module, users)| {
        let hint = match is_pdk_memory(module) {
            true => {
                "It is a memory of the PDK, so register its LEF, GDS and Liberty files as a macro"
            }
            false => {
                "Add the file that defines it, or register it as a macro if it is a hard block"
            }
        };
        // Such as an instance in a branch of a generate block that is not taken.
        let doubt = match is_certain {
            true => "",
            false => ". Not all of the design could be evaluated here, so it may not need this module",
        };
        let message = format!(
            "No source file has the module '{module}' of {}. {hint}{doubt}",
            quoted(&users)
        );
        MacroProblem::new(is_certain, "missing_module", None, message)
    });
    problems.collect()
}

/// A model for simulation among the sources, in place of a hard macro: its file and name.
#[derive(Debug, PartialEq)]
pub(crate) struct Model<'a> {
    pub(crate) path: &'a str,
    pub(crate) module: &'a str,
    pub(crate) is_registered: bool,
}

/// Finds models of macros that describe what they do. Synthesis cannot read many of them, and would build
/// the others of flip-flops. Empty modules are fine.
pub(crate) fn behavioral_models<'a>(
    macros: &[MacroReference],
    files: &[File<'a>],
) -> Vec<Model<'a>> {
    let modules = files.iter().flat_map(|file| {
        let modules = file.source.modules.iter().filter(|module| !module.is_other);
        modules.map(|module| (file.path, module))
    });
    let models = modules.filter_map(|(path, module)| {
        let is_registered = macros.iter().any(|m| m.name == module.name);
        let does_something = || {
            let mut items = items(&module.body).into_iter();
            items.any(|item| !matches!(item, Item::Declaration(_) | Item::Macro(_)))
        };
        ((is_registered || is_pdk_memory(module.name)) && does_something()).then_some(Model {
            path,
            module: module.name,
            is_registered,
        })
    });
    models.collect()
}

/// Finds macros that synthesis does not know. OpenHIGHWAY makes an empty module for LibreLane from the
/// LEF, and ORFS takes them from the Liberty file.
pub(crate) fn missing_stubs(
    workspace: &Workspace,
    project: &ProjectManifest,
    design: &Outline,
) -> Vec<MacroProblem> {
    if has_more_modules(project) {
        return vec![];
    }
    let is_used = |name: &str| {
        design
            .instances
            .instances
            .iter()
            .any(|i| i.module_name == name)
    };
    let is_defined = |name: &str| design.modules.iter().any(|module| module == name);
    let open = project.macros.iter();
    let open = open.filter(|m| is_used(&m.name) && !is_defined(&m.name));
    let problems = open.filter_map(|reference| {
        let name = &reference.name;
        let problem = match project.backend_id.as_str() {
            "librelane" => {
                // Those of a PDK are read when the flow starts.
                let path = workspace.relative_path(&reference.lef_path).ok()?;
                let e = inspect_macro_lef(workspace, &path).err()?;
                format!("LibreLane needs an empty module for it, which cannot be made from its LEF file: {e}")
            }
            _ => {
                let library = reference.lib_path.as_deref().unwrap_or_default();
                if !library.trim().is_empty() {
                    return None;
                }
                "ORFS needs a Liberty file for it, or an empty module '(* blackbox *)' in the sources"
                    .into()
            }
        };
        let message = format!("Synthesis does not know the macro '{name}'. {problem}");
        Some(MacroProblem::new(true, "missing_macro_stub", None, message))
    });
    problems.collect()
}
