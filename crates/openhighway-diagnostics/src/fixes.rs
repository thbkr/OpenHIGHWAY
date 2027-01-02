//! Changes that the UI can apply with one click.

use openhighway_core::{
    ConfigValues, ExecutionTargetConfig, ProjectManifest, QuickFix, QuickFixAction,
};
use openhighway_rtl::small_design_utilization;
use openhighway_workspace::{Workspace, has_fixed_die, map_setting};
use serde_json::{Value, json};

use crate::limits::Limit;

/// Names, units and limits of the settings that a backend has for the same thing.
struct Knobs {
    clock_period: &'static str,
    /// Constraints written by the user. They define the clocks if this is set.
    constraints: &'static str,
    utilization: &'static str,
    /// Used if the project does not set it.
    default_utilization: f64,
    min_utilization: f64,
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
fn number(config: &ConfigValues, key: &str) -> Option<f64> {
    let value = config.get(key)?;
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

fn lower_utilization(knobs: &Knobs, utilization: f64, description: &str) -> QuickFix {
    set(
        "lower_utilization",
        format!("Lower core utilization to {utilization}%"),
        description,
        knobs.utilization,
        json!(utilization as i64),
        "floorplan",
    )
}

/// Enough room for the power grid of a small design, whose core would stay too small for several steps of
/// [`relax_layout`], and what to tell about it. None if the design is not small, or if the utilization for its
/// size, or a lower one, has failed already.
pub(crate) fn enlarge_small_core(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> Option<(String, QuickFix)> {
    let knobs = knobs(project)?;
    let failed = number(&project.config, knobs.utilization).unwrap_or(knobs.default_utilization);
    let small = small_design_utilization(workspace, project, failed)?;
    let safe = f64::from(small.utilization);
    if safe >= failed {
        return None;
    }
    let outcome = match small.is_enough {
        true => "leaves enough room for them",
        false => {
            "is the lowest one, and may still be too high, so that the design needs a die area"
        }
    };
    let advice = format!(
        "At a utilization of {failed}%, the core of such a small design is too small for the straps of the power grid. With '{}', {safe}% {outcome}. Small steps would take several attempts.",
        project.pdk.trim()
    );
    let description = "Makes the core area larger, which leaves more space for the power grid.";
    Some((advice, lower_utilization(knobs, safe, description)))
}

/// More space for wires: a larger core area, and cells further apart.
pub(crate) fn relax_layout(project: &ProjectManifest, with_density: bool) -> Vec<QuickFix> {
    let Some(knobs) = knobs(project) else {
        return vec![];
    };
    let mut fixes = Vec::new();
    let current = number(&project.config, knobs.utilization).unwrap_or(knobs.default_utilization);
    let utilization = (current * 0.8).floor().max(knobs.min_utilization);
    // The utilization makes no difference for a die with a given size.
    if utilization < current && !has_fixed_die(project) {
        let description = "Makes the core area larger, which leaves more space for wires.";
        fixes.push(lower_utilization(knobs, utilization, description));
    }
    let density = number(&project.config, knobs.density).or(knobs.default_density);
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

/// A clock period that the worst path fits in, with a small margin. Or the file that has it. `of_run` are the
/// settings of the run that the slack is from. Those of the project may have been changed since then, by this very
/// fix for example, which must not add the slack once more.
pub(crate) fn relax_clock(
    project: &ProjectManifest,
    of_run: Option<&ConfigValues>,
    slack: Option<f64>,
) -> Option<QuickFix> {
    let knobs = knobs(project)?;
    let constraints = project.config.get(knobs.constraints);
    if let Some(file) = constraints.and_then(|v| v.as_str()).map(str::trim)
        && !file.is_empty()
    {
        return Some(open_file(file, None));
    }
    let period_of = |config| number(config, knobs.clock_period).unwrap_or(DEFAULT_CLOCK_PERIOD_NS);
    let current = period_of(&project.config);
    let failed = of_run.map_or(current, period_of);
    let needed = match slack {
        Some(slack) => (failed - slack) * 1.02,
        None => failed * 1.2,
    };
    let period = ((needed * 100.0).ceil() / 100.0).min(MAX_CLOCK_PERIOD_NS);
    // A longer one that somebody has set already stays.
    (period > failed && period >= current).then(|| {
        set(
            "relax_clock",
            format!(
                "Relax clock period to {period} ns ({:.0} MHz)",
                1e3 / period
            ),
            "Gives the slowest path of this run enough time. Synthesis then builds the design again for the new clock, so its paths will differ. Check the timing after the next run, and repeat this if it is still violated.",
            knobs.clock_period,
            json!(period),
            "synth",
        )
    })
}

/// A setting of a backend for more reserve in the repair of the timing.
struct Margin {
    /// The setting with further ones that has it. None if it is one of the form.
    group: Option<&'static str>,
    name: &'static str,
    /// Used if the project does not set it.
    default: f64,
}

impl Margin {
    const fn within(group: &'static str, name: &'static str, default: f64) -> Self {
        Self {
            group: Some(group),
            name,
            default,
        }
    }

    /// None if it cannot be read.
    fn read(&self, project: &ProjectManifest) -> Option<f64> {
        let Some(group) = self.group else {
            return Some(number(&project.config, self.name).unwrap_or(self.default));
        };
        let settings = map_setting(project, group)?;
        match settings.get(self.name) {
            Some(Value::String(text)) => text.trim().parse().ok(),
            Some(value) => value.as_f64(),
            None => Some(self.default),
        }
    }

    /// What `next` makes of the margin of the run with the violations. Those settings may have been changed since
    /// then, by this very fix for example, which must not add to it once more.
    fn raise(
        &self,
        project: &ProjectManifest,
        of_run: Option<&ConfigValues>,
        next: impl FnOnce(f64) -> f64,
        (id, label): (&str, impl FnOnce(f64) -> String),
        (description, from): (&str, &str),
    ) -> Option<QuickFix> {
        let current = self.read(project)?;
        let failed = match of_run {
            Some(config) => self.read(&ProjectManifest {
                config: config.clone(),
                ..project.clone()
            })?,
            None => current,
        };
        let value = next(failed);
        if value <= current {
            return None;
        }
        let label = label(value);
        match self.group {
            Some(group) => {
                let value = match value.fract() == 0.0 {
                    true => json!(value as i64),
                    false => json!(value),
                };
                add_setting(project, group, (self.name, value), (id, &label), from)
            }
            None => Some(set(id, label, description, self.name, json!(value), from)),
        }
    }
}

/// More slack for hold than the repair aims at now, so that some of it is left after routing.
pub(crate) fn hold_margin(
    project: &ProjectManifest,
    of_run: Option<&ConfigValues>,
    slack: Option<f64>,
) -> Option<QuickFix> {
    const MAX_NS: f64 = 50.0;
    let margin = match project.backend_id.as_str() {
        "orfs" => Margin {
            group: None,
            name: "hold_slack_margin",
            default: 0.0,
        },
        "librelane" => Margin::within("extra_json", "PL_RESIZER_HOLD_SLACK_MARGIN", 0.1),
        _ => return None,
    };
    // The variable of the makefile replaces the setting of the form.
    let extra = map_setting(project, "extra_mk_vars").unwrap_or_default();
    if margin.group.is_none() && extra.contains_key("HOLD_SLACK_MARGIN") {
        return None;
    }
    // The wires differ from their estimate, so the same amount again may not be enough.
    let missing = slack.map_or(0.05, |slack| -slack * 1.5);
    let next = |margin: f64| (((margin + missing) * 1e3).ceil() / 1e3).min(MAX_NS);
    margin.raise(
        project,
        of_run,
        next,
        ("raise_hold_margin", |ns| {
            format!("Raise the hold margin to {ns} ns")
        }),
        (
            "Timing repair then adds delay to short paths until they have this much slack, which leaves some for what routing changes.",
            "cts",
        ),
    )
}

/// More distance to a limit in the repair of the design.
pub(crate) fn limit_margin(
    project: &ProjectManifest,
    of_run: Option<&ConfigValues>,
    limit: Limit,
) -> Option<QuickFix> {
    const STEP: f64 = 10.0;
    const MIN: f64 = 20.0;
    /// More would only add buffers.
    const MAX: f64 = 50.0;
    let (group, default) = match project.backend_id.as_str() {
        "orfs" => ("extra_mk_vars", 0.0),
        "librelane" => ("extra_json", 20.0),
        _ => return None,
    };
    let name = match (group, limit) {
        ("extra_mk_vars", Limit::Transition) => "SLEW_MARGIN",
        ("extra_mk_vars", Limit::Capacitance) => "CAP_MARGIN",
        (_, Limit::Transition) => "DESIGN_REPAIR_MAX_SLEW_PCT",
        (_, Limit::Capacitance) => "DESIGN_REPAIR_MAX_CAP_PCT",
    };
    let (id, what) = match limit {
        Limit::Transition => ("raise_slew_margin", "slew"),
        Limit::Capacitance => ("raise_capacitance_margin", "capacitance"),
    };
    Margin::within(group, name, default).raise(
        project,
        of_run,
        |margin| (margin + STEP).clamp(MIN, MAX),
        (id, |percent| {
            format!("Repair with a {what} margin of {percent}%")
        }),
        ("", "place"),
    )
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

/// Shows a part of the UI, and a field of it, which have ids that do not change.
pub(crate) fn open_panel(
    id: &str,
    label: &str,
    description: &str,
    panel: &str,
    field: Option<&str>,
) -> QuickFix {
    QuickFix {
        id: id.into(),
        label: label.into(),
        description: description.into(),
        action: QuickFixAction::OpenPanel {
            panel: panel.into(),
            field: field.map(String::from),
        },
    }
}

/// Shows the settings of the flow, or one of them.
pub(crate) fn open_config(field: Option<&str>) -> QuickFix {
    open_panel(
        "open_config",
        "Open Configuration",
        "Shows the settings of the flow.",
        "config",
        field,
    )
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
