//! Starter projects that run as they are.

use chrono::Utc;
use openhighway_core::{
    ConfigValues, CoreError, DesignDomain, ExecutionTargetConfig, OHW_EXTENSION,
    ProjectFileEnvelope, ProjectManifest, ProjectTemplateInfo, Result,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::files::Workspace;
use crate::is_plain_path;
use crate::projects::content_hash;

pub(crate) struct Template {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    domain: DesignDomain,
    backend_id: &'static str,
    pdk: &'static str,
    file_stem: &'static str,
    top_module: &'static str,
    /// Has the tools and the PDK, so that nothing else needs to be set up.
    docker_image: &'static str,
    config: fn() -> Value,
    /// Path relative to the project file, and content.
    sources: &'static [(&'static str, &'static str)],
}

const COUNTER: (&str, &str) = (
    "sources/rtl/counter.v",
    include_str!("templates/counter/counter.v"),
);

const TEMPLATES: [Template; 3] = [
    Template {
        id: "counter_sky130_orfs",
        name: "8-bit Counter (ORFS)",
        description: "Synchronous counter from RTL to GDSII with OpenROAD-flow-scripts, stage by stage.",
        domain: DesignDomain::Digital,
        backend_id: "orfs",
        pdk: "sky130hd",
        file_stem: "counter_orfs",
        top_module: "counter",
        docker_image: "openroad/orfs:latest",
        config: || {
            json!({
                "clock_port": "clk",
                "clock_period_ns": 10.0,
                "core_utilization": 25,
                "place_density": 0.6,
            })
        },
        sources: &[COUNTER],
    },
    Template {
        id: "counter_sky130_librelane",
        name: "8-bit Counter (LibreLane)",
        description: "Synchronous counter from RTL to a signed-off GDSII with the LibreLane Classic flow.",
        domain: DesignDomain::Digital,
        backend_id: "librelane",
        pdk: "sky130A",
        file_stem: "counter_librelane",
        top_module: "counter",
        docker_image: "hpretl/iic-osic-tools:latest",
        config: || {
            json!({
                "CLOCK_PORT": "clk",
                "CLOCK_PERIOD": 10.0,
                "FP_CORE_UTIL": 30.0,
            })
        },
        sources: &[COUNTER],
    },
    Template {
        id: "opamp_sky130_spice",
        name: "Two-Stage OpAmp (PVT Sweep)",
        description: "Miller-compensated operational amplifier, checked against its specifications in five PVT corners with ngspice.",
        domain: DesignDomain::Analog,
        backend_id: "spice",
        pdk: "sky130A",
        file_stem: "opamp",
        top_module: "opamp",
        docker_image: "hpretl/iic-osic-tools:latest",
        config: || {
            json!({
                "vdd_v": 1.8,
                "corners": "tt_25c, ss_125c, ss_m40c, ff_125c, ff_m40c",
                "load_cap_pf": 2.0,
                "specs": "dc_gain_db >= 60, ugbw_hz >= 5e6, phase_margin_deg >= 55, power_mw <= 0.5",
            })
        },
        sources: &[(
            "sources/analog/opamp.spice",
            include_str!("templates/opamp/opamp.spice"),
        )],
    },
];

/// The built-in starter projects.
pub fn templates() -> Vec<ProjectTemplateInfo> {
    let info = |t: &Template| ProjectTemplateInfo {
        id: t.id.into(),
        name: t.name.into(),
        description: t.description.into(),
        domain: t.domain,
        backend_id: t.backend_id.into(),
        pdk: t.pdk.into(),
        default_filename: format!("{}.{OHW_EXTENSION}", t.file_stem),
    };
    TEMPLATES.iter().map(info).collect()
}

pub(crate) fn find(id: &str) -> Result<&'static Template> {
    let mut templates = TEMPLATES.iter();
    templates
        .find(|t| t.id == id)
        .ok_or_else(|| CoreError::NotFound(format!("template '{id}'")))
}

/// Writes the files of a template. Returns the path of the project file inside the workspace.
/// Existing files are never replaced.
pub(crate) fn create(
    template: &Template,
    workspace: &Workspace,
    destination: &str,
    project_name: &str,
) -> Result<(String, ProjectManifest, String)> {
    let destination = crate::paths::portable(&workspace.relative(destination)?);
    if !is_plain_path(&destination) {
        return Err(CoreError::Config(format!(
            "'{destination}' cannot be used: the tools do not support spaces and special characters in paths"
        )));
    }
    let inside = |name: &str| match destination.as_str() {
        "" => name.to_string(),
        dir => format!("{dir}/{name}"),
    };
    let name = match project_name.trim() {
        "" => template.name,
        name => name,
    };
    let stem = file_stem(name);
    let path = inside(&format!("{stem}.{OHW_EXTENSION}"));

    let now = Utc::now();
    let config: ConfigValues = serde_json::from_value((template.config)())?;
    let project = ProjectManifest {
        id: unique_id(&stem),
        name: name.into(),
        domain: template.domain,
        pdk: template.pdk.into(),
        backend_id: template.backend_id.into(),
        top_module: template.top_module.into(),
        source_files: template.sources.iter().map(|(p, _)| inside(p)).collect(),
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Docker {
            image: template.docker_image.into(),
            mounts: vec![],
        },
        config,
        backend_configs: Default::default(),
        macros: vec![],
        floorplan: None,
        analog_setup: None,
        cosim_setup: None,
        created_at: now,
        updated_at: now,
    };
    let mut text = serde_json::to_string_pretty(&ProjectFileEnvelope::new(project.clone()))?;
    text.push('\n');

    let mut files: Vec<(String, &str)> = Vec::new();
    files.extend(template.sources.iter().map(|(p, text)| (inside(p), *text)));
    // Last, so that a project file always has its sources.
    files.push((path.clone(), &text));
    let existing = |path: &str| match workspace.read(path) {
        Ok(file) => Ok(Some(file.content)),
        Err(CoreError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    };
    for (path, content) in &files {
        // Projects in one directory may share a source, as long as it is the same.
        if existing(path)?.is_some_and(|found| found != *content) {
            return Err(CoreError::Conflict(format!("'{path}' already exists")));
        }
    }
    for (path, content) in &files {
        workspace.write(path, content, true)?;
    }
    let hash = content_hash(text.as_bytes());
    Ok((path, project, hash))
}

/// File name for a project name: `My Chip (v2)` becomes `my_chip_v2`. Names with letters that a file name
/// should not have get a hash instead of them, so that they stay different: `project-1f2e3d4c`.
pub(crate) fn file_stem(name: &str) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    let words: Vec<String> = words
        .map(|w| w.trim_matches('-').to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let stem: String = words.join("_").chars().take(64).collect();
    let is_complete = !name.chars().any(|c| !c.is_ascii() && c.is_alphanumeric());
    match stem.as_str() {
        "" => format!("project-{}", short_hash(name)),
        stem if is_complete => stem.into(),
        stem => format!("{stem}-{}", short_hash(name)),
    }
}

/// 32-bit FNV-1a of the UTF-8 text, which is easy to compute in the UI as well.
fn short_hash(text: &str) -> String {
    let hash = text.trim().bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    format!("{hash:08x}")
}

/// Projects with the same id would share their results.
pub(crate) fn unique_id(stem: &str) -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let time = Utc::now().timestamp_millis();
    format!("{stem}-{time:x}{:02x}", count % 256)
}
