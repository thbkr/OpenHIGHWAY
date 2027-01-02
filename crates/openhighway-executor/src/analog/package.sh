# Writes the abstract view of a layout as LEF, and a `.mag` layout as GDSII. More variables:
#
# ANALOG_HIDE  Not empty if everything but the pins is to be covered by obstructions.

ANALOG_OPTIONS=${ANALOG_HIDE:+-hide}; export ANALOG_OPTIONS
cat > package.tcl <<'END'
source layout.tcl
if {$loaded ne $cell} { cellname rename $loaded $cell }
make_ports
select top cell
proc write_lef {} {
  eval lef write lef.lef $::env(ANALOG_OPTIONS)
  set file [open lef.lef]
  set text [read $file]
  close $file
  if {![regexp {\n\s*ORIGIN\s+(\S+)\s+(\S+)\s*;} $text all x y]} { return {0 0} }
  return [list $x $y]
}
# Tools do not agree on what it means if the corner is not at (0, 0). They place the layout of the
# macro somewhere else than its pins.
set origin [write_lef]
lassign $origin x y
if {$x != 0 || $y != 0} {
  move origin [expr {-$x}]um [expr {-$y}]um
  write_lef
}
set file [open origin w]
puts $file $origin
close $file
if {$is_mag} { gds write gds.gds }
quit -noprompt
END
say "step:Writing the abstract view with Magic ($PDK)..."
run_layout package.tcl
[ -s lef.lef ] && [ -s origin ] || exit 96
say "origin:$(cat origin)"
mv lef.lef lef
publish lef "$ANALOG_CELL.lef"
if [ -s gds.gds ]; then
  mv gds.gds gds
  publish gds "$ANALOG_CELL.gds"
fi
exit 0
