//! Tcl for OpenROAD that connects macros to the straps of a power grid.

use openhighway_viz_core::MacroPower;

/// What the power grid of a platform looks like above its cells. All of it are words of Tcl.
pub struct GridStyle {
    /// Layers of the straps, the lowest one first.
    pub straps: &'static str,
    /// Layer, width and distance in µm of straps that are only made over macros: for pins that run in
    /// the direction of the straps above them, or that are too short to meet one.
    pub helpers: &'static str,
    /// Space around macros without straps of the cells, in µm.
    pub halo: &'static str,
}

/// Finds the instances of a macro.
pub const FIND_INSTANCES: &str = r#"
proc openhighway_instances {macro} {
  set found {}
  foreach instance [[ord::get_db_block] getInsts] {
    if {[[$instance getMaster] getName] eq $macro} { lappend found $instance }
  }
  return $found
}
"#;

/// Defines a power grid for the instances of a macro. Needs [`FIND_INSTANCES`].
///
/// Which layers have to be connected follows from the shapes of its pins. If they are at the edges, as
/// those of the memories of GF180, the macro gets straps of its own above them. OpenROAD would otherwise
/// extend the pins to the next strap beside the macro, and through the vias of other nets on the way.
pub const MACRO_GRID: &str = r#"
# Shapes of the given pins relative to the lower-left corner, by routing level
proc openhighway_shapes {master pins} {
  set shapes {}
  set outline [$master getPlacementBoundary]
  set corner [list [$outline xMin] [$outline yMin]]
  foreach name $pins {
    set pin [$master findMTerm $name]
    if {$pin eq "NULL"} { continue }
    foreach port [$pin getMPins] {
      foreach box [$port getGeometry] {
        set layer [$box getTechLayer]
        if {$layer eq "NULL" || [$layer getRoutingLevel] == 0} { continue }
        set sides {}
        foreach side {xMin yMin xMax yMax} offset [concat $corner $corner] {
          lappend sides [expr {[$box $side] - $offset}]
        }
        dict lappend shapes [$layer getRoutingLevel] $sides
      }
    }
  }
  return $shapes
}

# The direction in which most of the shapes are long, or nothing
proc openhighway_direction {shapes turned} {
  set wide 0
  set tall 0
  foreach shape $shapes {
    lassign $shape x0 y0 x1 y1
    set excess [expr {($x1 - $x0) - ($y1 - $y0)}]
    if {$excess > 0} { incr wide $excess } else { incr tall [expr {-$excess}] }
  }
  if {$turned} { lassign [list $wide $tall] tall wide }
  if {$wide > 2 * $tall} { return HORIZONTAL }
  if {$tall > 2 * $wide} { return VERTICAL }
  return ""
}

# How far the shapes at two opposite edges reach into the macro, or 0 if there are none
proc openhighway_depth {shapes axis size} {
  set depths {}
  foreach shape $shapes {
    set from [lindex $shape $axis]
    set to [lindex $shape [expr {$axis + 2}]]
    if {$from <= 0} { lappend depths $to }
    if {$to >= $size} { lappend depths [expr {$size - $from}] }
  }
  if {$depths eq ""} { return 0 }
  return [lindex [lsort -integer $depths] [expr {[llength $depths] / 2}]]
}

# Connects the pins of a macro to the straps above them
proc openhighway_macro_grid {macro power_pins ground_pins straps helpers halo} {
  set tech [ord::get_db_tech]
  set instances [openhighway_instances $macro]
  if {$instances eq ""} { return }
  set master [[lindex $instances 0] getMaster]
  set power [openhighway_shapes $master $power_pins]
  set ground [openhighway_shapes $master $ground_pins]
  # The highest layer with pins of both nets
  set level 0
  foreach candidate [dict keys $power] {
    if {$candidate > $level && [dict exists $ground $candidate]} { set level $candidate }
  }
  set above {}
  foreach name $straps {
    set layer [$tech findLayer $name]
    if {$level && $layer ne "NULL" && [$layer getRoutingLevel] > $level} { lappend above $layer }
  }
  if {$above eq ""} {
    puts "\[WARNING\] The macro $macro is not connected: its LEF has no pins $power_pins and $ground_pins below the straps on $straps."
    return
  }
  set strap [lindex $above 0]
  set along [$strap getDirection]
  foreach {name turned orientations} {
    upright 0 {R0 R180 MX MY}
    turned 1 {R90 R270 MXR90 MYR90}
  } {
    set count 0
    foreach instance $instances { incr count [expr {[$instance getOrient] in $orientations}] }
    if {!$count} { continue }
    set grid "${macro}_$name"
    define_pdn_grid -macro -name $grid -voltage_domains {CORE} -orient $orientations -halo $halo \
      -cells "^[string map {. {\.}} $macro]\$" -grid_over_boundary
    set direction [openhighway_direction [concat [dict get $power $level] [dict get $ground $level]] $turned]
    set stack [list [$tech findRoutingLayer $level]]
    foreach {helper width pitch} $helpers {
      set layer [$tech findLayer $helper]
      if {[$layer getRoutingLevel] <= $level || [$layer getDirection] eq $direction} { continue }
      add_pdn_stripe -grid $grid -layer $helper -width $width -pitch $pitch -offset $width
      lappend stack $layer
      set direction [$layer getDirection]
    }
    if {[llength $stack] == 1} {
      # A strap for each net along both edges, if the pins do not reach further into the macro
      set axis [expr {($along eq "VERTICAL") == $turned}]
      set size [expr {$axis ? [$master getHeight] : [$master getWidth]}]
      set depth [expr {min([openhighway_depth [dict get $power $level] $axis $size],
        [openhighway_depth [dict get $ground $level] $axis $size])}]
      set spacing [$strap getSpacing]
      set step [expr {2 * [$tech getManufacturingGrid]}]
      set width [expr {($depth - $spacing) / 2 / $step * $step}]
      if {$width >= [$strap getWidth] && $depth < $size / 4} {
        set um [lmap length [list $width $spacing [expr {$width / 2}] [expr {$size - 2 * $width - $spacing}]] {
          ord::dbu_to_microns $length
        }]
        lassign $um width spacing offset pitch
        add_pdn_stripe -grid $grid -layer [$strap getName] -starts_with GROUND -number_of_straps 2 \
          -width $width -spacing $spacing -offset $offset -pitch $pitch
      } elseif {$direction eq $along} {
        puts "\[WARNING\] The supply pins of the macro $macro run along the straps on [$strap getName], so they may not meet one. Turn the macro by 90 degrees if the power grid fails."
      }
    }
    foreach upper $above {
      lappend stack $upper
    }
    foreach lower [lrange $stack 0 end-1] upper [lrange $stack 1 end] {
      add_pdn_connect -grid $grid -layers [list [$lower getName] [$upper getName]]
    }
  }
}
"#;

/// Uses [`MACRO_GRID`] for all macros. That of the cells has to be defined before.
pub fn macro_grids(macros: &[MacroPower], style: &GridStyle) -> String {
    let GridStyle {
        straps,
        helpers,
        halo,
    } = style;
    let grid = |power: &MacroPower| {
        let (name, ground) = (&power.reference.name, power.ground_pin);
        let power = power.power_pins.join(" ");
        format!(
            "openhighway_macro_grid {{{name}}} {{{power}}} {{{ground}}} {straps} {helpers} {halo}\n"
        )
    };
    macros.iter().map(grid).collect()
}
