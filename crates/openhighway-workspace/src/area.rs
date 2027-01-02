//! The size of a chip, from the settings of its project.

use openhighway_core::{CoreError, FloorplanPlan, PadringPlan, ProjectManifest, Result};
use serde_json::{Map, Value};

use crate::maps::map_setting;
use crate::paths::work_dir;

/// A rectangle in µm: left, bottom, right, top.
pub type Area = [f64; 4];

/// An explicitly given size of the chip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DieSize {
    pub die: Area,
    /// Inside of the die.
    pub core: Option<Area>,
}

/// A setting: its name, and its text unless it is unset.
type Setting<'a> = (&'a str, Option<&'a str>);

/// The size of the chip, from the settings of the backend or else from the floorplan editor.
pub fn die_size(
    die: Setting,
    core: Setting,
    plan: Option<&FloorplanPlan>,
) -> Result<Option<DieSize>> {
    let of_plan = |what: &str, area: Option<Area>| {
        let key = format!("{what} of the floorplan");
        area.map(|area| check_area(&key, area)).transpose()
    };
    let of_setting = |(key, text): Setting| text.map(|text| parse_area(key, text)).transpose();
    let plan_die = of_plan("die area", plan.and_then(|plan| plan.die_area_um))?;
    let plan_core = of_plan("core area", plan.and_then(|plan| plan.core_area_um))?;
    let set_die = of_setting(die)?;
    // The core area of the plan is of no use for another die.
    let is_same_die = set_die.is_none() || plan_die.is_none() || set_die == plan_die;
    let core_area = of_setting(core)?.or(plan_core.filter(|_| is_same_die));
    match (set_die.or(plan_die), core_area) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(CoreError::Config(format!(
            "'{}' needs '{}' to be set as well",
            core.0, die.0
        ))),
        (Some(outer), Some(inner)) if !contains_area(outer, inner) => Err(CoreError::Config(
            format!("'{}' must be inside of '{}'", core.0, die.0),
        )),
        (Some(die), core) => Ok(Some(DieSize { die, core })),
    }
}

/// Whether an area is inside of another one, or the same.
pub fn contains_area(outer: Area, inner: Area) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

/// The die and core area of a project, by the names of the settings that its backend has for them. Blank ones
/// count as unset.
pub fn project_die_size(project: &ProjectManifest) -> Result<Option<DieSize>> {
    let (die, core) = area_settings(&project.backend_id);
    let setting = |key| {
        let text = project.config.get(key).and_then(|value| value.as_str());
        (key, text.map(str::trim).filter(|text| !text.is_empty()))
    };
    die_size(setting(die), setting(core), project.floorplan.as_ref())
}

/// Like [`project_die_size`], but additional settings with the names of the tools win, as they do in a run.
/// None if the size only follows from the utilization, or if it cannot be read.
pub fn used_die_size(project: &ProjectManifest) -> Option<DieSize> {
    let own = padring_die(project).or_else(|| project_die_size(project).ok().flatten());
    let extra = extra_settings(project);
    let area = |name: &str| extra.get(name).and_then(area_value);
    let die = area("DIE_AREA").or(own.map(|size| size.die))?;
    let core = area("CORE_AREA").or(own.and_then(|size| size.core));
    Some(DieSize {
        die,
        core: core.filter(|core| contains_area(die, *core)),
    })
}

/// Whether the project says how large the die is, in any of the places for that, so that the utilization has no
/// effect. It may be nothing that can be read here, such as the name of another variable.
pub fn has_fixed_die(project: &ProjectManifest) -> bool {
    let is_set = |value: &Value| match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(numbers) => !numbers.is_empty(),
        _ => true,
    };
    let (die, _) = area_settings(&project.backend_id);
    let extra = extra_settings(project);
    let is_absolute = extra.get("FP_SIZING").and_then(Value::as_str) == Some("absolute");
    let plan = project.floorplan.as_ref();
    project.config.get(die).is_some_and(is_set)
        // The others take the die from a DEF file.
        || ["DIE_AREA", "FLOORPLAN_DEF", "FP_DEF_TEMPLATE"]
            .iter()
            .any(|name| extra.get(*name).is_some_and(is_set))
        || is_absolute
        || plan.is_some_and(|plan| plan.die_area_um.is_some())
        || padring_die(project).is_some()
}

/// The padring that the flow of a project puts around the design. LibreLane builds none.
fn padring(project: &ProjectManifest) -> Option<&PadringPlan> {
    let plan = project.floorplan.as_ref()?.padring.as_ref()?;
    (plan.enabled && project.backend_id == "orfs").then_some(plan)
}

/// Where the flow of a project with a padring gets its top module from, relative to the workspace: a wrapper with
/// the pads and the design, which each run writes. None if the design itself is what the flow builds.
pub fn chip_wrapper(project: &ProjectManifest) -> Option<String> {
    padring(project)?;
    let (work, top) = (work_dir(&project.id), project.top_module.trim());
    Some(format!("{work}/{top}_chip.v"))
}

/// The size of a chip with a padring, which only fits to its own.
fn padring_die(project: &ProjectManifest) -> Option<DieSize> {
    let plan = padring(project)?;
    let (width, height) = (plan.die_width_um, plan.die_height_um);
    let margin = plan.pad_ring_margin_um;
    Some(DieSize {
        die: valid([0.0, 0.0, width, height])?,
        core: valid([margin, margin, width - margin, height - margin]),
    })
}

/// The settings by the names of the tools.
fn extra_settings(project: &ProjectManifest) -> Map<String, Value> {
    let key = match project.backend_id.as_str() {
        "librelane" => "extra_json",
        _ => "extra_mk_vars",
    };
    map_setting(project, key).unwrap_or_default()
}

/// Reads `x0 y0 x1 y1`, as text or as a list, which may be text itself.
fn area_value(value: &Value) -> Option<Area> {
    let numbers: Vec<f64> = match value {
        Value::Array(numbers) => numbers.iter().map(Value::as_f64).collect::<Option<_>>()?,
        Value::String(text) => {
            let words = text.trim().trim_start_matches('[').trim_end_matches(']');
            let words = words
                .split([' ', '\t', ','])
                .filter(|word| !word.is_empty());
            words.map(|word| word.parse().ok()).collect::<Option<_>>()?
        }
        _ => return None,
    };
    valid(numbers.try_into().ok()?)
}

/// Names of the settings for the die and the core area.
pub fn area_settings(backend_id: &str) -> (&'static str, &'static str) {
    match backend_id {
        "librelane" => ("DIE_AREA", "CORE_AREA"),
        _ => ("die_area", "core_area"),
    }
}

/// Reads `x0 y0 x1 y1`.
fn parse_area(key: &str, text: &str) -> Result<Area> {
    let numbers = text.split_whitespace().map(|n| n.parse().ok());
    let numbers: Option<Vec<f64>> = numbers.collect();
    let area = numbers.and_then(|numbers| numbers.try_into().ok());
    area.and_then(valid).ok_or_else(|| invalid(key, text))
}

/// Fails with a configuration error naming the area, unless the corners are in order.
pub fn check_area(key: &str, area: Area) -> Result<Area> {
    valid(area).ok_or_else(|| invalid(key, &area.map(|n| n.to_string()).join(" ")))
}

fn valid([x0, y0, x1, y1]: Area) -> Option<Area> {
    let is_ordered = x0 >= 0.0 && y0 >= 0.0 && x0 < x1 && y0 < y1;
    // Turns -0 into 0.
    (is_ordered && x1.is_finite() && y1.is_finite()).then_some([x0 + 0.0, y0 + 0.0, x1, y1])
}

fn invalid(key: &str, text: &str) -> CoreError {
    CoreError::Config(format!(
        "'{key}' must be 'x0 y0 x1 y1' in um with 0 <= x0 < x1 and 0 <= y0 < y1, got '{text}'"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn areas_are_four_ordered_numbers() {
        let area = |text| parse_area("die_area", text);
        assert_eq!(area("0 0 800 800").unwrap(), [0.0, 0.0, 800.0, 800.0]);
        assert_eq!(area("-0 .5\t1e2 7").unwrap(), [0.0, 0.5, 100.0, 7.0]);
        assert!(area("-0 0 1 1").unwrap()[0].is_sign_positive());
        for wrong in [
            "",
            "0 0 800",
            "0 0 800 800 800",
            "0,0,800,800",
            "0 0 800 x",
            "-1 0 800 800",
            "0 -1 800 800",
            "800 0 800 800",
            "0 9 800 8",
            "0 0 inf 800",
            "0 0 800 1e999",
            "nan 0 800 800",
            "0 0 800 nan",
        ] {
            let message = area(wrong).unwrap_err().to_string();
            assert!(message.contains("'die_area' must be"), "{wrong}: {message}");
        }
    }

    fn project(backend: &str, config: Value, die: Option<Area>) -> ProjectManifest {
        let plan = die.map(|die| json!({ "die_area_um": die }));
        let project = json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": backend,
            "top_module": "top", "source_files": [], "target": { "kind": "local" }, "config": config,
            "floorplan": plan, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        serde_json::from_value(project).unwrap()
    }

    #[test]
    fn dies_can_be_fixed_in_several_places() {
        let area = Some([0.0, 0.0, 90.0, 80.0]);
        let size = |die, core| Some(DieSize { die, core });
        let (die, core) = ([0.0, 0.0, 50.0, 40.0], [5.0, 5.0, 45.0, 35.0]);
        for (backend, config, plan, is_fixed, expected) in [
            ("orfs", json!({}), None, false, None),
            ("orfs", json!({ "die_area": " " }), None, false, None),
            ("orfs", json!({ "core_utilization": 30 }), None, false, None),
            (
                "orfs",
                json!({ "extra_mk_vars": { "DIE_AREA": "" } }),
                None,
                false,
                None,
            ),
            (
                "orfs",
                json!({ "DIE_AREA": "0 0 50 40" }),
                None,
                false,
                None,
            ),
            ("orfs", json!({}), area, true, size(area.unwrap(), None)),
            (
                "orfs",
                json!({ "die_area": "0 0 50 40" }),
                None,
                true,
                size(die, None),
            ),
            // The backends refuse it, but it says that the size is not to be calculated.
            (
                "orfs",
                json!({ "die_area": [0, 0, 50, 40] }),
                None,
                true,
                None,
            ),
            (
                "orfs",
                json!({ "extra_mk_vars": { "DIE_AREA": "0 0 50 40", "CORE_AREA": "5 5 45 35" } }),
                area,
                true,
                size(die, Some(core)),
            ),
            (
                "orfs",
                json!({ "extra_mk_vars": "{\"DIE_AREA\": \"$(SIZE)\"}" }),
                None,
                true,
                None,
            ),
            (
                "orfs",
                json!({ "extra_mk_vars": { "FLOORPLAN_DEF": "a.def" } }),
                None,
                true,
                None,
            ),
            (
                "librelane",
                json!({ "extra_json": { "DIE_AREA": [0, 0, 50, 40], "CORE_AREA": "[5, 5, 45, 35]" } }),
                None,
                true,
                size(die, Some(core)),
            ),
            (
                "librelane",
                json!({ "extra_json": { "FP_SIZING": "absolute" } }),
                None,
                true,
                None,
            ),
            (
                "librelane",
                json!({ "extra_json": { "FP_SIZING": "relative" } }),
                None,
                false,
                None,
            ),
            // Left from another backend.
            (
                "librelane",
                json!({ "die_area": "0 0 50 40" }),
                None,
                false,
                None,
            ),
        ] {
            let project = project(backend, config, plan);
            assert_eq!(has_fixed_die(&project), is_fixed, "{:?}", project.config);
            assert_eq!(used_die_size(&project), expected, "{:?}", project.config);
        }
    }

    #[test]
    fn padrings_have_their_own_die() {
        let mut chip = project("orfs", json!({}), Some([0.0, 0.0, 90.0, 80.0]));
        let ring = json!({ "enabled": true, "die_width_um": 1500, "die_height_um": 1400, "pad_ring_margin_um": 350 });
        chip.floorplan.as_mut().unwrap().padring = serde_json::from_value(ring).unwrap();
        let expected = DieSize {
            die: [0.0, 0.0, 1500.0, 1400.0],
            core: Some([350.0, 350.0, 1150.0, 1050.0]),
        };
        assert_eq!(used_die_size(&chip), Some(expected));
        let plan = chip.floorplan.as_mut().unwrap();
        plan.die_area_um = None;
        assert!(has_fixed_die(&chip));
        let plan = chip.floorplan.as_mut().unwrap();
        plan.padring.as_mut().unwrap().enabled = false;
        assert!(!has_fixed_die(&chip));
        assert_eq!(used_die_size(&chip), None);
    }

    #[test]
    fn settings_win_over_the_plan() {
        let size = |die, core, plan_die, plan_core| {
            let plan = FloorplanPlan {
                die_area_um: plan_die,
                core_area_um: plan_core,
                ..Default::default()
            };
            die_size(("die_area", die), ("core_area", core), Some(&plan))
        };
        let (big, small) = ([0.0, 0.0, 100.0, 100.0], [10.0, 10.0, 90.0, 90.0]);
        assert_eq!(size(None, None, None, None).unwrap(), None);
        let expected = |die, core| Some(DieSize { die, core });
        assert_eq!(
            size(None, None, Some(big), Some(small)).unwrap(),
            expected(big, Some(small))
        );
        assert_eq!(
            size(Some("0 0 100 100"), None, None, Some(small)).unwrap(),
            expected(big, Some(small))
        );
        // The core of the plan belongs to the die of the plan.
        assert_eq!(
            size(Some("0 0 50 50"), None, Some(big), Some(small)).unwrap(),
            expected([0.0, 0.0, 50.0, 50.0], None)
        );
        assert_eq!(
            size(None, Some("20 20 80 80"), Some(big), Some(small)).unwrap(),
            expected(big, Some([20.0, 20.0, 80.0, 80.0]))
        );
        let message = |result: Result<_>| result.unwrap_err().to_string();
        assert!(message(size(None, None, None, Some(small))).contains("needs 'die_area'"));
        assert!(message(size(None, None, Some(small), Some(big))).contains("inside of 'die_area'"));
        let wrong = [0.0, 0.0, -5.0, 5.0];
        assert!(message(size(None, None, Some(wrong), None)).contains("die area of the floorplan"));
    }
}
