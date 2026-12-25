//! Checks a floorplan while it is being edited, so it reports everything at once and is fast.

use openhighway_core::{
    CoreError, DiagnosticSeverity, FloorplanIssue, FloorplanValidationResponse, MacroReference,
    PinEdge, ProjectManifest,
};
use openhighway_rtl::{has_own_connections, place_origins, placement_problems};
use openhighway_workspace::{Workspace, macro_size};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::area::{Area, contains, die_size};
use super::pins::{Pattern, groups, spacing_problem};
use super::placement::{Orientation, instance_problem, is_macro_name, is_safe_path};
use super::power::{pin_problem, supply_pins};

/// Coordinates that differ by less are the same. Databases have a resolution of 1 nm or more.
const TOLERANCE_UM: f64 = 1e-4;
/// Beyond this share of the core, there is hardly any space for cells and wires.
const MAX_COVERAGE_PCT: f64 = 70.0;

/// An instance with a known place.
struct Placed<'a> {
    instance: &'a str,
    outline: Area,
    keepout: Area,
}

#[derive(Default)]
pub(super) struct Issues(pub(super) Vec<FloorplanIssue>);

impl Issues {
    fn add(
        &mut self,
        severity: DiagnosticSeverity,
        code: &str,
        instance: Option<&str>,
        message: String,
    ) {
        self.0.push(FloorplanIssue {
            severity,
            code: code.into(),
            message,
            instance_name: instance.map(String::from),
        });
    }

    pub(super) fn error(&mut self, code: &str, instance: Option<&str>, message: String) {
        self.add(DiagnosticSeverity::Error, code, instance, message);
    }

    pub(super) fn warning(&mut self, code: &str, instance: Option<&str>, message: String) {
        self.add(DiagnosticSeverity::Warning, code, instance, message);
    }
}

/// Checks the macros, their placement, and the I/O pins of a project.
pub fn validate_floorplan(
    workspace: &Workspace,
    project: &ProjectManifest,
) -> FloorplanValidationResponse {
    let mut issues = Issues::default();
    // As a run places its macros.
    let mut project = project.clone();
    for problem in place_origins(workspace, &mut project) {
        issues.add(problem.severity, problem.code, None, problem.message);
    }
    let project = &project;
    let sizes = macro_sizes(workspace, project, &mut issues);

    let plan = project.floorplan.as_ref();
    let [die_key, core_key] = match project.backend_id.as_str() {
        "librelane" => ["DIE_AREA", "CORE_AREA"],
        _ => ["die_area", "core_area"],
    };
    let setting = |key| {
        let text = project.config.get(key).and_then(|value| value.as_str());
        text.map(str::trim).filter(|text| !text.is_empty())
    };
    let size = die_size(
        (die_key, setting(die_key)),
        (core_key, setting(core_key)),
        plan,
    );
    let size = size.unwrap_or_else(|e| {
        issues.error("invalid_die_area", None, detail(e));
        None
    });
    if let Some(size) = size
        && let Some(planned) = plan.and_then(|plan| plan.die_area_um)
        && size.die != planned
    {
        issues.warning(
            "die_area_conflict",
            None,
            format!(
                "The setting '{die_key}' ({}) is used instead of the die area of the floorplan ({})",
                corners(size.die),
                corners(planned)
            ),
        );
    }

    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let mut placed: Vec<Placed> = Vec::new();
    let mut macro_area_um2 = 0.0;
    let mut names = HashSet::new();
    for placement in placements {
        let instance = placement.instance_name.as_str();
        if let Some((code, problem)) = instance_problem(placement) {
            issues.error(code, Some(instance), sentence(&problem));
        }
        if !names.insert(instance) {
            let message = format!("The instance '{instance}' is placed more than once");
            issues.error("duplicate_instance", Some(instance), message);
        }
        let size = sizes.get(placement.macro_name.as_str());
        if size.is_none() {
            let message = format!(
                "'{instance}' uses the macro '{}', which is not in the macro library of the project",
                placement.macro_name
            );
            issues.error("missing_macro_ref", Some(instance), message);
        }
        let orientation = Orientation::parse(&placement.orientation);
        if orientation.is_none() {
            let message = format!(
                "'{instance}' has the orientation '{}'. It must be N, S, E, W, FN, FS, FE or FW",
                placement.orientation
            );
            issues.error("invalid_orientation", Some(instance), message);
        }
        let Some(Some(size)) = size.copied() else {
            continue;
        };
        macro_area_um2 += size[0] * size[1];
        let Some(orientation) = orientation else {
            continue;
        };
        let [width, height] = orientation.apply(size);
        let (x, y) = (placement.x_um, placement.y_um);
        let halo = placement
            .halo_um
            .unwrap_or_default()
            .map(|side| side.max(0.0));
        placed.push(Placed {
            instance,
            outline: [x, y, x + width, y + height],
            keepout: [
                x - halo[0],
                y - halo[1],
                x + width + halo[2],
                y + height + halo[3],
            ],
        });
    }

    let (bounds, bounds_name) = match size {
        Some(size) => match size.core {
            Some(core) => (Some(core), "core"),
            None => (Some(size.die), "die"),
        },
        None => (None, ""),
    };
    if let Some(bounds) = bounds {
        let [x0, y0, x1, y1] = bounds;
        let with_tolerance = [
            x0 - TOLERANCE_UM,
            y0 - TOLERANCE_UM,
            x1 + TOLERANCE_UM,
            y1 + TOLERANCE_UM,
        ];
        for Placed {
            instance, outline, ..
        } in &placed
        {
            if !contains(with_tolerance, *outline) {
                let message = format!(
                    "'{instance}' ({}) is not inside of the {bounds_name} area ({})",
                    corners(*outline),
                    corners(bounds)
                );
                issues.error("macro_out_of_bounds", Some(instance), message);
            }
        }
    } else if !placed.is_empty() {
        let message = "The macros have fixed locations, but there is no die area. The size of the die \
                       then depends on the utilization, and the macros may end up outside of it";
        issues.warning("missing_die_area", None, message.into());
    }
    check_overlaps(&placed, &mut issues);

    let core_area_um2 = bounds.map(|[x0, y0, x1, y1]| (x1 - x0) * (y1 - y0));
    let macro_coverage_pct = core_area_um2.map(|area| macro_area_um2 / area * 100.0);
    if let Some(coverage) = macro_coverage_pct.filter(|coverage| *coverage > MAX_COVERAGE_PCT) {
        let message = format!(
            "The macros cover {coverage:.1} % of the {bounds_name} area. Above {MAX_COVERAGE_PCT:.0} %, there is \
             hardly any space for cells and wires"
        );
        issues.warning("high_macro_coverage", None, message);
    }
    for problem in placement_problems(workspace, project) {
        let instance = problem.instance.as_deref();
        issues.add(problem.severity, problem.code, instance, problem.message);
    }
    check_power(project, &mut issues);
    check_pins(project, &mut issues);

    let is_error = |issue: &FloorplanIssue| issue.severity == DiagnosticSeverity::Error;
    FloorplanValidationResponse {
        valid: !issues.0.iter().any(is_error),
        issues: issues.0,
        macro_area_um2,
        core_area_um2,
        macro_coverage_pct,
    }
}

/// Width and height of every macro of the project. None for those that cannot be read.
fn macro_sizes<'a>(
    workspace: &Workspace,
    project: &'a ProjectManifest,
    issues: &mut Issues,
) -> HashMap<&'a str, Option<[f64; 2]>> {
    let mut sizes = HashMap::new();
    for reference in &project.macros {
        let name = reference.name.as_str();
        if !is_macro_name(name) {
            let message = format!("'{name}' cannot be the name of a macro");
            issues.error("invalid_macro_name", None, message);
        }
        if sizes.contains_key(name) {
            let message = format!("The macro '{name}' is in the macro library more than once");
            issues.error("duplicate_macro", None, message);
            continue;
        }
        let has_lef = check_files(workspace, reference, issues);
        let size = has_lef.then(|| macro_size(workspace, &reference.lef_path, name));
        let size = match size {
            None => None,
            Some(Ok((found, size))) => {
                if found != name {
                    let message = format!(
                        "'{}' describes the macro '{}', not '{name}'. The name must be the one of the module in \
                         the RTL",
                        reference.lef_path, found
                    );
                    issues.warning("macro_name_mismatch", None, message);
                }
                Some(size)
            }
            Some(Err(e)) => {
                issues.error("invalid_macro_lef", None, detail(e));
                None
            }
        };
        sizes.insert(name, size);
    }
    sizes
}

/// Whether the LEF file of a macro is there. Reports all files that are not.
fn check_files(workspace: &Workspace, reference: &MacroReference, issues: &mut Issues) -> bool {
    let name = &reference.name;
    let mut has_lef = true;
    let library = reference.lib_path.as_deref().unwrap_or_default();
    for (kind, path) in [
        ("LEF", reference.lef_path.as_str()),
        ("GDS", &reference.gds_path),
        ("Liberty", library),
    ] {
        let is_lef = kind == "LEF";
        let is_there = if path.trim().is_empty() {
            match kind {
                "LEF" => {
                    let message = format!("The macro '{name}' has no LEF file");
                    issues.error("missing_macro_file", None, message);
                }
                "GDS" => {
                    let message = format!(
                        "The macro '{name}' has no GDS file. The final layout is empty in its place, and \
                         LibreLane does not accept that"
                    );
                    issues.warning("missing_macro_file", None, message);
                }
                // Without it, the timing of the macro is unknown.
                _ => {}
            }
            false
        } else if !is_safe_path(path) {
            let message = format!(
                "The {kind} file '{path}' of the macro '{name}' cannot be used: the path must be inside of the \
                 workspace, without spaces and special characters"
            );
            issues.error("missing_macro_file", None, message);
            false
        } else if Path::new(path).has_root() && workspace.relative_path(path).is_err() {
            // Such as in the PDK of a container. What is on this computer is not told.
            let message = format!(
                "The {kind} file '{path}' of the macro '{name}' is outside of the workspace, so it cannot be \
                 checked here. It must exist on the execution target"
            );
            issues.warning("missing_macro_file", None, message);
            false
        } else if !workspace.locate(path).is_ok_and(|path| path.is_file()) {
            let message =
                format!("The {kind} file '{path}' of the macro '{name}' is not in the workspace");
            issues.error("missing_macro_file", None, message);
            false
        } else {
            true
        };
        if is_lef {
            has_lef = is_there;
        }
    }
    has_lef
}

/// A macro must not reach into another one, nor into the space that another one keeps free. Two such
/// spaces may overlap.
fn check_overlaps(placed: &[Placed], issues: &mut Issues) {
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            let message = if overlap(a.outline, b.outline) {
                format!("'{}' and '{}' overlap", a.instance, b.instance)
            } else if overlap(a.keepout, b.outline) {
                format!("'{}' is in the halo of '{}'", b.instance, a.instance)
            } else if overlap(a.outline, b.keepout) {
                format!("'{}' is in the halo of '{}'", a.instance, b.instance)
            } else {
                continue;
            };
            // Both are marked in the editor.
            for instance in [a.instance, b.instance] {
                issues.error("macro_overlap", Some(instance), message.clone());
            }
        }
    }
}

fn overlap(a: Area, b: Area) -> bool {
    let along = |i: usize| a[i].max(b[i]) + TOLERANCE_UM < a[i + 2].min(b[i + 2]);
    along(0) && along(1)
}

/// Without a connection of its supply pins, a macro gets no power, or the power grid is not even made.
fn check_power(project: &ProjectManifest, issues: &mut Issues) {
    if has_own_connections(project) {
        return;
    }
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let setting = match project.backend_id.as_str() {
        "librelane" => "PDN_MACRO_CONNECTIONS",
        _ => "PDN_TCL",
    };
    for reference in &project.macros {
        let name = reference.name.as_str();
        if let Some(problem) = pin_problem(reference) {
            issues.error("invalid_power_pin", None, sentence(&problem));
        }
        // One of them is enough to find the macro.
        let placed = placements.iter().find(|p| p.macro_name == name);
        let is_intended = reference.power.as_ref().is_some_and(|p| !p.connect_pdn);
        if let Some(placed) = placed
            && !is_intended
            && supply_pins(reference).is_none()
        {
            let message = format!(
                "The power and ground pins of the macro '{name}' are not known, so it is not connected to the \
                 power grid. Set them in the macro library, or '{setting}' in the additional settings, before \
                 running the floorplan"
            );
            issues.warning(
                "macro_missing_power_pins",
                Some(&placed.instance_name),
                message,
            );
        }
    }
}

fn check_pins(project: &ProjectManifest, issues: &mut Issues) {
    let mut edges: HashMap<String, PinEdge> = HashMap::new();
    let mut reported = HashSet::new();
    for group in groups(project.floorplan.as_ref()) {
        if let Some(problem) = spacing_problem(group.spacing_multiplier) {
            issues.error("invalid_pin_spacing", None, sentence(&problem));
        }
        for pattern in &group.patterns {
            let regex = match Pattern::parse(pattern) {
                Ok(pattern) => pattern.regex,
                Err(problem) => {
                    issues.error("invalid_pin_pattern", None, sentence(&problem));
                    continue;
                }
            };
            match edges.get(&regex) {
                Some(edge) if *edge != group.edge && reported.insert(regex.clone()) => {
                    let message = format!(
                        "The pins '{}' are assigned to more than one edge. The {} edge gets them",
                        pattern.trim(),
                        edge_name(*edge)
                    );
                    issues.warning("duplicate_pin_pattern", None, message);
                }
                Some(_) => {}
                None => _ = edges.insert(regex, group.edge),
            }
        }
    }
}

fn edge_name(edge: PinEdge) -> &'static str {
    match edge {
        PinEdge::North => "north",
        PinEdge::South => "south",
        PinEdge::East => "east",
        PinEdge::West => "west",
    }
}

fn corners(area: Area) -> String {
    let rounded = area.map(|n| ((n * 1e3).round() / 1e3).to_string());
    rounded.join(" ")
}

/// The message without the kind of the error.
fn detail(error: CoreError) -> String {
    match error {
        CoreError::Config(message) => sentence(&message),
        error => error.to_string(),
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).collect()
}
