//! Validated project settings and the `config.mk` / `constraint.sdc` generated from them.
//!
//! Values end up in a makefile and a Tcl script, both of which can run commands. Everything is
//! therefore checked here before it is written.

use openhighway_backend_common::{
    Area, Chip, SLANG_SINGLE_UNIT, Settings, check, include_dirs, is_identifier, is_name_char,
    is_plain_path, is_systemverilog, macro_files, without_circuits,
};
use openhighway_core::{ConfigSchema, CoreError, GeneratedConfigBundle, ProjectManifest, Result};
use openhighway_executor::RtlOptions;
use openhighway_reports::platform_time_unit_ns;
use openhighway_rtl::{ChipPorts, module_ports};
use openhighway_workspace::{BUILD_AS_MACRO, StrapLayers, chip_wrapper, strap_layers};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

use crate::floorplan;

/// Makefile variables that cannot be set by the user. With the first ones, the results would not be
/// found where they are expected. The others decide what `make` executes.
const RESERVED_VARIABLES: [&str; 23] = [
    "DESIGN_CONFIG",
    "DESIGN_NAME",
    "DESIGN_NICKNAME",
    "FLOW_HOME",
    "FLOW_VARIANT",
    "LOG_DIR",
    "OBJECTS_DIR",
    "PLATFORM",
    "REPORTS_DIR",
    "RESULTS_DIR",
    "WORK_HOME",
    "BASH_ENV",
    "ENV",
    "GNUMAKEFLAGS",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "MAKE",
    "MAKEFILES",
    "MAKEFILE_LIST",
    "MAKEFLAGS",
    "PATH",
    "PYTHONPATH",
    "SHELL",
];

/// Tcl scripts of the user, by the variable of ORFS, which is also the name of the setting.
const SCRIPTS: [&str; 2] = ["PDN_TCL", "FOOTPRINT_TCL"];

pub(crate) const CONFIG_MK: &str = "config.mk";
pub(crate) const CONSTRAINT_SDC: &str = "constraint.sdc";
const PADRING_TCL: &str = "padring.tcl";

/// `CORE_MARGIN` of the platform `ihp-sg13g2`.
const IHP_CORE_MARGIN: f64 = 17.5;
/// Width of its power ring, with the space between that and the core, and to where the rows begin.
const IHP_RING: f64 = 16.6;

/// The project as the flow builds it: inside of a chip, the instances of the design have longer names, and
/// its ports are not at the edge.
fn inside_of_chip(project: &ProjectManifest) -> ProjectManifest {
    let mut project = project.clone();
    if let Some(plan) = &mut project.floorplan {
        plan.io_pin_groups.clear();
        for placement in &mut plan.macro_placements {
            let name = &mut placement.instance_name;
            *name = format!("{}/{}", Chip::CORE, name.trim());
        }
    }
    project
}

/// `sources` have the path and the text of the Verilog files, which tell the ports of a design that gets a
/// padring around it. Without them, the wrapper of such a chip is left out.
pub(crate) fn generate(
    project: &ProjectManifest,
    schema: &ConfigSchema,
    sources: Option<&[(String, String)]>,
) -> Result<GeneratedConfigBundle> {
    let project = &without_circuits(project);
    let settings = Settings::new(project, schema);

    let design = &project.top_module;
    check(design, "top module", is_identifier)?;
    let pdk = &project.pdk;
    check(pdk, "PDK", |s| s.chars().all(is_name_char))?;
    let clock_port = settings.text("clock_port")?;
    check(&clock_port, "clock port", |s| {
        s.chars().all(|c| is_name_char(c) || "[].".contains(c))
    })?;
    if project.source_files.is_empty() {
        return Err(CoreError::Config(
            "at least one Verilog source file is required".into(),
        ));
    }
    for file in &project.source_files {
        check(file, "source file path", is_plain_path)?;
    }

    let period_ns = settings.number("clock_period_ns")?;
    let period = period_ns / platform_time_unit_ns(pdk);
    let utilization = settings.number("core_utilization")?;
    let density = settings.number("place_density")?;
    let abc_area = match settings.text("abc_area")?.as_str() {
        "area" => 1,
        _ => 0,
    };

    let rtl = rtl_options(project, schema)?;
    let include_dirs = &rtl.include_dirs;
    let mut frontend = String::new();
    if !include_dirs.is_empty() {
        frontend += &format!("export VERILOG_INCLUDE_DIRS = {}\n", include_dirs.join(" "));
    }
    let defines = &rtl.defines;
    if !defines.is_empty() {
        let defines = defines.iter().map(|define| format!("-D{define}"));
        frontend += &format!("export VERILOG_DEFINES = {}\n", join(defines));
    }
    let chip = Chip::of(project, sources.unwrap_or_default(), &rtl.parameters)?;
    // The wrapper has them inside.
    if !rtl.parameters.is_empty() && chip.is_none() {
        // ORFS reads names and values in turn.
        let parameters = rtl.parameters.iter();
        let parameters = parameters.map(|(name, value)| format!("{name} {value}"));
        frontend += &format!("export VERILOG_TOP_PARAMS = {}\n", join(parameters));
    }
    if settings.flag("synth_hierarchical")? {
        frontend += "export SYNTH_HIERARCHICAL = 1\n";
    }
    if rtl.slang.is_some() {
        frontend += "export SYNTH_HDL_FRONTEND = slang\n";
        if !include_dirs.is_empty() {
            frontend += &format!("export SYNTH_SLANG_ARGS = {SLANG_SINGLE_UNIT}\n");
        }
    }
    let custom_sdc = settings.optional_file("custom_sdc_file")?;
    let sdc_file = match &custom_sdc {
        Some(path) => format!("export SDC_FILE = {path}"),
        None => {
            format!("export SDC_FILE     := $(dir $(lastword $(MAKEFILE_LIST))){CONSTRAINT_SDC}")
        }
    };
    let aspect_ratio = settings.optional_number("core_aspect_ratio")?;
    let margin = settings.optional_number("core_margin")?;
    // ORFS accepts only one way to give the size.
    if let Some(chip) = &chip {
        // The rings of the power grid are between the I/O cells and the core.
        let needed = chip.ring_um
            + if pdk == "ihp-sg13g2" {
                IHP_CORE_MARGIN
            } else {
                0.0
            };
        if chip.core_um[0] < needed {
            return Err(CoreError::Config(format!(
                "the padring needs a margin of at least {needed} um between the die and the core, for its cells and the power grid, but has {} um",
                chip.core_um[0]
            )));
        }
    }
    let has_own_grid = settings.optional_text("PDN_TCL")?.is_some()
        || settings
            .key_values("extra_mk_vars")?
            .iter()
            .any(|(name, _)| name == "PDN_TCL");
    let block = match settings.flag(BUILD_AS_MACRO)? {
        true => Some(block_layers(pdk, chip.is_some())?),
        false => None,
    };
    // A power grid of the user wins.
    let block_grid = block.filter(|_| !has_own_grid);
    let size = match settings.die_size("die_area", "core_area")? {
        // The padring only fits to its own.
        _ if let Some(chip) = &chip => format!(
            "export DIE_AREA         = {}\nexport CORE_AREA        = {}",
            corners(chip.die_um),
            corners(chip.core_um)
        ),
        Some(size) => {
            let core = match size.core {
                // A power grid of the user may have none, and that of a block has none.
                Some(core) if pdk == "ihp-sg13g2" && !has_own_grid && block.is_none() => {
                    with_ring(size.die, core)
                }
                Some(core) => core,
                None => default_core(pdk, size.die)?,
            };
            format!(
                "export DIE_AREA         = {}\nexport CORE_AREA        = {}",
                corners(size.die),
                corners(core)
            )
        }
        None => {
            let mut size = format!("export CORE_UTILIZATION = {utilization}");
            if let Some(ratio) = aspect_ratio {
                size += &format!("\nexport CORE_ASPECT_RATIO = {ratio}");
            }
            if let Some(margin) = margin {
                size += &format!("\nexport CORE_MARGIN = {margin}");
            }
            size
        }
    };
    let floorplan = match &chip {
        Some(_) => floorplan::generate(&inside_of_chip(project), None)?,
        None => floorplan::generate(project, block_grid)?,
    };
    // Results stay in the directories of the design.
    let mut verilog = project.source_files.clone();
    let mut padring = String::new();
    if chip.is_some() {
        verilog.extend(chip_wrapper(project));
        padring = format!(
            "# The chip around '{design}', with its padring\n\
             export DESIGN_NICKNAME = {design}\n\
             export FOOTPRINT_TCL := $(dir $(lastword $(MAKEFILE_LIST))){PADRING_TCL}\n\n"
        );
    }
    let (design, clock_port) = match &chip {
        Some(chip) => {
            let port = chip.port_of(&clock_port);
            if port.is_none() && custom_sdc.is_none() {
                return Err(CoreError::Config(format!(
                    "no pad of the padring has the clock port '{clock_port}' as its signal"
                )));
            }
            (&chip.top_module, port.unwrap_or_default().to_string())
        }
        None => (design, clock_port),
    };
    // They replace what comes from the floorplan editor.
    let mut own_scripts = String::new();
    for key in SCRIPTS {
        if let Some(path) = settings.optional_file(key)? {
            own_scripts += &format!("export {key} = {path}\n");
        }
    }
    let tuning = tuning(&settings, pdk, block)?;
    let extra = extra_variables(&settings, pdk)?;

    let config_mk = format!(
        "# Generated by OpenHIGHWAY (ORFS Adapter) — safe to commit to Git\n\
         # Source paths are relative to the project root, where `make` is started.\n\
         export DESIGN_NAME = {design}\n\
         export PLATFORM    = {pdk}\n\n\
         {padring}\
         export VERILOG_FILES = \\\n    {verilog}\n\
         {frontend}\
         {sdc_file}\n\n\
         {size}\n\
         {macros}{own_scripts}\
         export PLACE_DENSITY    = {density:.2}\n\
         export ABC_AREA         = {abc_area}\n\
         {tuning}{extra}",
        verilog = verilog.join(" \\\n    "),
        macros = floorplan.variables,
    );

    let mut files = BTreeMap::from([(CONFIG_MK.into(), config_mk)]);
    let scripts = floorplan.scripts.into_iter();
    files.extend(scripts.map(|(name, script)| (name.into(), script)));
    if let Some(chip) = &chip {
        files.insert(PADRING_TCL.into(), chip.script.clone());
        let wrapper = sources.map(|_| (format!("{}.v", chip.top_module), chip.wrapper.clone()));
        files.extend(wrapper);
    }
    if custom_sdc.is_some() {
        return Ok(GeneratedConfigBundle { files });
    }
    let constraint_sdc = format!(
        "# Generated by OpenHIGHWAY — change it through the project settings\n\
         current_design {design}\n\n\
         set clk_name   core_clock\n\
         set clk_port   [get_ports {{{clock_port}}}]\n\
         # {period_ns} ns, in the time unit of the {pdk} libraries\n\
         set clk_period {period:.3}\n\n\
         create_clock -name $clk_name -period $clk_period $clk_port\n\
         {delays}",
        delays = io_delays(project, sources.unwrap_or_default(), &clock_port),
    );

    files.insert(CONSTRAINT_SDC.into(), constraint_sdc);
    Ok(GeneratedConfigBundle { files })
}

/// The same delay for all inputs and outputs but the clock.
fn io_delays(project: &ProjectManifest, sources: &[(String, String)], clock_port: &str) -> String {
    let core = module_ports(sources, project.top_module.trim());
    let Some(chip) = ChipPorts::of(project, &core) else {
        return "set non_clock_inputs [all_inputs -no_clocks]\n\
                set_input_delay  [expr { $clk_period * 0.2 }] -clock $clk_name $non_clock_inputs\n\
                set_output_delay [expr { $clk_period * 0.2 }] -clock $clk_name [all_outputs]\n"
            .into();
    };
    let (inputs, outputs) = chip.sdc_ports(&[clock_port]);
    let command = |name: &str, ports: Option<String>| {
        ports.map_or(String::new(), |ports| {
            format!("{name} [expr {{ $clk_period * 0.2 }}] -clock $clk_name {ports}\n")
        })
    };
    let inputs = command("set_input_delay ", inputs);
    let outputs = command("set_output_delay", outputs);
    format!(
        "# All pads are inout ports in Verilog. These are their directions in the padring.\n{inputs}{outputs}"
    )
}

/// The clock port in the constraints that [`generate`] writes.
pub(crate) fn clock_port(constraint_sdc: &str) -> Option<&str> {
    let mut lines = constraint_sdc.lines();
    let port = lines.find_map(|line| line.strip_prefix("set clk_port "))?;
    port.trim().strip_prefix("[get_ports {")?.strip_suffix("}]")
}

/// What is not right with the padring of the chip, but does not stop the flow.
pub(crate) fn padring_warnings(
    project: &ProjectManifest,
    sources: &[(String, String)],
) -> Result<Vec<String>> {
    let chip = Chip::of(project, sources, &[])?;
    Ok(chip.map(|chip| chip.warnings).unwrap_or_default())
}

/// How the synthesis reads the sources according to the settings, except for additional variables.
fn rtl_options(project: &ProjectManifest, schema: &ConfigSchema) -> Result<RtlOptions> {
    let settings = Settings::new(project, schema);
    let use_slang = match settings.text("hdl_frontend")?.as_str() {
        "auto" => project.source_files.iter().any(|f| is_systemverilog(f)),
        frontend => frontend == "slang",
    };
    let include_dirs = include_dirs(&project.source_files);
    let mut slang = Vec::new();
    if !include_dirs.is_empty() {
        slang.push(SLANG_SINGLE_UNIT.into());
    }
    Ok(RtlOptions {
        files: project.source_files.clone(),
        include_dirs,
        defines: settings.defines("verilog_defines")?,
        parameters: settings.parameters("verilog_top_params")?,
        slang: use_slang.then_some(slang),
        drops_initial_values: use_slang,
        top_module: None,
    })
}

/// How the synthesis reads the sources: `read_design_sources` in `synth_preamble.tcl` of ORFS.
pub(crate) fn synthesis_options(
    project: &ProjectManifest,
    schema: &ConfigSchema,
) -> Result<RtlOptions> {
    let project = &without_circuits(project);
    let mut rtl = rtl_options(project, schema)?;
    if let Some(wrapper) = chip_wrapper(project) {
        let module = Path::new(&wrapper).file_stem();
        rtl.top_module = module.map(|name| name.to_string_lossy().into_owned());
        rtl.files.push(wrapper);
        rtl.parameters.clear();
    }
    let extra = Settings::new(project, schema).key_values("extra_mk_vars")?;
    let words = |name: &str| -> Option<Vec<String>> {
        let words = extra.get(name)?.as_str()?.split_whitespace();
        Some(words.map(String::from).collect())
    };
    if let Some(files) = words("VERILOG_FILES") {
        rtl.files = files;
    }
    if let Some(dirs) = words("VERILOG_INCLUDE_DIRS") {
        rtl.include_dirs = dirs;
    }
    if let Some(defines) = words("VERILOG_DEFINES") {
        let defines = defines.iter().map(|word| word.trim_start_matches("-D"));
        // `-D NAME` is possible as well.
        let defines = defines.filter(|define| !define.is_empty());
        rtl.defines = defines.map(String::from).collect();
    }
    if let Some(parameters) = words("VERILOG_TOP_PARAMS") {
        let pairs = parameters.chunks_exact(2);
        rtl.parameters = pairs.map(|p| (p[0].clone(), p[1].clone())).collect();
    }
    let user_arguments = words("SYNTH_SLANG_ARGS");
    if let Some(frontend) = words("SYNTH_HDL_FRONTEND") {
        let is_slang = frontend == ["slang"];
        rtl.slang = is_slang.then(|| rtl.slang.unwrap_or_default());
        rtl.drops_initial_values = is_slang;
    }
    if let Some(slang) = &mut rtl.slang {
        let fixed = ["--keep-hierarchy", "--compat=vcs", "--ignore-assertions"];
        let own = user_arguments.unwrap_or_else(|| slang.clone());
        *slang = fixed.map(String::from).into_iter().chain(own).collect();
    }
    Ok(rtl)
}

fn join(words: impl Iterator<Item = String>) -> String {
    words.collect::<Vec<_>>().join(" ")
}

/// Without the noise of floating point numbers.
fn rounded(number: f64) -> f64 {
    (number * 1e6).round() / 1e6
}

/// The layers of the power grid that a block and the chip around it share.
fn block_layers(pdk: &str, is_chip: bool) -> Result<StrapLayers> {
    if is_chip {
        return Err(CoreError::Config(format!(
            "'{BUILD_AS_MACRO}' is for a block inside of a chip, but this design has a padring. Turn off one of them"
        )));
    }
    strap_layers(pdk).ok_or_else(|| {
        CoreError::Config(format!(
            "'{BUILD_AS_MACRO}' does not know the power grid of '{pdk}'. Turn it off, and set 'max_routing_layer' and 'PDN_TCL' instead"
        ))
    })
}

const MAX_ROUTING_LAYER: &str = "MAX_ROUTING_LAYER";

/// A line that sets the lowest or the highest layer for wires. Some platforms set them without a look at what the
/// design wants, which only an `override` survives.
fn export_layer(pdk: &str, name: &str, layer: &str) -> String {
    let directive = match pdk {
        "nangate45" | "sky130hs" => "override export",
        _ => "export",
    };
    format!("{directive} {name} = {layer}\n")
}

/// Routing and timing repair. Unset values are left to the platform. A `block` in a chip has no wires on the layer
/// of the highest straps, unless the settings say so.
fn tuning(settings: &Settings, pdk: &str, block: Option<StrapLayers>) -> Result<String> {
    let extra = settings.key_values("extra_mk_vars")?;
    let limit = block.filter(|_| !extra.contains_key(MAX_ROUTING_LAYER));
    let mut lines = String::new();
    for (key, name, default) in [
        ("min_routing_layer", "MIN_ROUTING_LAYER", None),
        (
            "max_routing_layer",
            MAX_ROUTING_LAYER,
            limit.map(|layers| layers.below),
        ),
    ] {
        let layer = settings.optional_checked(key, "routing layer", is_identifier)?;
        if let Some(layer) = layer.or(default.map(String::from)) {
            lines += &export_layer(pdk, name, &layer);
        }
    }
    let mut export = |name: &str, value: Option<String>| {
        if let Some(value) = value {
            lines += &format!("export {name} = {value}\n");
        }
    };
    let adjustment = settings.optional_number("routing_layer_adjustment")?;
    export(
        "ROUTING_LAYER_ADJUSTMENT",
        adjustment.map(|n| n.to_string()),
    );
    let percent = settings.optional_integer("tns_end_percent")?;
    export("TNS_END_PERCENT", percent.map(|n| n.to_string()));
    for (key, name) in [
        ("setup_slack_margin", "SETUP_SLACK_MARGIN"),
        ("hold_slack_margin", "HOLD_SLACK_MARGIN"),
    ] {
        let margin_ns = settings.optional_number(key)?;
        let margin = margin_ns.map(|ns| rounded(ns / platform_time_unit_ns(pdk)));
        export(name, margin.map(|n| n.to_string()));
    }
    Ok(lines)
}

/// Whatever ORFS knows beyond the other settings. Comes last, so that it wins.
fn extra_variables(settings: &Settings, pdk: &str) -> Result<String> {
    const KEY: &str = "extra_mk_vars";
    let invalid =
        |name: &str, problem: &str| Err(CoreError::Config(format!("'{KEY}': '{name}' {problem}")));
    let variables = settings.key_values(KEY)?;
    let mut lines = String::new();
    for (name, value) in &variables {
        let is_name = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) || !name.chars().all(is_name) {
            return invalid(name, "is not a name of upper case letters, digits and '_'");
        }
        // `OPENROAD_EXE`, `YOSYS_CMD` and the like name programs to run.
        let is_program = name.ends_with("_EXE") || name.ends_with("_CMD");
        if is_program || RESERVED_VARIABLES.contains(&name.as_str()) {
            return invalid(name, "is set by OpenHIGHWAY and cannot be changed here");
        }
        let value = match value {
            Value::String(text) => text.trim().to_string(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => u8::from(*flag).to_string(),
            _ => return invalid(name, "must be text, a number, or true or false"),
        };
        if !value.chars().all(is_plain_value_char) {
            return invalid(
                name,
                "has a value with characters that are special to make or the shell",
            );
        }
        match name.as_str() {
            "MIN_ROUTING_LAYER" | MAX_ROUTING_LAYER => lines += &export_layer(pdk, name, &value),
            _ => {
                lines += format!("export {name} = {value}").trim_end();
                lines.push('\n');
            }
        }
    }
    if !lines.is_empty() {
        lines.insert_str(0, "\n# Additional variables from the project settings\n");
    }
    Ok(lines)
}

/// Recipes of ORFS paste some variables into shell commands without quotes.
fn is_plain_value_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || " _-+.,:/=@%{}*?~^".contains(c)
}

/// Files the flow reads: the sources, macros, and constraints written by the user.
pub(crate) fn input_files(project: &ProjectManifest, schema: &ConfigSchema) -> Result<Vec<String>> {
    let mut files = without_circuits(project).source_files;
    files.extend(macro_files(project));
    let settings = Settings::new(project, schema);
    for key in ["custom_sdc_file"].iter().chain(&SCRIPTS) {
        files.extend(settings.optional_file(key)?);
    }
    Ok(files)
}

fn corners(area: Area) -> String {
    area.map(|n| n.to_string()).join(" ")
}

/// A given core, but with the usual margin on each side that has no space for the ring of `ihp-sg13g2`. Its
/// floorplan always fails there (`PDN-0351`).
fn with_ring(die: Area, core: Area) -> Area {
    let inner = [0, 1, 2, 3].map(|side| match (core[side] - die[side]).abs() < IHP_RING {
        true if side < 2 => die[side] + IHP_CORE_MARGIN,
        true => die[side] - IHP_CORE_MARGIN,
        false => core[side],
    });
    match inner[0] < inner[2] && inner[1] < inner[3] {
        true => inner,
        false => core,
    }
}

/// Leaves space for the pins around the core, and for the power ring if the platform has one.
fn default_core(pdk: &str, die: Area) -> Result<Area> {
    let [x0, y0, x1, y1] = die;
    let margin = match pdk {
        "ihp-sg13g2" => IHP_CORE_MARGIN,
        _ => ((x1 - x0).min(y1 - y0) * 0.05).min(10.0),
    };
    // Without the noise of floating point numbers.
    let round = |n: f64| (n * 1e3).round() / 1e3;
    let core = [x0 + margin, y0 + margin, x1 - margin, y1 - margin].map(round);
    if core[0] < core[2] && core[1] < core[3] {
        Ok(core)
    } else {
        Err(CoreError::Config(format!(
            "'die_area' has no space for the usual margin of {margin} um. Make it larger, or set 'core_area'"
        )))
    }
}

/// Optional ORFS location configured for this project.
pub(crate) fn flow_home(project: &ProjectManifest) -> Option<&str> {
    project
        .config
        .get("flow_home")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
