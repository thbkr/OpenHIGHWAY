//! Finds designs that are too small for the default core utilization of ORFS. The core then has no room for
//! the straps of the power grid, and the floorplan stops.

use openhighway_core::{ProjectManifest, QuickFix, QuickFixAction};
use openhighway_workspace::map_setting;
use serde_json::json;
use std::collections::HashMap;

use crate::classify::File;
use crate::preflight::text;
use crate::structure::Structure;
use crate::top::Top;

const KEY: &str = "core_utilization";
/// In percent, like all others.
const DEFAULT_UTILIZATION: f64 = 40.0;
/// Whoever chose less has thought about it.
const MIN_UTILIZATION: f64 = 30.0;
/// The best one comes first. The last one is the lowest that ORFS projects can have.
const SAFE_UTILIZATIONS: [u32; 3] = [15, 10, 5];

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

/// What to tell about a design that may be too small, and a utilization that gives it more room. `files` are
/// all sources, and `parameters` the values that the project gives to those of the top module.
pub(crate) fn problem(
    project: &ProjectManifest,
    top: Top,
    files: &[&File],
    parameters: &HashMap<String, i64>,
) -> Option<(String, QuickFix)> {
    // These decide about the core or its power grid instead.
    let own = ["die_area", "core_area", "PDN_TCL", "FOOTPRINT_TCL"];
    let own_variables = ["CORE_UTILIZATION", "DIE_AREA", "CORE_AREA", "PDN_TCL"];
    let variables = map_setting(project, "extra_mk_vars").unwrap_or_default();
    let has_own_area = project.floorplan.as_ref().is_some_and(|plan| {
        let has_padring = plan.padring.as_ref().is_some_and(|ring| ring.enabled);
        has_padring || plan.die_area_um.is_some() || plan.core_area_um.is_some()
    });
    if project.backend_id != "orfs"
        || !project.macros.is_empty()
        || has_own_area
        || own.iter().any(|key| !text(project, key).is_empty())
        || own_variables
            .iter()
            .any(|name| variables.contains_key(*name))
    {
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

    let has_room = |utilization: &&u32| {
        gates as f64 * 100.0 / f64::from(**utilization) >= smallest * SAFE_MARGIN
    };
    let safe = SAFE_UTILIZATIONS.iter().find(has_room);
    let lowest = SAFE_UTILIZATIONS[SAFE_UTILIZATIONS.len() - 1];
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
            " This one may even need a die area, since {lowest}% is the lowest utilization."
        );
    }
    let safe = safe.copied().unwrap_or(lowest);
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
