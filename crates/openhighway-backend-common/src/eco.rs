//! Commands of the user that change the result of a stage before the next one takes it.

/// For the scripts of the backends, which open the result: `openhighway::change file stage legalize` runs the
/// commands in `file`. `stage` is that of the result (synth, floorplan, place, cts or route), and `legalize` is the
/// command of the flow that moves cells to legal places.
pub const ECO_PROCS: &str = r#"
namespace eval openhighway {
  # What later stages depend on: the cells and their places.
  proc cells {} {
    set cells {}
    foreach cell [[ord::get_db_block] getInsts] {
      lappend cells [list [$cell getName] [[$cell getMaster] getName] [$cell getLocation]]
    }
    return [lsort $cells]
  }
  proc is_legal {} { return [expr {![catch {check_placement}]}] }
  proc fail {text} {
    puts "\[ERROR\] $text"
    exit 1
  }
  proc change {file stage legalize} {
    set before [cells]
    if {$stage eq "route"} { set was_legal [is_legal] }
    puts "Running the ECO commands"
    if {[catch {uplevel #0 [list source $file]} message]} {
      puts $::errorInfo
      if {[string match *EST-0104* $message]} {
        append message ". Commands that change cells need an estimate_parasitics after them before others can use the timing"
      }
      fail "The ECO commands failed: $message"
    }
    if {$before eq [cells]} { return }
    # The clock tree synthesis, which follows the placement, does so by itself.
    if {$stage eq "cts"} {
      puts "Moving the cells to legal places again"
      if {[catch {uplevel #0 $legalize; check_placement -verbose} message]} {
        fail "There is no legal place for the cells after the ECO: $message"
      }
    } elseif {$stage eq "route"} {
      if {$was_legal && ![is_legal]} {
        fail "The ECO leaves cells that overlap or that are off the grid, and nothing moves cells after routing. Start from 'route' instead"
      }
      puts "\[WARNING\] The ECO has changed cells after routing, but the wires stay as they are. Unless the new cells have their pins at the same places, start from 'route' instead"
    }
  }
}
"#;
