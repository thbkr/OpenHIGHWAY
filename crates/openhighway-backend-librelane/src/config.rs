//! Validated project settings and the `config.json` generated from them.
//!
//! LibreLane evaluates strings such as `expr::...` and expands `$` and `*` in paths, so values are
//! checked here before they are written.

use openhighway_backend_common::{
    SLANG_SINGLE_UNIT, Settings, check, include_dirs, is_identifier, is_name_char, is_plain_path,
    is_systemverilog,
};
use openhighway_core::{ConfigSchema, CoreError, GeneratedConfigBundle, ProjectManifest, Result};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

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
    tool_settings(project, schema)?;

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
    if use_slang {
        config.insert("USE_SLANG".into(), json!(true));
        if !include_dirs.is_empty() {
            config.insert("SLANG_ARGUMENTS".into(), json!([SLANG_SINGLE_UNIT]));
        }
    }
    if !include_dirs.is_empty() {
        config.insert("VERILOG_INCLUDE_DIRS".into(), json!(include_dirs));
    }
    if let Some(floorplan) = settings.floorplan("DIE_AREA", "CORE_AREA")? {
        config.remove("FP_CORE_UTIL");
        config.insert("FP_SIZING".into(), json!("absolute"));
        config.insert("DIE_AREA".into(), json!(floorplan.die));
        if let Some(core) = floorplan.core {
            config.insert("CORE_AREA".into(), json!(core));
        }
    }

    let mut text = serde_json::to_string_pretty(&Value::Object(config))?;
    text.push('\n');
    Ok(GeneratedConfigBundle {
        files: BTreeMap::from([(CONFIG_JSON.into(), text)]),
    })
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
