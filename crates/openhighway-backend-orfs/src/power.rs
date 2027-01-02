//! The power grid for designs with macros, in place of the one of the platform.

use openhighway_backend_common::{FIND_INSTANCES, GridStyle, MACRO_GRID, MacroPower, macro_grids};
use openhighway_core::ProjectManifest;
use openhighway_executor::TopStraps;
use openhighway_workspace::{StrapLayers, is_built_as_macro, strap_layers};

pub(crate) const PDN_MACROS_TCL: &str = "pdn_macros.tcl";
/// The power grid of a block without macros that becomes one itself.
pub(crate) const PDN_MACRO_BLOCK_TCL: &str = "pdn_macro_block.tcl";

/// Finds the supply nets.
///
/// All platforms of ORFS call the nets `VDD` and `VSS`, those for sky130 as well, whose cells have pins
/// named `VPWR` and `VGND`. Connecting a macro to a net of another name would leave it without power.
const FIND_NET: &str = r#"
proc openhighway_net {use names} {
  foreach name $names {
    set net [[ord::get_db_block] findNet $name]
    if {$net ne "NULL" && [$net getSigType] eq $use} { return $name }
  }
  return [lindex $names end]
}
"#;

/// Finds the power grid that the platform would use.
const FIND_PLATFORM: &str = r#"
# The default of PDN_TCL in the configuration of the platform
proc openhighway_platform_grid {} {
  set path $::env(PLATFORM_DIR)/config.mk
  set file [open $path]
  set text [read $file]
  close $file
  foreach {line script} [regexp -all -inline -line {^\s*export\s+PDN_TCL\s*[?:]?=\s*(\S+)} $text] {
    while {[regexp {\$[({](\w+)[)}]} $script reference name] && [info exists ::env($name)]} {
      set script [string map [list $reference $::env($name)] $script]
    }
    if {[file exists $script]} { return $script }
  }
  error "$path does not tell the power grid of the platform. Set PDN_TCL in the additional variables."
}
"#;

/// Uses the power grid of a platform for a block in a larger chip. The commands of the grid are replaced meanwhile,
/// so that it stays the same otherwise, whatever the platform changes about it.
const BLOCK_GRID: &str = r#"
# Runs a command of the power grid unless it is about the given layer
proc openhighway_below {top pins command args} {
  foreach option {-layer -layers} {
    set at [lsearch -exact $args $option]
    if {$at >= 0 && $top in [lindex $args [expr {$at + 1}]]} { return }
  }
  if {$command eq "define_pdn_grid" && "-macro" ni $args} {
    set ::openhighway_core_grid [lindex $args [expr {[lsearch -exact $args -name] + 1}]]
  }
  set at [lsearch -exact $args -pins]
  if {$at >= 0} { lset args [expr {$at + 1}] $pins }
  if {$command eq "add_pdn_ring"} { set ::openhighway_has_ring 1 }
  set at [lsearch -exact $args -extend_to_core_ring]
  if {$at >= 0 && !$::openhighway_has_ring} { set args [lreplace $args $at $at] }
  ::openhighway_$command {*}$args
}

# Makes the grid of a script without anything on the given layer, and with its pins on another one
proc openhighway_block_grid {script top pins} {
  set commands {define_pdn_grid add_pdn_ring add_pdn_stripe add_pdn_connect}
  set ::openhighway_has_ring 0
  foreach command $commands {
    rename ::$command ::openhighway_$command
    interp alias {} ::$command {} ::openhighway_below $top $pins $command
  }
  set failed [catch {uplevel #0 [list source $script]} message options]
  foreach command $commands {
    interp alias {} ::$command {}
    rename ::openhighway_$command ::$command
  }
  if {$failed} { return -options $options $message }
}
"#;

/// The straps of nangate45 go from metal4 to metal7. A block has wires on both layers in between, so that a chip
/// could not get down to its pins on metal4 (`PDN-0006`). These lead them up.
const NANGATE45_RISERS: &str = "\
foreach {lower layer} {metal4 metal5 metal5 metal6} {
  add_pdn_stripe -grid $openhighway_core_grid -layer $layer -width 0.93 -pitch 20.0 -offset 2
  add_pdn_connect -grid $openhighway_core_grid -layers [list $lower $layer]
}
";

/// Otherwise, a macro without power would only be noticed at the end of the flow (`PSM-0069`), or not
/// at all. The stage fails then, but not if cells have no power yet.
const CHECK: &str = r#"
# The macros among the instances that a report says have no power
proc openhighway_without_power {report macros} {
  if {![file exists $report]} { return }
  set file [open $report]
  set text [read $file]
  close $file
  set found {}
  foreach {line name} [regexp -all -inline -line {srcs:.*\minst:(\S+)} $text] {
    set instance [[ord::get_db_block] findInst $name]
    if {$instance ne "NULL" && [[$instance getMaster] getName] in $macros && $name ni $found} {
      lappend found $name
    }
  }
  return $found
}

# Runs after the grid was made
proc openhighway_check {power_net ground_net macros hint command code args} {
  if {$code} { return }
  set report $::env(RESULTS_DIR)/openhighway_power.rpt
  set missing {}
  foreach net [list $power_net $ground_net] {
    file delete $report
    # Older versions cannot write a report.
    if {[catch {check_power_grid -net $net -floorplanning -error_file $report} message] && [string match *PSM-* $message]} {
      puts "\[WARNING\] The power grid does not reach everything on $net. The messages above tell what has no power."
      foreach name [openhighway_without_power $report $macros] {
        if {$name ni $missing} { lappend missing $name }
      }
    }
  }
  file delete $report
  if {$missing ne ""} {
    error "\[ERROR\] The power grid does not reach the macros [join $missing {, }]. Turn them by 90 degrees if their supply pins run along the straps above, or move them, so that the straps cross the pins.$hint"
  }
}
trace add execution pdngen leave [list openhighway_check $power_net $ground_net $powered_macros $hint]
"#;

/// None for platforms that are not known. Their own grids for macros are used then. A block that becomes a macro
/// itself has no straps on the highest layer.
fn style(platform: &str, is_block: bool) -> Option<GridStyle> {
    let [straps, lower_straps, helpers, halo] = match platform {
        "sky130hd" | "sky130hs" => ["{met4 met5}", "{met4}", "{}", "{2.0 2.0 2.0 2.0}"],
        // See NANGATE45_RISERS, which take the place of the helpers.
        "nangate45" if is_block => ["", "{metal4 metal5 metal6}", "{}", "{2.0 2.0 2.0 2.0}"],
        "nangate45" => [
            "{metal4 metal7}",
            "",
            "{metal5 0.93 10.0 metal6 0.93 10.0}",
            "{2.0 2.0 2.0 2.0}",
        ],
        "gf180" => ["{Metal4 Metal5}", "{Metal4}", "{}", "{2.0 2.0 2.0 2.0}"],
        "ihp-sg13g2" => [
            "{TopMetal1 TopMetal2}",
            "{TopMetal1}",
            "{Metal5 2.0 15.0}",
            "{2.0 2.0 2.0 2.0}",
        ],
        // The rows end 2 um before a macro. Their rails must not be in the halo.
        "asap7" => ["{M5 M6}", "{M5}", "{}", "{1.9 1.9 1.9 1.9}"],
        _ => return None,
    };
    Some(GridStyle {
        straps: if is_block { lower_straps } else { straps },
        helpers,
        halo,
    })
}

/// The highest layer of the power grid of a platform, and the settings that keep a design below it.
pub(crate) fn top_straps(project: &ProjectManifest) -> Option<TopStraps> {
    let StrapLayers { top, .. } = strap_layers(&project.pdk)?;
    let settings = match is_built_as_macro(project) {
        false => "with \"Build as Hard Macro\" enabled in the Flow Config".into(),
        true => format!(
            "without the settings that replace those of \"Build as Hard Macro\", such as MAX_ROUTING_LAYER and PDN_TCL, and without macros that need the straps on {top}"
        ),
    };
    Some(TopStraps {
        layer: top,
        settings,
    })
}

/// Goes with [`FIND_PLATFORM`] and [`BLOCK_GRID`].
fn block_grid(platform: &str, StrapLayers { top, below }: StrapLayers) -> String {
    let (pins, risers) = match platform {
        "nangate45" => ("{metal4 metal6}", NANGATE45_RISERS),
        _ => (below, ""),
    };
    format!("openhighway_block_grid [openhighway_platform_grid] {top} {pins}\n{risers}")
}

/// Leaves the highest straps of the platform to the chip around the design.
pub(crate) fn macro_block(platform: &str, layers: StrapLayers) -> String {
    let StrapLayers { top, below } = layers;
    format!(
        "# Generated by OpenHIGHWAY \u{2014} from \"Build as Hard Macro\" in the project settings\n\
         # The power grid of the platform without the straps on {top}, which are those of the chip around this\n\
         # block. They meet its pins on {below}. PDN_TCL in the additional variables replaces it.\n\
         {FIND_PLATFORM}{BLOCK_GRID}\n{}",
        block_grid(platform, layers)
    )
}

/// Connects the macros, and adds grids for them to that of the platform.
///
/// The connections come first: the platform refers to its own grid for macros, which does not exist if
/// no macro is connected (`PDN-0217`). With `block`, the design becomes a macro itself, and leaves the highest
/// straps to the chip.
pub(crate) fn power_grid(
    platform: &str,
    macros: &[MacroPower],
    block: Option<StrapLayers>,
) -> String {
    let mut script = format!(
        "# Generated by OpenHIGHWAY \u{2014} change it in the floorplan editor\n\
         # Connects macros to the power grid of the platform. PDN_TCL in the additional variables replaces it.\n\
         {FIND_INSTANCES}{FIND_NET}{FIND_PLATFORM}\n\
         set power_net [openhighway_net POWER {{VPWR VDD}}]\n\
         set ground_net [openhighway_net GROUND {{VGND VSS}}]\n"
    );
    for MacroPower {
        reference,
        power_pins,
        ground_pin,
        ..
    } in macros
    {
        // Special characters in names would be a part of the pattern.
        script += &format!(
            "foreach instance [openhighway_instances {{{}}}] {{\n  \
               set pattern ^[regsub -all {{\\W}} [$instance getName] {{\\\\&}}]\\$\n",
            reference.name
        );
        for pin in power_pins {
            script += &format!(
                "  add_global_connection -net $power_net -inst_pattern $pattern -pin_pattern {{^{pin}$}} -power\n"
            );
        }
        script += &format!(
            "  add_global_connection -net $ground_net -inst_pattern $pattern -pin_pattern {{^{ground_pin}$}} -ground\n}}\n"
        );
    }
    script += "global_connect\n\n";
    let mut hint = String::new();
    if let Some(layers) = block {
        script += &format!("{BLOCK_GRID}\n{}", block_grid(platform, layers));
        hint = format!(
            " This block leaves the straps on {} to the chip around it, so its own macros need supply pins below {}.",
            layers.top, layers.below
        );
    } else {
        script += "source [openhighway_platform_grid]\n";
    }
    if let Some(style) = style(platform, block.is_some()) {
        script += &format!("{MACRO_GRID}\n{}", macro_grids(macros, &style));
    }
    let names: Vec<&str> = macros.iter().map(|m| m.reference.name.as_str()).collect();
    let names = names.join(" ");
    script + &format!("\nset powered_macros {{{names}}}\nset hint {{{hint}}}\n") + CHECK
}
