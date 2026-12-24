# Finds Magic and the PDK, and prepares scripts that read the layout. Variables:
#
# ANALOG_LAYOUT    A `.gds` or `.mag` file.
# ANALOG_CELL      Name of the circuit. It is that of a cell in a `.gds` file. A `.mag` file is one cell,
#                  whatever its name is.
# ANALOG_PORTS     Names of the ports that the circuit is supposed to have, as far as they are known.
# ANALOG_PDKS      Names that the PDK can have in open_pdks, the best one first.
# ANALOG_PDK_ROOT  Where it is, if that is configured.
# ANALOG_DIR       Where results go.

# Ends because of something that the user has to change.
fail() {
  say "problem:$1"
  exit 95
}

has magic || exit 93
find_pdk "$ANALOG_PDK_ROOT" $ANALOG_PDKS || exit 94
say "pdk:$PDK"

workspace=$PWD
ANALOG_NAME=$ANALOG_LAYOUT; ANALOG_LAYOUT=$workspace/$ANALOG_LAYOUT; export ANALOG_NAME ANALOG_LAYOUT
[ -f "$ANALOG_LAYOUT" ] || fail "the layout '$ANALOG_NAME' does not exist"
results=$(writable_dir "$workspace/$ANALOG_DIR") || exit 1

# Copies a result to the workspace, and tells where it is. Arguments: the file, and its new name.
publish() {
  cp -f -- "$1" "$results/$2" || exit 1
  say "$1:${results#"$workspace"/}/$2"
}

enter_scratch

cat > start.tcl <<'END'
crashbackups stop
catch {locking disable}
drc off
proc give_up {text} {
  set file [open problem w]
  puts $file $text
  close $file
  quit -noprompt
}
END

cat > cells.tcl <<'END'
source start.tcl
gds read $::env(ANALOG_LAYOUT)
# KLayout adds a cell of its own.
proc real {names} {
  return [lsearch -all -inline -not -regexp $names {^\(UNNAMED\)$|^\$\$\$}]
}
set cells [real [cellname list allcells]]
set tops [real [cellname list topcells]]
if {[llength $cells] == 0} {
  give_up "the layout '$::env(ANALOG_NAME)' has no cells. Is it a GDSII file?"
} elseif {$::env(ANALOG_CELL) ni $cells} {
  set shown [join [lrange $tops 0 9] ", "]
  give_up "the layout '$::env(ANALOG_NAME)' has no cell '$::env(ANALOG_CELL)'. Its top cells are: $shown"
} else {
  set file [open cells w]
  foreach name $cells {
    if {$name ne $::env(ANALOG_CELL)} {
      # They are patterns.
      puts $file [string map {\\ \\\\ * \\* ? \\? [ \\[ ] \\]} $name]
    }
  }
  close $file
  load $::env(ANALOG_CELL)
  set file [open boundary w]
  foreach value [property FIXED_BBOX] {
    puts -nonewline $file [format "%.4fum " [expr {$value * [cif scale out]}]]
  }
  close $file
  quit -noprompt
}
END

cat > layout.tcl <<'END'
source start.tcl
set cell $::env(ANALOG_CELL)
set path $::env(ANALOG_LAYOUT)
set is_mag [string equal [file extension $path] .mag]
if {$is_mag} {
  addpath [file dirname $path]
  load [file rootname $path]
  set loaded [file rootname [file tail $path]]
} else {
  # A well and its contacts are often in different cells. Magic would look at each cell on its own,
  # and take the contacts of a well for those of the substrate.
  set file [open cells]
  while {[gets $file name] >= 0} { gds flatglob $name }
  close $file
  gds read $path
  load $cell
  set loaded $cell
  # Those of other cells replaced it.
  property FIXED_BBOX ""
  set file [open boundary]
  set boundary [read $file]
  close $file
  if {$boundary ne ""} { eval property FIXED_BBOX $boundary }
}
select top cell
expand

set missing {}
foreach name [cellname list allcells] {
  if {![catch {cellname flags $name} flags] && "not-found" in $flags} { lappend missing $name }
}
if {[llength $missing] > 0} {
  set shown [join [lrange $missing 0 9] ", "]
  give_up "the layout '$::env(ANALOG_NAME)' uses cells that were not found: $shown"
}
select top cell
if {[box values] eq "0 0 1 1"} { give_up "the layout '$::env(ANALOG_NAME)' is empty" }

# Labels that are not on a pin layer are no ports yet.
proc make_ports {} {
  set labels [findlabel -glob *]
  foreach name [split $::env(ANALOG_PORTS)] {
    set label [lsearch -exact -nocase -inline $labels $name]
    if {$label ne "" && ![port $label exists]} {
      findlabel $label
      port make
    }
  }
  if {[port last] < 1} {
    select top cell
    port makeall
  }
}

# Replaces the layout by one without cells. Those with the name of a device would confuse Netgen, and
# those with the name of another subcircuit whoever simulates the circuit.
proc flatten_layout {} {
  global flat
  flatten $flat
  load $flat
  select top cell
  make_ports
}
set flat openhighway_flat
END

# Gives the netlist of a flat layout the name of the circuit. Magic does not use a name again that
# another cell had.
name_circuit() {
  sed "s/^\(\.subckt\) openhighway_flat\( \|\$\)/\1 $ANALOG_CELL\2/" "$1"
}

# Runs a script that starts with `source layout.tcl`.
run_layout() {
  case $ANALOG_LAYOUT in
    *.mag) ;;
    *) run_magic cells.tcl > cells.log
      if [ -s problem ]; then fail "$(cat problem)"; fi
      if [ ! -f cells ]; then tail -n 5 cells.log; exit 96; fi ;;
  esac
  run_magic "$1"
  if [ -s problem ]; then fail "$(cat problem)"; fi
}
