use openhighway_core::{
    CoreError, MacroInstancePlacement, MacroReference, ProjectManifest, Result,
};
use openhighway_workspace::is_plain_path;
use std::collections::HashSet;

/// How a macro is turned and mirrored, with the names of DEF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    N,
    S,
    E,
    W,
    FN,
    FS,
    FE,
    FW,
}

impl Orientation {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "N" => Self::N,
            "S" => Self::S,
            "E" => Self::E,
            "W" => Self::W,
            "FN" => Self::FN,
            "FS" => Self::FS,
            "FE" => Self::FE,
            "FW" => Self::FW,
            _ => return None,
        })
    }

    /// Name in DEF and LEF, as used by LibreLane.
    pub fn def_name(self) -> &'static str {
        match self {
            Self::N => "N",
            Self::S => "S",
            Self::E => "E",
            Self::W => "W",
            Self::FN => "FN",
            Self::FS => "FS",
            Self::FE => "FE",
            Self::FW => "FW",
        }
    }

    /// Name in the commands of OpenROAD.
    pub fn openroad_name(self) -> &'static str {
        match self {
            Self::N => "R0",
            Self::S => "R180",
            Self::E => "R270",
            Self::W => "R90",
            Self::FN => "MY",
            Self::FS => "MX",
            Self::FE => "MYR90",
            Self::FW => "MXR90",
        }
    }

    /// Width and height after turning.
    pub(super) fn apply(self, [width, height]: [f64; 2]) -> [f64; 2] {
        match self {
            Self::N | Self::S | Self::FN | Self::FS => [width, height],
            Self::E | Self::W | Self::FE | Self::FW => [height, width],
        }
    }
}

/// A checked placement, safe to be written into scripts.
#[derive(Debug, Clone, Copy)]
pub struct PlacedMacro<'a> {
    pub instance: &'a str,
    /// The entry in the macros of the project.
    pub reference: &'a MacroReference,
    /// Lower-left corner in µm, after turning.
    pub location: [f64; 2],
    pub orientation: Orientation,
    /// Space to keep free: left, bottom, right, top. Belongs to the die, so it does not turn.
    pub halo: Option<[f64; 4]>,
}

/// The macros of a project, after checking everything that ends up in generated files.
pub fn macro_references(project: &ProjectManifest) -> Result<&[MacroReference]> {
    let mut names = HashSet::new();
    for reference in &project.macros {
        let name = &reference.name;
        if !is_macro_name(name) {
            return invalid(format!("invalid macro name '{name}'"));
        }
        if !names.insert(name) {
            return invalid(format!("the macro '{name}' is listed twice"));
        }
        if reference.lef_path.trim().is_empty() {
            return invalid(format!("the macro '{name}' has no LEF file"));
        }
        let library = reference.lib_path.as_deref().unwrap_or_default();
        for path in [&reference.lef_path, &reference.gds_path, library] {
            if !path.is_empty() && !is_safe_path(path) {
                return invalid(format!("invalid path '{path}' of the macro '{name}'"));
            }
        }
    }
    Ok(&project.macros)
}

/// The placed macros of a project. Fails for those that no tool could place.
pub fn placed_macros(project: &ProjectManifest) -> Result<Vec<PlacedMacro<'_>>> {
    let references = macro_references(project)?;
    let plan = project.floorplan.as_ref();
    let placements = plan.map_or(&[][..], |plan| &plan.macro_placements);
    let mut names = HashSet::new();
    let mut placed = Vec::new();
    for placement in placements {
        let MacroInstancePlacement {
            instance_name: instance,
            macro_name,
            orientation,
            ..
        } = placement;
        if let Some((_, problem)) = instance_problem(placement) {
            return invalid(problem);
        }
        if !names.insert(instance) {
            return invalid(format!("the instance '{instance}' is placed twice"));
        }
        let Some(reference) = references.iter().find(|r| r.name == *macro_name) else {
            return invalid(format!(
                "the macro '{macro_name}' of '{instance}' is not one of the project"
            ));
        };
        let Some(orientation) = Orientation::parse(orientation) else {
            return invalid(format!(
                "invalid orientation '{orientation}' of the macro '{instance}'"
            ));
        };
        placed.push(PlacedMacro {
            instance,
            reference,
            // Turns -0 into 0.
            location: [placement.x_um + 0.0, placement.y_um + 0.0],
            orientation,
            halo: placement.halo_um,
        });
    }
    Ok(placed)
}

/// Code and description of what is wrong with the name or the numbers of a placement.
pub(super) fn instance_problem(
    placement: &MacroInstancePlacement,
) -> Option<(&'static str, String)> {
    let name = &placement.instance_name;
    if !is_instance_name(name) {
        return Some((
            "invalid_instance_name",
            format!("'{name}' cannot be the name of an instance"),
        ));
    }
    if !(placement.x_um.is_finite() && placement.y_um.is_finite()) {
        return Some((
            "macro_out_of_bounds",
            format!("the location of '{name}' is not a number"),
        ));
    }
    let halo = placement.halo_um.unwrap_or_default();
    if !halo.iter().all(|side| side.is_finite() && *side >= 0.0) {
        return Some((
            "invalid_halo",
            format!("the halo of '{name}' must not be negative"),
        ));
    }
    None
}

/// Name of a cell in LEF.
pub(super) fn is_macro_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
}

/// A path through the hierarchy, such as `u_core/g_bank[1].u_ram`.
fn is_instance_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_/.[]-:".contains(c))
        && !name.starts_with('-')
}

/// Nothing special to make or Tcl, and not outside of the workspace. Libraries of a PDK have absolute
/// paths on the execution target.
pub(super) fn is_safe_path(path: &str) -> bool {
    is_plain_path(path) && !path.split('/').any(|part| part == "..")
}

fn invalid<T>(message: String) -> Result<T> {
    Err(CoreError::Config(message))
}
