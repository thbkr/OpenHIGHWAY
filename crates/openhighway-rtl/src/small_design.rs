//! Finds designs that are too small for the default core utilization of ORFS. The core then has no room for
//! the straps of the power grid, and the floorplan stops.

use openhighway_core::{ProjectManifest, QuickFix, QuickFixAction};
use openhighway_workspace::{Workspace, is_verilog, is_verilog_header, map_setting};
use serde_json::json;
use std::collections::HashMap;

use crate::classify::File;
use crate::lexer::without_comments;
use crate::preflight::{overrides, text};
use crate::structure::Structure;
use crate::top::{self, Top};

const KEY: &str = "core_utilization";
/// Values for the parameters of the top module.
pub(crate) const PARAMETERS: &str = "verilog_top_params";
/// In percent, like all others.
const DEFAULT_UTILIZATION: f64 = 40.0;
/// Whoever chose less has thought about it.
const MIN_UTILIZATION: f64 = 30.0;
/// The lowest that ORFS projects can have.
const LOWEST_UTILIZATION: u32 = 5;
/// The best one comes first.
const SAFE_UTILIZATIONS: [u32; 3] = [15, 10, LOWEST_UTILIZATION];

/// The estimated size of a design is not exact, and the suggestion has to be enough.
const SAFE_MARGIN: f64 = 1.2;

/// Size of the smallest core with a power grid, in NAND gates as [`Structure::gates`] counts them. Measured
/// with counters of different widths: at 40%, those with 9 bits still fail for `sky130hd`, and those with 10
/// have enough room. None if there is always enough room.
fn smallest_core(platform: &str) -> Option<f64> {
    match platform {
        "asap7" => None,
        "gf180" => Some(590.0),
        "ihp-sg13g2" => Some(505.0),
        "nangate45" => Some(1050.0),
        "sky130hs" => Some(215.0),
        // `sky130hd`, and those that are not known.
        _ => Some(265.0),
    }
}

/// Whether the utilization decides about the size of the core, and ORFS makes its usual power grid in it.
fn has_usual_core(project: &ProjectManifest) -> bool {
    // These decide about the core or its power grid instead.
    let own = ["die_area", "core_area", "PDN_TCL", "FOOTPRINT_TCL"];
    let own_variables = ["CORE_UTILIZATION", "DIE_AREA", "CORE_AREA", "PDN_TCL"];
    let variables = map_setting(project, "extra_mk_vars").unwrap_or_default();
    let has_own_area = project.floorplan.as_ref().is_some_and(|plan| {
        let has_padring = plan.padring.as_ref().is_some_and(|ring| ring.enabled);
        has_padring || plan.die_area_um.is_some() || plan.core_area_um.is_some()
    });
    project.backend_id == "orfs"
        && project.macros.is_empty()
        && !has_own_area
        && own.iter().all(|key| text(project, key).is_empty())
        && !own_variables
            .iter()
            .any(|name| variables.contains_key(*name))
}

/// The best utilization with enough room for a design of some gates. None if even the lowest may be too high.
fn safe_utilization(gates: u64, smallest: f64) -> Option<u32> {
    let has_room = |utilization: &u32| {
        gates as f64 * 100.0 / f64::from(*utilization) >= smallest * SAFE_MARGIN
    };
    SAFE_UTILIZATIONS.into_iter().find(has_room)
}

/// The core utilization that a small design needs for its power grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmallDesign {
    /// In percent.
    pub utilization: u32,
    /// Whether the core has enough room then. Otherwise, there is no lower one, and it may need a die area.
    pub is_enough: bool,
}

/// The core utilization for a design whose core was too small at `failed` percent, if the design is small. It
/// is the one that [`preflight`](crate::preflight) suggests, and may be higher than `failed`. None for all
/// other designs, and if the size of this one cannot be told from its sources.
pub fn small_design_utilization(
    workspace: &Workspace,
    project: &ProjectManifest,
    failed: f64,
) -> Option<SmallDesign> {
    if !has_usual_core(project) {
        return None;
    }
    let smallest = smallest_core(project.pdk.trim())?;
    let sources = project.source_files.iter();
    let sources = sources.filter(|path| is_verilog(path) || is_verilog_header(path));
    let read = |path: &String| {
        let text = workspace.read_lossy(path).ok()?;
        Some((path.clone(), without_comments(&text)))
    };
    let sources: Vec<(String, String)> = sources.map(read).collect::<Option<_>>()?;
    let files: Vec<File> = sources.iter().map(|(p, t)| File::new(p, t)).collect();
    let files: Vec<&File> = files.iter().collect();
    let top = top::find_module(&files, project.top_module.trim())?;
    let parameters = overrides(project, Some(PARAMETERS));
    // With a margin, because the estimate may be a little too high for a design that did not have enough room.
    // One that has failed at a low utilization is not larger than those that fail at the default.
    let limit = smallest * SAFE_MARGIN * failed.max(DEFAULT_UTILIZATION) / 100.0;
    let gates = Structure::new(&files).gates(top, &parameters, &[], limit as u64)?;
    let safe = safe_utilization(gates, smallest);
    (gates > 0).then_some(SmallDesign {
        utilization: safe.unwrap_or(LOWEST_UTILIZATION),
        is_enough: safe.is_some(),
    })
}

/// What to tell about a design that may be too small, and a utilization that gives it more room. `files` are
/// all sources, and `parameters` the values that the project gives to those of the top module.
pub(crate) fn problem(
    project: &ProjectManifest,
    top: Top,
    files: &[&File],
    parameters: &HashMap<String, i64>,
) -> Option<(String, QuickFix)> {
    if !has_usual_core(project) {
        return None;
    }
    let set = text(project, KEY);
    let utilization = match &set[..] {
        "" => DEFAULT_UTILIZATION,
        set => set.parse().ok()?,
    };
    if utilization < MIN_UTILIZATION {
        return None;
    }
    let smallest = smallest_core(project.pdk.trim())?;
    // Without a margin: most designs of nearly this size have enough room, and a floorplan that fails after
    // all does so within seconds, and says what to do.
    let limit = smallest * utilization / 100.0;
    let gates = Structure::new(files).gates(top, parameters, &[], limit as u64)?;
    // Without any, it is not a design yet.
    if gates == 0 {
        return None;
    }

    let safe = safe_utilization(gates, smallest);
    let mut detail = format!(
        "'{}' only has the size of about {gates} gates. At a core utilization of {utilization}%{}, the core of such a small design can be too small for the straps of the power grid. The floorplan of ORFS then stops with 'Insufficient width to add straps' (PDN-0185). Lower the core utilization, or set a die area.",
        top.module.name,
        if set.is_empty() {
            ", which is the default"
        } else {
            ""
        },
    );
    if safe.is_none() {
        detail += &format!(
            " This one may even need a die area, since {LOWEST_UTILIZATION}% is the lowest utilization."
        );
    }
    let safe = safe.unwrap_or(LOWEST_UTILIZATION);
    let quick_fix = QuickFix {
        id: "lower-core-utilization".into(),
        label: format!("Set core utilization to {safe}%"),
        description: format!("Sets {KEY} to {safe}, which makes the core larger."),
        action: QuickFixAction::SetConfig {
            key: KEY.into(),
            value: json!(safe),
            rerun_from_node: None,
        },
    };
    Some((detail, quick_fix))
}
