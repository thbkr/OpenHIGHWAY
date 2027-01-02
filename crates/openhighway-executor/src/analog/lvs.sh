# Compares the devices of a layout to a netlist with Netgen. More variables:
#
# ANALOG_REFERENCE      The netlist.
# ANALOG_LIBRARY_CELLS  Subcircuits that it uses but does not define: devices, or cells of the PDK.

netgen=
for name in netgen-lvs netgen; do
  if has "$name"; then netgen=$name; break; fi
done
[ -n "$netgen" ] || exit 93
ANALOG_REFERENCE=$workspace/$ANALOG_REFERENCE; export ANALOG_REFERENCE

cat > extract.tcl <<'END'
source layout.tcl
flatten_layout
extract no all
extract do local
# Nets that have the same label but are not connected are different ones.
extract unique
extract all
ext2spice lvs
ext2spice -o flat.spice
quit -noprompt
END
say "step:Extracting the devices of the layout with Magic ($PDK)..."
run_layout extract.tcl
[ -s flat.spice ] && name_circuit flat.spice > layout.spice
grep -q '^[A-Za-z]' layout.spice 2>/dev/null || fail "Magic found no devices in the layout '$ANALOG_NAME'"
# To tell why nothing matches.
say "ports:$(awk -v cell="$ANALOG_CELL" '
  is_header && $1 != "+" { exit }
  is_header { ports += NF - 1 }
  tolower($1) == ".subckt" && $2 == cell { is_header = 1; ports = NF - 2 }
  END { print ports + 0 }' layout.spice)"

# Each file that defines one of the cells. Devices are not to be replaced by their models.
awk -v names="$ANALOG_LIBRARY_CELLS" '
  BEGIN { count = split(tolower(names), list, " "); for (i = 1; i <= count; i++) used[list[i]] }
  FNR == 1 { is_done = FILENAME ~ "_pr/spice/[^/]*$" }
  !is_done && tolower($1) == ".subckt" && (tolower($2) in used) { print FILENAME; is_done = 1 }
  ' "$PDKPATH"/libs.ref/*/spice/*.spice > libraries 2>/dev/null

cat > setup.tcl <<'END'
source $::env(PDKPATH)/libs.tech/netgen/$::env(PDK)_setup.tcl
# Symbols of IHP have it for Monte Carlo analyses. Layouts do not.
foreach circuit {-circuit1 -circuit2} {
  foreach name [cells list -all $circuit] { catch {property "$circuit $name" delete mm_ok} }
}
END
cat > compare.tcl <<'END'
set layout [readnet spice layout.spice]
set source [readnet spice $::env(ANALOG_REFERENCE)]
set libraries [open libraries]
while {[gets $libraries library] >= 0} { readnet spice $library $source }
lvs "$layout $::env(ANALOG_CELL)" "$source $::env(ANALOG_CELL)" setup.tcl report
END
say "step:Comparing layout vs schematic with Netgen..."
run "$netgen" -batch source compare.tcl
grep -q 'Final result' report 2>/dev/null || exit 96
publish report lvs.rpt
exit 0
