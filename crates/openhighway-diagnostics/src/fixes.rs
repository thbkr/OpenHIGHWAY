//! Changes that the UI can apply with one click.

use openhighway_core::{ExecutionTargetConfig, ProjectManifest, QuickFix, QuickFixAction};
use openhighway_workspace::map_setting;
use serde_json::{Value, json};

/// Names, units and limits of the settings that a backend has for the same thing.
struct Knobs {
    clock_period: &'static str,
    /// Constraints written by the user. They define the clocks if this is set.
    constraints: &'static str,
    utilization: &'static str,
    /// Used if the project does not set it.
    default_utilization: f64,
    min_utilization: f64,
    /// Replaces the utilization if it is set.
    die_area: &'static str,
    density: &'static str,
    /// None if the default depends on the PDK.
    default_density: Option<f64>,
    /// What 100 % is.
    full_density: f64,
    image: &'static str,
}

const ORFS: Knobs = Knobs {
    clock_period: "clock_period_ns",
    constraints: "custom_sdc_file",
    utilization: "core_utilization",
    default_utilization: 40.0,
    min_utilization: 5.0,
    die_area: "die_area",
    density: "place_density",
    default_density: Some(0.6),
    full_density: 1.0,
    image: "openroad/orfs:latest",
};

const LIBRELANE: Knobs = Knobs {
    clock_period: "CLOCK_PERIOD",
    constraints: "PNR_SDC_FILE",
    utilization: "FP_CORE_UTIL",
    // The PDK may have another default.
    default_utilization: 50.0,
    min_utilization: 1.0,
    die_area: "DIE_AREA",
    density: "PL_TARGET_DENSITY_PCT",
    default_density: None,
    full_density: 100.0,
    image: IIC_OSIC_TOOLS,
};

const IIC_OSIC_TOOLS: &str = "hpretl/iic-osic-tools:latest";

/// Setting with the limits for simulations of circuits, such as `dc_gain_db >= 60`.
const SPECS: &str = "specs";
/// The step that prepares the netlists for all corners.
const NETLIST_NODE: &str = "netlist";
/// The step that compares all corners with them.
const SUMMARY_NODE: &str = "summarize";

const DEFAULT_CLOCK_PERIOD_NS: f64 = 10.0;
const MAX_CLOCK_PERIOD_NS: f64 = 1000.0;

fn knobs(project: &ProjectManifest) -> Option<&'static Knobs> {
    match project.backend_id.as_str() {
        "orfs" => Some(&ORFS),
        "librelane" => Some(&LIBRELANE),
        _ => None,
    }
}

/// Forms send numbers as text.
fn number(project: &ProjectManifest, key: &str) -> Option<f64> {
    let value = project.config.get(key)?;
    let number = match value {
        Value::String(text) => text.trim().parse().ok(),
        value => value.as_f64(),
    };
    number.filter(|n: &f64| n.is_finite())
}

fn set(
    id: &str,
    label: String,
    description: &str,
    key: &str,
    value: Value,
    from: &str,
) -> QuickFix {
    QuickFix {
        id: id.into(),
        label,
        description: description.into(),
        action: QuickFixAction::SetConfig {
            key: key.into(),
            value,
            rerun_from_node: Some(from.into()),
        },
    }
}

/// Adds the models of the PDK to all simulations.
pub(crate) fn load_models(key: &str) -> QuickFix {
    set(
        "load_pdk_models",
        "Turn on 'Load PDK Models'".into(),
        "Loads the models of the PDK for each corner.",
        key,
        json!(true),
        NETLIST_NODE,
    )
}

/// Adds a setting to the further ones in `key`, and keeps the rest of them. `label` has the id and the
/// text of the fix. None if they cannot be read, or have the value already.
pub(crate) fn add_setting(
    project: &ProjectManifest,
    key: &str,
    (name, value): (&str, Value),
    (id, label): (&str, &str),
    from: &str,
) -> Option<QuickFix> {
    let mut settings = map_setting(project, key)?;
    if settings.get(name) == Some(&value) {
        return None;
    }
    settings.insert(name.into(), value.clone());
    // As text if they were text.
    let all = match project.config.get(key) {
        Some(Value::String(text)) if !text.trim().is_empty() => {
            json!(Value::Object(settings).to_string())
        }
        _ => Value::Object(settings),
    };
    let value = value.as_str().map_or(value.to_string(), String::from);
    let description = format!("Adds {name} = {value} to '{key}', and keeps the rest of it.");
    Some(set(id, label.into(), &description, key, all, from))
}

/// Corrects the name of a metric in the specifications of a circuit. None if they do not have it.
pub fn rename_spec(project: &ProjectManifest, name: &str, meant: &str) -> Option<QuickFix> {
    let specs = project.config.get(SPECS)?.as_str()?;
    let mut is_changed = false;
    // Everything else stays as it was written.
    let corrected: String = specs
        .split_inclusive([',', ';', '\n'])
        .map(|spec| {
            let end = spec.find(['<', '>', '=']).unwrap_or(spec.len());
            let (metric, limit) = spec.split_at(end);
            match metric.trim().eq_ignore_ascii_case(name) {
                true => {
                    is_changed = true;
                    metric.replace(metric.trim(), meant) + limit
                }
                false => spec.into(),
            }
        })
        .collect();
    is_changed.then(|| {
        set(
            "rename_spec",
            format!("Use '{meant}'"),
            "Corrects the name in the specifications, and keeps the limit.",
            SPECS,
            json!(corrected),
            SUMMARY_NODE,
        )
    })
}

/// More space for wires: a larger core area, and cells further apart.
pub(crate) fn relax_layout(project: &ProjectManifest, with_density: bool) -> Vec<QuickFix> {
    let Some(knobs) = knobs(project) else {
        return vec![];
    };
    let mut fixes = Vec::new();
    let current = number(project, knobs.utilization).unwrap_or(knobs.default_utilization);
    let utilization = (current * 0.8).floor().max(knobs.min_utilization);
    let die_area = project.config.get(knobs.die_area).and_then(Value::as_str);
    let has_die_area = die_area.is_some_and(|area| !area.trim().is_empty());
    if utilization < current && !has_die_area {
        fixes.push(set(
            "lower_utilization",
            format!("Lower core utilization to {utilization}%"),
            "Makes the core area larger, which leaves more space for wires.",
            knobs.utilization,
            json!(utilization as i64),
            "floorplan",
        ));
    }
    let density = number(project, knobs.density).or(knobs.default_density);
    if let Some(current) = density.filter(|_| with_density) {
        let percent = (current / knobs.full_density * 85.0).floor();
        // Cells cannot be spread over more than the whole core area.
        if percent >= utilization + 5.0 {
            let value = match knobs.full_density {
                1.0 => json!(percent / 100.0),
                _ => json!(percent),
            };
            fixes.push(set(
                "lower_density",
                format!("Lower placement density to {percent}%"),
                "Spreads the cells, which avoids crowded spots.",
                knobs.density,
                value,
                "floorplan",
            ));
        }
    }
    fixes
}

/// A clock period that the worst path fits in, with a small margin. Or the file that has it.
pub(crate) fn relax_clock(project: &ProjectManifest, slack: Option<f64>) -> Option<QuickFix> {
    let knobs = knobs(project)?;
    let constraints = project.config.get(knobs.constraints);
    if let Some(file) = constraints.and_then(|v| v.as_str()).map(str::trim)
        && !file.is_empty()
    {
        return Some(open_file(file, None));
    }
    let current = number(project, knobs.clock_period).unwrap_or(DEFAULT_CLOCK_PERIOD_NS);
    let needed = match slack {
        Some(slack) => (current - slack) * 1.02,
        None => current * 1.2,
    };
    let period = ((needed * 100.0).ceil() / 100.0).min(MAX_CLOCK_PERIOD_NS);
    (period > current).then(|| {
        set(
            "relax_clock",
            format!(
                "Relax clock period to {period} ns ({:.0} MHz)",
                1e3 / period
            ),
            "Gives the slowest path enough time.",
            knobs.clock_period,
            json!(period),
            "synth",
        )
    })
}

pub(crate) fn open_file(path: &str, line: Option<u32>) -> QuickFix {
    let name = path.rsplit('/').next().unwrap_or(path);
    QuickFix {
        id: "open_file".into(),
        label: match line {
            Some(line) => format!("Open {name}:{line}"),
            None => format!("Open {name}"),
        },
        description: format!("Shows {path} in the editor."),
        action: QuickFixAction::OpenFile {
            path: path.into(),
            line,
        },
    }
}

pub(crate) fn command(id: &str, label: &str, description: &str, command: String) -> QuickFix {
    QuickFix {
        id: id.into(),
        label: label.into(),
        description: description.into(),
        action: QuickFixAction::RunCommandHint { command },
    }
}

/// A Docker image with everything that the backend needs.
pub(crate) fn image(project: &ProjectManifest) -> &'static str {
    knobs(project).map_or(IIC_OSIC_TOOLS, |knobs| knobs.image)
}

pub(crate) fn pull_image(image: &str) -> QuickFix {
    command(
        "pull_image",
        "Download the Docker image",
        "Several gigabytes. Needed only once.",
        format!("docker pull {image}"),
    )
}

/// None if the project runs in that image already.
pub(crate) fn use_docker(project: &ProjectManifest, image: &str) -> Option<QuickFix> {
    let mounts = match &project.target {
        ExecutionTargetConfig::Docker {
            image: current,
            mounts,
        } => {
            let repository = |image: &str| {
                let name = image.rsplit('/').next().unwrap_or(image);
                name.split([':', '@']).next().unwrap_or(name).to_string()
            };
            if repository(current) == repository(image) {
                return None;
            }
            mounts.clone()
        }
        _ => vec![],
    };
    Some(QuickFix {
        id: "use_docker".into(),
        label: format!("Run in Docker ({image})"),
        description: "The image contains the tools and the PDKs.".into(),
        action: QuickFixAction::SwitchTarget {
            target: ExecutionTargetConfig::Docker {
                image: image.into(),
                mounts,
            },
        },
    })
}
