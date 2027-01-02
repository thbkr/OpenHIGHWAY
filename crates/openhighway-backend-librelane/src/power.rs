//! Connections of macros to the power grid.

use openhighway_backend_common::{
    FIND_INSTANCES, GridStyle, MACRO_GRID, MacroPower, is_identifier, macro_grids, powered_macros,
};
use openhighway_core::{CoreError, ProjectManifest, Result};
use openhighway_executor::TopStraps;
use openhighway_workspace::{BUILD_AS_MACRO, is_built_as_macro, strap_layers};
use serde_json::{Map, Value, json};

pub(crate) const PDN_MACROS_TCL: &str = "pdn_macros.tcl";

/// Settings of the user, in LibreLane 3 and before, that a script for the power grid would get in the
/// way of.
const OWN_GRID: [&str; 4] = [
    "PDN_CFG",
    "FP_PDN_CFG",
    "PDN_CONNECT_MACROS_TO_GRID",
    "FP_PDN_ENABLE_MACROS_GRID",
];

/// Settings that choose the distance between the upper straps.
const OWN_STRAPS: [&str; 4] = [
    "PDN_HPITCH",
    "FP_PDN_HPITCH",
    "PDN_HOFFSET",
    "FP_PDN_HOFFSET",
];

/// Brings the upper straps closer together if a macro would be between them, which stops the flow with
/// PDN-0233. Those of sky130 are 153 um apart, and connect macros with pins on met4 by themselves. The settings
/// have a longer name before LibreLane 3. Its script reads them once more, so they cannot be changed here.
const CLOSER_STRAPS: &str = r#"
# Makes a strap, with another distance if it is on the given layer
proc openhighway_add_stripe {layer pitch offset args} {
  if {[lindex $args [expr {[lsearch -exact $args -layer] + 1}]] eq $layer} {
    foreach {option value} [list -pitch $pitch -offset $offset] {
      set at [lsearch -exact $args $option]
      if {$at >= 0} { lset args [expr {$at + 1}] $value }
    }
  }
  openhighway_pdn_stripe {*}$args
}

proc openhighway_closer_straps {macros} {
  foreach {name default} {
    MULTILAYER 1 HORIZONTAL_LAYER met5 HPITCH 0 HOFFSET 0 HWIDTH 0 HSPACING 0
  } {
    set $name $default
    foreach key [list FP_PDN_$name PDN_$name] {
      if {[info exists ::env($key)] && $::env($key) ne ""} { set $name $::env($key) }
    }
  }
  if {!$MULTILAYER || $HPITCH <= 0} { return }
  set block [ord::get_db_block]
  set core [ord::dbu_to_microns [[$block getCoreArea] yMin]]
  # Of a strap for each net
  set pair [expr {2 * $HWIDTH + $HSPACING}]
  set pitch $HPITCH
  foreach instance [$block getInsts] {
    if {[[$instance getMaster] getName] ni $macros} { continue }
    set box [$instance getBBox]
    set height [ord::dbu_to_microns [expr {[$box yMax] - [$box yMin]}]]
    # The pins may not reach to the edges.
    set bottom [expr {[ord::dbu_to_microns [$box yMin]] - $core + 0.05 * $height}]
    set top [expr {$bottom + 0.9 * $height}]
    set first [expr {$HOFFSET - $HWIDTH / 2.0}]
    set before [expr {max(0, ceil(($bottom - $first) / double($HPITCH)))}]
    if {$first + $before * $HPITCH + $pair > $top} {
      set pitch [expr {min($pitch, floor(0.9 * $height - $pair))}]
    }
  }
  # Closer ones would leave no space for wires.
  if {$pitch >= $HPITCH || $pitch < 2 * $pair} { return }
  puts "\[INFO\] The horizontal straps are $pitch um apart instead of $HPITCH um, so that they cross every macro."
  rename ::add_pdn_stripe ::openhighway_pdn_stripe
  set offset [expr {min($HOFFSET, $pitch)}]
  interp alias {} ::add_pdn_stripe {} ::openhighway_add_stripe $HORIZONTAL_LAYER $pitch $offset
}
"#;

/// Adds the settings that connect the macros. Returns the content of [`PDN_MACROS_TCL`] if it is needed.
/// `extra` are the additional settings, which win.
pub(crate) fn add(
    project: &ProjectManifest,
    std_cell_library: Option<&str>,
    extra: &Map<String, Value>,
    config: &mut Map<String, Value>,
) -> Result<Option<String>> {
    let macros = powered_macros(project)?;
    if macros.is_empty() {
        return Ok(None);
    }
    let [power_net, ground_net] = default_nets(&project.pdk, std_cell_library);
    let power_net = configured_net(extra, ["VDD_NETS", "VDD_PIN"]).unwrap_or(power_net);
    let ground_net = configured_net(extra, ["GND_NETS", "GND_PIN"]).unwrap_or(ground_net);
    let mut connections = Vec::new();
    for MacroPower {
        power_pins,
        ground_pin,
        instances,
        ..
    } in &macros
    {
        let mut patterns: Vec<String> = instances.iter().map(|name| pattern(name)).collect();
        if patterns.is_empty() {
            // LibreLane does not place them, and stops with an error unless a script of the user does. No
            // other cells have pins with these names, or they are supply pins as well.
            patterns.push(".*".into());
        }
        for pattern in patterns {
            for power_pin in power_pins {
                connections.push(format!(
                    "{pattern} {power_net} {ground_net} {power_pin} {ground_pin}"
                ));
            }
        }
    }
    config.insert("PDN_MACRO_CONNECTIONS".into(), json!(connections));

    if OWN_GRID.iter().any(|name| extra.contains_key(*name)) {
        return Ok(None);
    }
    const DEFAULT_GRID: &str = "source $::env(SCRIPTS_DIR)/openroad/common/pdn_cfg.tcl\n";
    let grid = if let Some(helpers) = helpers(&project.pdk) {
        let grids = GridStyle {
            straps: "$straps",
            helpers,
            halo: "[list $::env(FP_PDN_HORIZONTAL_HALO) $::env(FP_PDN_VERTICAL_HALO)]",
        };
        // LibreLane 3 has the settings under their old names as well while it reads the script.
        format!(
            "{DEFAULT_GRID}{FIND_INSTANCES}{MACRO_GRID}\n\
             set straps [list $::env(FP_PDN_VERTICAL_LAYER)]\n\
             if {{$::env(FP_PDN_MULTILAYER)}} {{ lappend straps $::env(FP_PDN_HORIZONTAL_LAYER) }}\n\
             {}",
            macro_grids(&macros, &grids)
        )
    } else if project.pdk.starts_with("sky130")
        && !OWN_STRAPS.iter().any(|name| extra.contains_key(*name))
    {
        let names = macros.iter().map(|used| used.reference.name.trim());
        let names: Vec<&str> = names.collect();
        format!(
            "{CLOSER_STRAPS}\nopenhighway_closer_straps {{{}}}\n{DEFAULT_GRID}",
            names.join(" ")
        )
    } else {
        return Ok(None);
    };
    // Without the prefix, it would be a file in the project root.
    config.insert("PDN_CFG".into(), json!(format!("dir::{PDN_MACROS_TCL}")));
    Ok(Some(format!(
        "# Generated by OpenHIGHWAY \u{2014} change it in the floorplan editor\n\
         # The power grid of LibreLane, and grids that connect it to macros. PDN_CFG in the additional\n\
         # settings replaces it.\n\
         {grid}"
    )))
}

/// Settings for the grid of a block that leaves the highest straps to the chip around it.
const MULTILAYER: [&str; 2] = ["PDN_MULTILAYER", "FP_PDN_MULTILAYER"];

/// Leaves the highest layer of the power grid to the chip around the design, unless `extra` has settings of its
/// own for that. They win.
pub(crate) fn add_macro_block(
    pdk: &str,
    extra: &Map<String, Value>,
    config: &mut Map<String, Value>,
) -> Result<()> {
    let layers = strap_layers(pdk).ok_or_else(|| {
        CoreError::Config(format!(
            "'{BUILD_AS_MACRO}' does not know the power grid of '{pdk}'. Turn it off, and set 'RT_MAX_LAYER' and 'PDN_MULTILAYER' instead"
        ))
    })?;
    if !MULTILAYER.iter().any(|name| extra.contains_key(*name)) {
        config.insert(MULTILAYER[0].into(), json!(false));
    }
    if !config.contains_key("RT_MAX_LAYER") {
        config.insert("RT_MAX_LAYER".into(), json!(layers.below));
    }
    Ok(())
}

/// The highest layer of the power grid of a PDK, and the settings that keep a design below it.
pub(crate) fn top_straps(project: &ProjectManifest) -> Option<TopStraps> {
    let layer = strap_layers(&project.pdk)?.top;
    let settings = match is_built_as_macro(project) {
        false => "with \"Build as Hard Macro\" enabled in the Flow Config".into(),
        true => format!(
            "without the settings that replace those of \"Build as Hard Macro\", such as RT_MAX_LAYER and PDN_MULTILAYER, and without macros that need the straps on {layer}"
        ),
    };
    Some(TopStraps { layer, settings })
}

/// Straps between the pins of macros and those of the cells. None if LibreLane can connect the macros of
/// a PDK by itself, as those of sky130 with pins on met4: it only connects the two layers with straps.
fn helpers(pdk: &str) -> Option<&'static str> {
    match pdk {
        // Pins on Metal3.
        pdk if pdk.starts_with("gf180mcu") => Some("{}"),
        // Pins on Metal4, below TopMetal1, and in the direction of it.
        pdk if pdk.starts_with("ihp-") => Some("{Metal5 2.0 15.0}"),
        _ => None,
    }
}

/// Names of the supply nets, which are those of the pins of the cells.
fn default_nets(pdk: &str, std_cell_library: Option<&str>) -> [&'static str; 2] {
    match pdk {
        _ if std_cell_library.is_some_and(|name| name.starts_with("sky130_osu_")) => ["vdd", "gnd"],
        pdk if pdk.starts_with("sky130") || pdk.starts_with("ihp-") => ["VPWR", "VGND"],
        _ => ["VDD", "VSS"],
    }
}

/// The net in the first one of the settings that is set. Macros get the first one of several nets.
fn configured_net<'a>(extra: &'a Map<String, Value>, settings: [&str; 2]) -> Option<&'a str> {
    let net = |setting: &str| {
        let value = match extra.get(setting)? {
            Value::Array(nets) => nets.first()?,
            value => value,
        };
        let net = value.as_str()?.split_whitespace().next()?;
        is_identifier(net).then_some(net)
    };
    settings.into_iter().find_map(net)
}

/// Regular expression for the name of an instance in the database of OpenROAD, which has backslashes
/// before brackets. The levels are separated by dots there, or by slashes if synthesis kept them.
fn pattern(instance: &str) -> String {
    let mut pattern = String::new();
    for c in instance.chars() {
        match c {
            '[' | ']' => pattern.extend(["\\\\?\\", &c.to_string()]),
            '.' | '/' => pattern += "[./]",
            _ => pattern.push(c),
        }
    }
    pattern
}
