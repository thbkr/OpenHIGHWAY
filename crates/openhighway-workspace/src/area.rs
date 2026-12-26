//! The size of a chip, from the settings of its project.

use openhighway_core::{CoreError, FloorplanPlan, ProjectManifest, Result};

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
        (Some(outer), Some(inner)) if !contains_area(outer, inner) => Err(CoreError::Config(format!(
            "'{}' must be inside of '{}'",
            core.0, die.0
        ))),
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
