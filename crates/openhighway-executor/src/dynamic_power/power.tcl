# Goes after the commands that load a design. Compares its power with and without the activity of a simulation,
# and solves its power grid. Works in OpenROAD, and without the power grid in OpenSTA.
#
# The results go to files in $openhighway::dir, because the output of the tools is not always in order.

namespace eval openhighway {
  proc has {command} {
    expr {[llength [info commands ::$command]] > 0}
  }

  # Whether this version of the tool knows an option.
  proc accepts {command option} {
    set known ::sta::cmd_args($command)
    expr {[info exists $known] && [string first "$option " [set $known]] >= 0}
  }

  # A line of facts.txt has tabs between its words.
  proc fact {args} {
    variable facts
    set words [lmap word $args {string map [list "\t" " " "\n" " "] $word}]
    puts $facts [join $words "\t"]
  }

  proc read_activity {} {
    variable format
    variable activity
    variable scope
    variable window
    if {$format eq "saif"} {
      if {![has read_saif]} {
        fact unsupported
        return
      }
      read_saif -scope $scope $activity
      return
    }
    if {![has read_vcd]} {
      # Until 2024.
      if {![has read_power_activities]} {
        fact unsupported
        return
      }
      if {[llength $window]} { fact no_window }
      read_power_activities -scope $scope -vcd $activity
      return
    }
    set times {}
    if {[llength $window]} {
      if {[accepts read_vcd -begin_time] && [accepts read_vcd -end_time]} {
        set times [list -begin_time [lindex $window 0] -end_time [lindex $window 1]]
      } else {
        fact no_window
      }
    }
    read_vcd -scope $scope {*}$times $activity
  }

  # Finds the nets that deliver the power in a layout.
  proc find_supplies {} {
    variable kinds {}
    if {![has ord::get_db_block]} { return }
    set block [ord::get_db_block]
    foreach net [$block getNets] {
      set kind [$net getSigType]
      if {$kind eq "POWER" || $kind eq "GROUND"} {
        dict set kinds [$net getName] [list $kind [llength [$net getSWires]]]
      }
    }
  }

  # Counts the nets with a pin whose activity comes from the file.
  proc count_nets {} {
    variable kinds
    set total 0
    set annotated 0
    foreach net [get_nets *] {
      if {[dict exists $kinds [get_full_name $net]]} { continue }
      set pins [get_pins -of_objects $net]
      if {![llength $pins]} { continue }
      incr total
      # Some versions only tell it for the ports.
      foreach pin [concat $pins [get_ports -of_objects $net]] {
        if {[lindex [get_property $pin activity] 2] in {vcd saif}} {
          incr annotated
          break
        }
      }
    }
    fact nets $annotated $total
  }

  proc describe_layout {} {
    set block [ord::get_db_block]
    set dbu [expr {double([$block getDbUnitsPerMicron])}]
    set die [$block getDieArea]
    set corners [list [$die xMin] [$die yMin] [$die xMax] [$die yMax]]
    set height 0
    foreach row [$block getRows] {
      set row [[$row getSite] getHeight]
      if {!$height || $row < $height} { set height $row }
    }
    fact die {*}[lmap value $corners {expr {$value / $dbu}}] [expr {$height / $dbu}]
    # Nothing counts the power of a macro without a timing model.
    set seen {}
    foreach instance [$block getInsts] {
      set master [$instance getMaster]
      if {![$master isBlock] || [dict exists $seen [$master getName]]} { continue }
      dict set seen [$master getName] 1
      if {![llength [get_lib_cells -quiet */[$master getName]]]} { fact no_timing [$master getName] }
    }
  }

  # The voltage of a supply net if the settings of the design tell it. Otherwise, OpenROAD uses that of the
  # default operating conditions, which not all libraries have.
  proc voltage {net} {
    variable kinds
    variable voltages
    variable supply_voltage
    if {[dict exists $voltages $net]} { return [dict get $voltages $net] }
    if {$supply_voltage eq "" || [lindex [dict get $kinds $net] 0] eq "POWER"} { return $supply_voltage }
    return 0
  }

  # Solves the grid of every supply net, or only of the one that is wanted.
  proc solve_supplies {} {
    variable dir
    variable supply
    variable kinds
    variable voltages
    set nets {}
    dict for {net kind} $kinds {
      if {[lindex $kind 1] || [dict exists $voltages $net]} { lappend nets $net }
    }
    if {$supply ne ""} {
      if {$supply ni $nets} {
        fact no_supply $supply [join $nets ", "]
        return
      }
      set nets [list $supply]
    }
    if {![llength $nets]} {
      fact no_grid
      return
    }
    if {![has analyze_power_grid]} {
      fact no_solver
      return
    }
    set number 0
    foreach net $nets {
      set file $dir/voltages-[incr number].csv
      file delete $file
      if {[catch {
        set voltage [voltage $net]
        if {$voltage ne ""} { set_pdnsim_net_voltage -net $net -voltage $voltage }
        if {[accepts analyze_power_grid -voltage_file]} {
          analyze_power_grid -net $net -voltage_file $file
        } else {
          analyze_power_grid -net $net
        }
      } message]} {
        fact unsolved $net $message
      } else {
        fact solved $net [lindex [dict get $kinds $net] 0] $file
      }
    }
  }

  proc analyze {} {
    variable dir
    variable solve
    variable facts [open $dir/facts.txt w]
    fconfigure $facts -encoding utf-8
    find_supplies
    if {[has ord::get_db_block]} { describe_layout }
    report_power -digits 6 > $dir/static.rpt
    if {[catch {read_activity} message]} {
      fact unread $message
    } else {
      report_power -digits 6 > $dir/dynamic.rpt
      if {[catch {count_nets} message]} { fact uncounted $message }
      if {[has report_activity_annotation]} {
        catch {report_activity_annotation > $dir/annotation.rpt}
      }
      if {$solve} { solve_supplies }
    }
    fact done
    close $facts
  }
}

openhighway::analyze
