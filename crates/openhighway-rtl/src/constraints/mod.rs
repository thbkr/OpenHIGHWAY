//! Finds what the timing constraints of a design miss. Whatever has none is not checked by any later
//! step, and no tool counts that as an error.

mod commands;
mod tcl;

use openhighway_core::{
    CoreError, DiagnosticSeverity, NetlistPortInfo, ProjectManifest, Result, SdcAuditIssue,
    SdcAuditResponse, SdcClockSummary,
};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, map_setting, work_dir};
use serde_json::Value;
use std::collections::BTreeSet;

use crate::cdc::{ClockTree, clock_tree};
use crate::preflight::text;
use crate::scan::read;
use crate::sdc::{DEFAULT_PERIOD_NS, configured_period, platform_time_unit_ns};
use crate::top::{clock_names, is_reset_name, module_ports};
use commands::{Broken, Clock, Constraints, Direction, Port};
use tcl::{Interpreter, join};

/// The constraints that our ORFS backend writes if the project has none of its own.
const GENERATED_SDC: &str = "constraint.sdc";
/// The default of both backends.
const DEFAULT_CLOCK_PORT: &str = "clk";
/// Names in a text. Lists in the response are complete.
const MAX_NAMES: usize = 8;

/// What the `check_setup` command of OpenSTA has found in the implemented design.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetupChecks {
    pub inputs_without_delay: Vec<String>,
    /// None if this was not checked.
    pub outputs_without_delay: Option<Vec<String>>,
    pub unconstrained_endpoints: u64,
    /// Clock pins of registers without a clock.
    pub unclocked_pins: u64,
    pub combinational_loops: u64,
}

/// The keys of a backend for its constraints.
struct Keys {
    constraints: &'static str,
    /// Name of the same among the further settings, which count more.
    extra_constraints: &'static str,
    extra: &'static str,
    clock_port: &'static str,
}

/// The constraints of a project.
struct Active {
    /// In the workspace. None if the flow makes its own ones.
    path: Option<String>,
    text: String,
}

/// Checks the constraints of a project against the ports and clocks of its top module, and with what
/// OpenSTA has found if that is known. Blocking.
pub fn audit_constraints(
    workspace: &Workspace,
    project: &ProjectManifest,
    checks: Option<&SetupChecks>,
) -> Result<SdcAuditResponse> {
    let keys = match project.backend_id.as_str() {
        "orfs" => Keys {
            constraints: "custom_sdc_file",
            extra_constraints: "SDC_FILE",
            extra: "extra_mk_vars",
            clock_port: "clock_port",
        },
        "librelane" => Keys {
            constraints: "PNR_SDC_FILE",
            extra_constraints: "PNR_SDC_FILE",
            extra: "extra_json",
            clock_port: "CLOCK_PORT",
        },
        other => {
            return Err(CoreError::Config(format!(
                "projects of the backend '{other}' have no timing constraints"
            )));
        }
    };
    let unit_ns = match project.backend_id.as_str() {
        "orfs" => platform_time_unit_ns(&project.pdk),
        _ => 1.0,
    };
    let active = active(workspace, project, &keys, unit_ns)?;
    let top = project.top_module.trim();

    let is_source = |path: &&String| is_verilog(path) || is_verilog_header(path);
    let paths: Vec<&String> = project.source_files.iter().filter(is_source).collect();
    let texts = paths.iter().map(|path| read(workspace, path));
    let texts = texts.collect::<Result<Vec<String>>>()?;
    let files = paths.iter().zip(texts);
    let files: Vec<(String, String)> = files.map(|(path, text)| (path.to_string(), text)).collect();
    let ports = module_ports(&files, top);
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tree = clock_tree(&files, top);

    let reader = |path: &str| included(workspace, active.path.as_deref(), path);
    let mut constraints = Constraints::new(ports.iter().map(port).collect(), unit_ns, &reader);
    let mut interpreter = Interpreter::new(&mut constraints);
    for (name, value) in variables(project, &keys) {
        interpreter.set(&format!("env({name})"), value);
    }
    interpreter.run(&active.text.replace("\r\n", "\n"), 1);
    Ok(Audit {
        constraints,
        tree,
        checks,
        path: active.path.clone(),
    }
    .finish(top))
}

fn port(info: &NetlistPortInfo) -> Port {
    Port {
        name: info.name.clone(),
        direction: match info.direction.as_str() {
            "input" => Direction::Input,
            "output" => Direction::Output,
            _ => Direction::Both,
        },
        width: info.width,
    }
}

/// The file of the user, or that of the last run, or what the flow would write.
fn active(
    workspace: &Workspace,
    project: &ProjectManifest,
    keys: &Keys,
    unit_ns: f64,
) -> Result<Active> {
    let extra = map_setting(project, keys.extra).unwrap_or_default();
    let own = match extra.get(keys.extra_constraints).and_then(Value::as_str) {
        Some(path) => path.trim().to_string(),
        None => text(project, keys.constraints),
    };
    if !own.is_empty() {
        // LibreLane marks paths from the directory of the design.
        let path = workspace.relative_path(own.trim_start_matches("dir::"))?;
        let text = workspace.read_lossy(&path).map_err(|e| match e {
            CoreError::NotFound(_) => CoreError::NotFound(format!("constraint file '{path}'")),
            e => e,
        })?;
        let path = Some(path);
        return Ok(Active { path, text });
    }
    let generated = format!("{}/{GENERATED_SDC}", work_dir(&project.id));
    if project.backend_id == "orfs"
        && let Ok(text) = workspace.read_lossy(&generated)
    {
        let path = Some(generated);
        return Ok(Active { path, text });
    }
    // Both flows give one clock to one port, and the same delay to all others.
    let ports = text(project, keys.clock_port);
    let port = ports
        .split_whitespace()
        .next()
        .unwrap_or(DEFAULT_CLOCK_PORT);
    let name = match project.backend_id.as_str() {
        "orfs" => "core_clock",
        _ => port,
    };
    let period = configured_period(project).unwrap_or(DEFAULT_PERIOD_NS) / unit_ns;
    let text = format!(
        "create_clock -name {{{name}}} -period {period} [get_ports {{{port}}}]\nset_input_delay 1 [all_inputs -no_clocks]\nset_output_delay 1 [all_outputs]\n"
    );
    Ok(Active { path: None, text })
}

/// Text of a file that the constraints include, from the workspace only.
fn included(workspace: &Workspace, from: Option<&str>, path: &str) -> Option<String> {
    let beside = from.and_then(|from| from.rsplit_once('/'));
    let beside = beside.map(|(dir, _)| format!("{dir}/{path}"));
    let mut paths = [Some(path.to_string()), beside].into_iter().flatten();
    let text = paths.find_map(|path| workspace.read_lossy(&path).ok())?;
    Some(text.replace("\r\n", "\n"))
}

/// Settings that the flows pass on to the constraints as variables of the environment.
fn variables(project: &ProjectManifest, keys: &Keys) -> Vec<(String, String)> {
    let extra = map_setting(project, keys.extra).unwrap_or_default();
    let known = project.config.iter().chain(&extra);
    let known = known.filter(|(name, _)| name.chars().all(|c| !c.is_lowercase()));
    let known = known.filter_map(|(name, value)| {
        let value = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(value) => u8::from(*value).to_string(),
            Value::Array(values) => {
                let texts = values.iter().filter_map(Value::as_str);
                join(&texts.collect::<Vec<_>>())
            }
            _ => return None,
        };
        Some((name.clone(), value))
    });
    let mut variables: Vec<(String, String)> = known.collect();
    variables.push(("DESIGN_NAME".into(), project.top_module.trim().into()));
    if project.backend_id == "orfs" {
        variables.push(("PLATFORM".into(), project.pdk.clone()));
    }
    variables
}

struct Audit<'a, 'r> {
    constraints: Constraints<'r>,
    /// What the RTL uses. None if it cannot be read.
    tree: Option<ClockTree>,
    checks: Option<&'a SetupChecks>,
    path: Option<String>,
}

impl Audit<'_, '_> {
    fn finish(self, top: &str) -> SdcAuditResponse {
        use DiagnosticSeverity::{Error, Info, Warning};
        let mut issues = Vec::new();
        let mut add = |severity, code: &str, title: &str, detail: String, names: &[String]| {
            issues.push(SdcAuditIssue {
                severity,
                code: code.into(),
                title: title.into(),
                detail,
                port_or_pin: match names {
                    [name] => Some(name.clone()),
                    _ => None,
                },
            });
        };
        let constraints = &self.constraints;
        let clocks = &constraints.clocks;
        let inputs = self.unconstrained(Direction::Input);
        let outputs = self.unconstrained(Direction::Output);
        // What could not be understood may define more. Only the tool can tell then.
        let is_certain = constraints.skipped.is_empty();
        let has_all_clocks = !is_certain && self.checks.is_some_and(|c| c.unclocked_pins == 0);
        let undefined = match has_all_clocks {
            true => vec![],
            false => self.undefined_clocks(),
        };
        let severity = match is_certain || self.checks.is_some() {
            true => Error,
            false => Warning,
        };
        let missing_clock_groups = independent(clocks).len() > 1 && !constraints.has_groups;

        if clocks.is_empty() && !has_all_clocks {
            let detail = match &undefined[..] {
                [] => "There is no create_clock, so no path is checked.".to_string(),
                names => format!(
                    "There is no create_clock, so no path is checked. The registers of {top} use {}.",
                    listed(names)
                ),
            };
            add(
                severity,
                "no_clocks_defined",
                "No clock is defined",
                detail,
                &undefined,
            );
        } else if !undefined.is_empty() {
            let detail = format!(
                "Registers use {} as their clock, but there is no create_clock for it. Their paths are not checked.",
                listed(&undefined)
            );
            add(
                severity,
                "undefined_clock",
                "Clock is not defined",
                detail,
                &undefined,
            );
        }
        if !inputs.is_empty() {
            let detail = format!(
                "Without set_input_delay, paths from {} are not checked. Use set_false_path for inputs whose timing does not matter.",
                listed(&inputs)
            );
            add(
                severity,
                "missing_input_delay",
                "Inputs have no delay",
                detail,
                &inputs,
            );
        }
        if !outputs.is_empty() {
            let detail = format!(
                "Without set_output_delay, paths to {} are not checked. Use set_false_path for outputs whose timing does not matter.",
                listed(&outputs)
            );
            add(
                severity,
                "missing_output_delay",
                "Outputs have no delay",
                detail,
                &outputs,
            );
        }
        if missing_clock_groups {
            let names = listed(&independent(clocks));
            let detail = format!(
                "The relationship of {names} is not given, so paths between them have to meet the timing of synchronous clocks. Use set_clock_groups -asynchronous if they are independent."
            );
            add(
                Warning,
                "missing_clock_groups",
                "Clock relationship is not given",
                detail,
                &[],
            );
        }
        if let Some(tree) = &self.tree
            && !tree.derived.is_empty()
            && !clocks.iter().any(|clock| clock.is_generated)
        {
            let names: Vec<String> = tree.derived.iter().map(|(name, _)| name.clone()).collect();
            let detail = format!(
                "Registers make {} from other clocks. Without create_generated_clock, the paths of whatever uses it are not checked.",
                listed(&names)
            );
            let title = "Divided clock is not defined";
            add(Warning, "undefined_generated_clock", title, detail, &names);
        }
        for ((line, name), broken) in &constraints.broken {
            const COMMENT: &str = "misplaced_comment";
            const COMMENT_TITLE: &str = "Comment in the middle of a command";
            let comment = format!(
                "Line {line}: '#' only begins a comment in front of a command. In the middle of {name}, it is one more argument"
            );
            let (severity, code, title, detail) = match broken {
                Broken::Comment => (
                    Error,
                    COMMENT,
                    COMMENT_TITLE,
                    format!(
                        "{comment}, and what follows it is no part of the constraint. OpenSTA stops there or ignores it. Put the comment into a line of its own, or a ';' in front of it."
                    ),
                ),
                Broken::TolerableComment => (
                    Warning,
                    COMMENT,
                    COMMENT_TITLE,
                    format!(
                        "{comment}. OpenSTA only gives a warning, but other tools stop. Put a ';' in front of the comment."
                    ),
                ),
                Broken::Option => (
                    Error,
                    "broken_command",
                    "Line is not a command",
                    format!(
                        "Line {line} begins with {name}, which is an option of the command before it. That one ended too early: every line but its last one needs a \\ at its very end, and must have no comment."
                    ),
                ),
                Broken::NoGroups => (
                    Warning,
                    "incomplete_clock_groups",
                    "Clock groups are missing",
                    format!(
                        "Line {line}: {name} without -group has no effect. Give each group of related clocks with -group."
                    ),
                ),
                Broken::NoRelation => (
                    Error,
                    "incomplete_clock_groups",
                    "Relationship of the clock groups is missing",
                    format!(
                        "Line {line}: {name} needs -asynchronous, -logically_exclusive or -physically_exclusive. OpenSTA stops there."
                    ),
                ),
            };
            add(severity, code, title, detail, &[]);
        }
        if !constraints.unknown_objects.is_empty() {
            let objects = constraints.unknown_objects.iter();
            let objects: Vec<String> = objects
                .map(|(name, line)| format!("{name} in line {line}"))
                .collect();
            let detail = format!(
                "Not found: {}. OpenSTA ignores these constraints.",
                listed(&objects)
            );
            let title = "Constraint for something that does not exist";
            add(Warning, "unknown_object", title, detail, &[]);
        }

        if let Some(checks) = self.checks {
            if checks.unclocked_pins > 0 && undefined.is_empty() {
                let detail = format!(
                    "OpenSTA has found {} clock pins of registers that no clock reaches. Their paths are not checked.",
                    checks.unclocked_pins
                );
                add(
                    Error,
                    "unclocked_registers",
                    "Registers have no clock",
                    detail,
                    &[],
                );
            }
            if checks.unconstrained_endpoints > 0 {
                let detail = format!(
                    "OpenSTA does not check the paths to {} endpoints. Those of outputs without a delay are among them.",
                    checks.unconstrained_endpoints
                );
                let title = "Endpoints are not constrained";
                add(Warning, "unconstrained_endpoints", title, detail, &[]);
            }
            if checks.combinational_loops > 0 {
                let detail = format!(
                    "OpenSTA has cut {} loops of logic without a register at some place, so their timing is not certain.",
                    checks.combinational_loops
                );
                add(
                    Warning,
                    "combinational_loops",
                    "Loops of logic",
                    detail,
                    &[],
                );
            }
        }
        if self.path.is_none() {
            let detail = "The project has no constraint file, so the flow makes one with a single clock and the same delay for all inputs and outputs.";
            let title = "Constraints of the flow are used";
            add(Info, "default_constraints", title, detail.into(), &[]);
        }
        if constraints.ports.is_empty() {
            let detail = format!(
                "The sources have no module '{top}' with ports, so inputs and outputs were not checked."
            );
            add(Info, "unknown_ports", "Ports are not known", detail, &[]);
        }
        if !constraints.skipped.is_empty() {
            let lines = constraints.skipped.iter();
            let lines: Vec<String> = lines
                .map(|(line, name)| format!("{name} in line {line}"))
                .collect();
            let detail = format!(
                "The effect of {} depends on something that only the flow knows.",
                listed(&lines)
            );
            let title = "Some constraints were not understood";
            add(Info, "not_understood", title, detail, &[]);
        }

        let errors = issues
            .iter()
            .filter(|issue| issue.severity == Error)
            .count();
        let warnings = issues
            .iter()
            .filter(|issue| issue.severity == Warning)
            .count();
        let counts = [
            count(clocks.len(), "clock"),
            count(inputs.len(), "input") + " and " + &count(outputs.len(), "output"),
        ];
        let summary = match (errors, warnings) {
            (0, 0) => format!("{} defined, all inputs and outputs constrained", counts[0]),
            _ => format!(
                "{} defined, {} without delay, {}, {}",
                counts[0],
                counts[1],
                count(errors, "error"),
                count(warnings, "warning")
            ),
        };
        let endpoints = self
            .checks
            .map_or(0, |checks| checks.unconstrained_endpoints);
        SdcAuditResponse {
            defined_clocks: clocks.iter().map(summarized).collect(),
            sdc_path: self.path,
            unconstrained_inputs: inputs,
            unconstrained_outputs: outputs,
            unconstrained_endpoints: endpoints,
            missing_clock_groups,
            issues,
            passed: errors == 0,
            summary,
        }
    }

    /// Ports in one direction without any constraint, other than clocks and resets.
    fn unconstrained(&self, direction: Direction) -> Vec<String> {
        let constraints = &self.constraints;
        let covered = match direction {
            Direction::Input => &constraints.inputs,
            _ => &constraints.outputs,
        };
        let names = |names: Option<&Vec<String>>| -> BTreeSet<String> {
            names.into_iter().flatten().cloned().collect()
        };
        let tree = self.tree.as_ref();
        let resets = names(tree.map(|tree| &tree.resets));
        let mut clocks = names(tree.map(|tree| &tree.clocks));
        let defined = constraints.clocks.iter().flat_map(|clock| &clock.sources);
        clocks.extend(defined.cloned());
        if tree.is_none() {
            let ports = constraints.ports.iter().map(|port| port.name.as_str());
            clocks.extend(clock_names(ports));
        }
        // The tool knows better if some of the constraints could not be understood.
        let of_tool = self.checks.filter(|_| !constraints.skipped.is_empty());
        let of_tool = of_tool.and_then(|checks| match direction {
            Direction::Input => Some(&checks.inputs_without_delay),
            _ => checks.outputs_without_delay.as_ref(),
        });
        let ports = constraints
            .ports
            .iter()
            .filter(|port| port.direction == direction);
        let missing = ports.filter(|port| {
            let is_other = direction == Direction::Input
                && (clocks.contains(&port.name)
                    || resets.contains(&port.name)
                    || is_reset_name(&port.name));
            let is_missing = match of_tool {
                Some(names) => names.iter().any(|name| {
                    let base = name.split('[').next().unwrap_or(name);
                    base == port.name
                }),
                None => !covered.has(port),
            };
            is_missing && !is_other
        });
        missing.map(|port| port.name.clone()).collect()
    }

    /// Ports that registers use as clocks, but that have none.
    fn undefined_clocks(&self) -> Vec<String> {
        let Some(tree) = &self.tree else {
            return vec![];
        };
        let constraints = &self.constraints;
        let has_clock = |name: &str| {
            let mut sources = constraints.clocks.iter().flat_map(|clock| &clock.sources);
            sources.any(|source| source == name || source.split('[').next() == Some(name))
        };
        let is_port = |name: &str| {
            let mut ports = constraints.ports.iter();
            ports.any(|port| port.name == name && port.direction != Direction::Output)
        };
        let clocks = tree.clocks.iter().filter(|name| {
            let base = name.split('[').next().unwrap_or(name);
            is_port(base) && !has_clock(name) && !has_clock(base)
        });
        let clocks = clocks.filter(|name| !constraints.constants.has_any(name));
        clocks.cloned().collect()
    }
}

/// Clocks of the design that do not depend on each other. Those without a source only stand for
/// something outside.
fn independent(clocks: &[Clock]) -> Vec<String> {
    let real = clocks.iter().filter(|clock| !clock.sources.is_empty());
    let roots = real.filter(|clock| clock.master.is_none());
    roots.map(|clock| clock.name.clone()).collect()
}

fn summarized(clock: &Clock) -> SdcClockSummary {
    SdcClockSummary {
        name: clock.name.clone(),
        period_ns: clock.period_ns,
        ports: clock.sources.clone(),
    }
}

fn count(number: usize, name: &str) -> String {
    match number {
        1 => format!("1 {name}"),
        number => format!("{number} {name}s"),
    }
}

/// `a, b and 3 more`
fn listed(names: &[String]) -> String {
    match names.len() {
        0..=MAX_NAMES => names.join(", "),
        count => format!(
            "{} and {} more",
            names[..MAX_NAMES].join(", "),
            count - MAX_NAMES
        ),
    }
}

#[cfg(test)]
mod tests;
