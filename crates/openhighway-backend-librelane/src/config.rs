//! Validated project settings and the `config.json` generated from them.
//!
//! LibreLane evaluates strings such as `expr::...` and expands `$` and `*` in paths, so values are
//! checked here before they are written.

use openhighway_backend_common::{
    SLANG_SINGLE_UNIT, Settings, check, include_dirs, is_identifier, is_name_char, is_plain_path,
    is_systemverilog, without_circuits,
};
use openhighway_core::{ConfigSchema, CoreError, GeneratedConfigBundle, ProjectManifest, Result};
use openhighway_executor::RtlOptions;
use openhighway_workspace::BUILD_AS_MACRO;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

use crate::floorplan::{self, PIN_ORDER_CFG};
use crate::power::{self, PDN_MACROS_TCL};

pub(crate) const CONFIG_JSON: &str = "config.json";

/// Where to find LibreLane and the PDK on the machine that runs the flow.
#[derive(Debug, Default, PartialEq, Serialize)]
pub(crate) struct ToolSettings {
    pub(crate) librelane_home: Option<String>,
    pub(crate) pdk_root: Option<String>,
    pub(crate) std_cell_library: Option<String>,
}

pub(crate) fn generate(
    project: &ProjectManifest,
    schema: &ConfigSchema,
) -> Result<GeneratedConfigBundle> {
    let settings = Settings::new(project, schema);
    // Not part of the file, but mistakes should surface here instead of in the middle of a run.
    let tools = tool_settings(project, schema)?;

    let project = &without_circuits(project);
    let design = &project.top_module;
    check(design, "top module", is_identifier)?;
    let clock_port = settings.text("CLOCK_PORT")?;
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

    let mut config = Map::from_iter([
        ("DESIGN_NAME".to_string(), json!(design)),
        // Relative to the project root, where LibreLane is started. Its `dir::` prefix means the
        // directory of this file, and LibreLane 2 does not allow leaving that.
        ("VERILOG_FILES".into(), json!(project.source_files)),
        ("CLOCK_PORT".into(), json!(clock_port)),
        (
            "CLOCK_PERIOD".into(),
            json!(settings.number("CLOCK_PERIOD")?),
        ),
    ]);
    // Left out unless configured: the defaults are tuned for each PDK.
    for key in ["FP_CORE_UTIL", "PL_TARGET_DENSITY_PCT"] {
        if let Some(value) = settings.optional_number(key)? {
            config.insert(key.into(), json!(value));
        }
    }

    let use_slang = match settings.text("USE_SLANG")?.as_str() {
        "auto" => project.source_files.iter().any(|f| is_systemverilog(f)),
        choice => choice == "true",
    };
    let include_dirs = include_dirs(&project.source_files);
    let extra = extra_settings(&settings, design)?;
    let no_flat = settings.flag("SYNTH_NO_FLAT")?;
    let keep_hierarchy = match extra.get(HIERARCHY_MODE) {
        Some(mode) => mode != "flatten",
        None => no_flat,
    };
    // LibreLane 3 takes it for the old name of the other one, and would prefer it.
    if no_flat && !extra.contains_key(HIERARCHY_MODE) {
        config.insert("SYNTH_NO_FLAT".into(), json!(true));
    }
    if use_slang {
        config.insert("USE_SLANG".into(), json!(true));
        let mut arguments = Vec::new();
        if !include_dirs.is_empty() {
            arguments.push(SLANG_SINGLE_UNIT);
        }
        if keep_hierarchy {
            // Otherwise slang already flattens the design while it reads it.
            arguments.push("--keep-hierarchy");
        }
        if !arguments.is_empty() {
            config.insert("SLANG_ARGUMENTS".into(), json!(arguments));
        }
    }
    if !include_dirs.is_empty() {
        config.insert("VERILOG_INCLUDE_DIRS".into(), json!(include_dirs));
    }
    let defines = settings.defines("VERILOG_DEFINES")?;
    if !defines.is_empty() {
        config.insert("VERILOG_DEFINES".into(), json!(defines));
    }
    if let Some(strategy) = settings
        .optional_text("SYNTH_STRATEGY")?
        .filter(|s| !s.is_empty())
    {
        config.insert("SYNTH_STRATEGY".into(), json!(strategy));
    }
    if let Some(file) = settings.optional_file("PNR_SDC_FILE")? {
        config.insert("PNR_SDC_FILE".into(), json!(file));
    }
    for key in ["FP_ASPECT_RATIO", "GRT_ADJUSTMENT"] {
        if let Some(value) = settings.optional_number(key)? {
            config.insert(key.into(), json!(value));
        }
    }
    for key in ["RT_MIN_LAYER", "RT_MAX_LAYER"] {
        if let Some(layer) = settings.optional_checked(key, "routing layer", is_identifier)? {
            config.insert(key.into(), json!(layer));
        }
    }
    for key in [
        "GRT_REPAIR_ANTENNAS",
        "RUN_MAGIC_DRC",
        "RUN_KLAYOUT_DRC",
        "RUN_LVS",
    ] {
        if let Some(choice) = settings.choice(key)? {
            config.insert(key.into(), json!(choice));
        }
    }
    if let Some(size) = settings.die_size("DIE_AREA", "CORE_AREA")? {
        config.remove("FP_CORE_UTIL");
        config.remove("FP_ASPECT_RATIO");
        config.insert("FP_SIZING".into(), json!("absolute"));
        config.insert("DIE_AREA".into(), json!(size.die));
        if let Some(core) = size.core {
            config.insert("CORE_AREA".into(), json!(core));
        }
    }

    let pin_order = floorplan::add(project, &mut config)?;
    let library = tools.std_cell_library.as_deref();
    let power_grid = power::add(project, library, &extra, &mut config)?;

    if settings.flag(BUILD_AS_MACRO)? {
        power::add_macro_block(&project.pdk, &extra, &mut config)?;
    }

    config.extend(extra);

    let text = to_text(&Value::Object(config))?;
    let mut files = BTreeMap::from([(CONFIG_JSON.into(), text)]);
    files.extend(pin_order.map(|text| (PIN_ORDER_CFG.into(), text)));
    files.extend(power_grid.map(|text| (PDN_MACROS_TCL.into(), text)));
    Ok(GeneratedConfigBundle { files })
}

/// Content of [`CONFIG_JSON`].
pub(crate) fn to_text(config: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(config)? + "\n")
}

/// `flatten`, `deferred_flatten` or `keep`.
const HIERARCHY_MODE: &str = "SYNTH_HIERARCHY_MODE";

/// Whatever LibreLane knows beyond the other settings.
fn extra_settings(settings: &Settings, design: &str) -> Result<Map<String, Value>> {
    const KEY: &str = "extra_json";
    let mut extra = Map::new();
    for (name, value) in settings.key_values(KEY)? {
        let invalid =
            |problem: &str| CoreError::Config(format!("'{KEY}': '{name}' {problem}, got {value}"));
        let is_name = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) || !name.chars().all(is_name) {
            return Err(CoreError::Config(format!(
                "'{KEY}': '{name}' is not a name of upper case letters, digits and '_'"
            )));
        }
        // Simple forms only have text fields. LibreLane insists on the right type.
        let value = match &value {
            Value::String(text) => {
                serde_json::from_str(text).unwrap_or_else(|_| json!(text.trim()))
            }
            other => other.clone(),
        };
        if has_control_characters(&value) {
            return Err(invalid("must not have line breaks or control characters"));
        }
        let is_file = |v: &Value| {
            v.as_str()
                .is_some_and(|f| !f.is_empty() && is_plain_path(f))
        };
        match name.as_str() {
            // The results are named after it.
            "DESIGN_NAME" if value != json!(design) => {
                return Err(invalid("must be the top module of the project"));
            }
            "VERILOG_FILES"
                if !value
                    .as_array()
                    .is_some_and(|files| !files.is_empty() && files.iter().all(is_file)) =>
            {
                return Err(invalid("must be a list of source files"));
            }
            "CLOCK_PERIOD" if !value.as_f64().is_some_and(|period| period > 0.0) => {
                return Err(invalid("must be a positive number"));
            }
            _ => {}
        }
        extra.insert(name, value);
    }
    Ok(extra)
}

fn has_control_characters(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains(char::is_control),
        Value::Array(values) => values.iter().any(has_control_characters),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains(char::is_control) || has_control_characters(value)),
        _ => false,
    }
}

/// Files that the flow reads according to its configuration.
pub(crate) fn input_files(config: &Value) -> Vec<String> {
    let sources = config["VERILOG_FILES"].as_array().into_iter().flatten();
    let constraints = [&config["PNR_SDC_FILE"], &config["SIGNOFF_SDC_FILE"]];
    let files = sources.chain(constraints).filter_map(Value::as_str);
    let files = files.chain(floorplan::macro_files(config));
    // Others refer to variables or directories of LibreLane.
    let files = files.filter(|file| is_plain_path(file));
    files.map(String::from).collect()
}

/// How the synthesis reads the sources according to the configuration: `read_verilog_files` in
/// `ys_common.py` of LibreLane.
pub(crate) fn rtl_options(config: &Value, pdk: &str, library: Option<&str>) -> RtlOptions {
    let list = |name: &str| -> Vec<String> {
        // Lists may also be given as text.
        let words = match &config[name] {
            Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
            Value::String(text) => text.split_whitespace().collect(),
            _ => vec![],
        };
        words.into_iter().map(String::from).collect()
    };
    let mut defines = list("VERILOG_DEFINES");
    defines.push(format!("PDK_{}", pdk.replace('-', "_")));
    defines.extend(library.map(|library| format!("SCL_{library}")));
    defines.extend(["__librelane__", "__pnr__"].map(String::from));
    let parameters = list("SYNTH_PARAMETERS");
    let parameters = parameters.iter().filter_map(|p| p.split_once('='));
    let use_slang = config["USE_SLANG"] == json!(true);
    RtlOptions {
        files: list("VERILOG_FILES"),
        include_dirs: list("VERILOG_INCLUDE_DIRS"),
        defines,
        parameters: parameters
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
        slang: use_slang.then(|| list("SLANG_ARGUMENTS")),
        drops_initial_values: false,
        top_module: None,
    }
}

pub(crate) fn tool_settings(
    project: &ProjectManifest,
    schema: &ConfigSchema,
) -> Result<ToolSettings> {
    let settings = Settings::new(project, schema);
    check(&project.pdk, "PDK", |s| s.chars().all(is_name_char))?;
    let std_cell_library = settings.optional_text("STD_CELL_LIBRARY")?;
    if let Some(library) = &std_cell_library {
        check(library, "standard cell library", is_identifier)?;
    }
    Ok(ToolSettings {
        librelane_home: settings.optional_text("librelane_home")?,
        pdk_root: settings.optional_text("pdk_root")?,
        std_cell_library,
    })
}
