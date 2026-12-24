//! Which supply pins of the macros are connected to the power grid.

use openhighway_core::{CoreError, MacroReference, ProjectManifest, Result};
use openhighway_workspace::map_setting;

use super::placement::placed_macros;

/// The memories of IHP have two pins for the same supply.
const TWIN_PINS: [&str; 2] = ["VDD!", "VDDARRAY!"];

/// A macro that is to be connected, with names that are safe to be written into scripts.
#[derive(Debug, Clone)]
pub struct MacroPower<'a> {
    pub reference: &'a MacroReference,
    /// The configured pin, and others for the same net that the macro may have.
    pub power_pins: Vec<&'a str>,
    pub ground_pin: &'a str,
    /// Those in the floorplan. The design may have more.
    pub instances: Vec<&'a str>,
}

/// The macros of a project that are to be connected to the power grid. None if the user takes care of
/// that. Fails for pins that cannot be written into scripts.
pub fn powered_macros(project: &ProjectManifest) -> Result<Vec<MacroPower<'_>>> {
    if has_own_connections(project) {
        return Ok(vec![]);
    }
    let placed = placed_macros(project)?;
    let mut powered = Vec::new();
    for reference in &project.macros {
        let Some([power_pin, ground_pin]) = supply_pins(reference) else {
            continue;
        };
        if let Some(problem) = pin_problem(reference) {
            return Err(CoreError::Config(problem));
        }
        let mut power_pins = vec![power_pin];
        if TWIN_PINS.contains(&power_pin) {
            power_pins.extend(TWIN_PINS.iter().filter(|pin| **pin != power_pin));
        }
        let instances = placed.iter().filter(|p| p.reference.name == reference.name);
        powered.push(MacroPower {
            reference,
            power_pins,
            ground_pin,
            instances: instances.map(|placed| placed.instance).collect(),
        });
    }
    Ok(powered)
}

/// Whether the additional settings of the backend already say how macros are connected. Those of
/// another backend may be left from before it was changed.
pub(super) fn has_own_connections(project: &ProjectManifest) -> bool {
    let (key, names) = match project.backend_id.as_str() {
        // The second one is the name in OpenLane.
        "librelane" => (
            "extra_json",
            &["PDN_MACRO_CONNECTIONS", "FP_PDN_MACRO_HOOKS"][..],
        ),
        _ => ("extra_mk_vars", &["PDN_TCL"][..]),
    };
    map_setting(project, key)
        .is_some_and(|settings| names.iter().any(|name| settings.contains_key(*name)))
}

/// Power and ground pin of a macro that is to be connected, unless one of them is missing.
pub(super) fn supply_pins(reference: &MacroReference) -> Option<[&str; 2]> {
    let power = reference.power.as_ref().filter(|power| power.connect_pdn)?;
    let pins = [power.vdd_pin.trim(), power.gnd_pin.trim()];
    pins.iter().all(|pin| !pin.is_empty()).then_some(pins)
}

/// What is wrong with the names of the supply pins.
pub(super) fn pin_problem(reference: &MacroReference) -> Option<String> {
    let [power_pin, ground_pin] = supply_pins(reference)?;
    let name = &reference.name;
    if let Some(pin) = [power_pin, ground_pin].iter().find(|pin| !is_pin_name(pin)) {
        return Some(format!(
            "'{pin}' cannot be the name of a supply pin of the macro '{name}'"
        ));
    }
    (power_pin == ground_pin).then(|| {
        format!("the macro '{name}' has the same pin '{power_pin}' for power and for ground")
    })
}

/// Whether a supply pin of a macro can have this name: a plain word, which also is a regular expression
/// for itself. `VDD!` is a usual name for global nets.
pub fn is_pin_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_!".contains(c))
}
