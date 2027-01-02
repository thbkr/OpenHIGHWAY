# Extracts a netlist with parasitics. More variables:
#
# ANALOG_CTHRESH  Smallest capacitance in fF.
# ANALOG_RTHRESH  Smallest resistance in ohms. Empty if there are to be no resistors.

cat > extract.tcl <<'END'
source layout.tcl
flatten_layout
set ohms $::env(ANALOG_RTHRESH)
set has_resistors [expr {$ohms ne ""}]
extract do local
extract unique
if {$has_resistors} {
  set milliohms [expr {round($ohms * 1000)}]
  # Nets below the threshold stay ideal, and smaller resistors are merged. By default, Magic also leaves
  # out nets with a small delay, which are most of the supply.
  extresist threshold $milliohms
  extresist minres $milliohms
  extresist mindelay 0
  extract do resistance
}
extract all
ext2spice lvs
if {$has_resistors} {
  if {![file exists $flat.res.ext]} {
    # In older versions, this is a step of its own, and the unit is ohms.
    ext2sim labels on
    ext2sim
    extresist tolerance 10
    extresist threshold $ohms
    extresist
  }
  ext2spice extresist on
  ext2spice rthresh $ohms
}
ext2spice cthresh $::env(ANALOG_CTHRESH)
ext2spice -o flat.spice
quit -noprompt
END
say "step:Extracting devices and parasitics with Magic ($PDK)..."
run_layout extract.tcl
[ -s flat.spice ] && name_circuit flat.spice > netlist
grep -q '^[A-Za-z]' netlist 2>/dev/null || fail "Magic found no devices in the layout '$ANALOG_NAME'"
publish netlist "$ANALOG_CELL.extracted"
exit 0
