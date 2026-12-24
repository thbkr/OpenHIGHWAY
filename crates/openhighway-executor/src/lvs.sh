# Extracts the devices of a layout with Magic, and compares them to a netlist with Netgen. Variables:
#
# LVS_DIR      Directory for everything that is written.
# LVS_TOP      Name of the design in both files.
# LVS_GDS, LVS_NETLIST  The files to compare.
# LVS_PDK      Name of the PDK in open_pdks.
# LVS_REPORT   Where the report goes.

netgen=
for name in netgen-lvs netgen; do
  if has "$name"; then netgen=$name; break; fi
done
if [ -z "$netgen" ] || ! has magic; then exit 93; fi

found=
for root in "$PDK_ROOT" "${SCRIPT_TOOLS:-/usr}/share/pdk" /foss/pdks "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk; do
  if [ -n "$root" ] && [ -f "$root/$LVS_PDK/libs.tech/magic/$LVS_PDK.magicrc" ]; then found=$root; break; fi
done
if [ -z "$found" ]; then exit 94; fi
PDK_ROOT=$found; PDK=$LVS_PDK; PDKPATH=$PDK_ROOT/$PDK
export PDK_ROOT PDK PDKPATH

root=$PWD
for name in LVS_GDS LVS_NETLIST LVS_REPORT; do
  eval "path=\$$name"
  case $path in /*) ;; *) eval "$name=\$root/\$path" ;; esac
done
export LVS_GDS LVS_NETLIST LVS_REPORT
rm -rf -- "${LVS_DIR:?}/extract" "$LVS_REPORT"
mkdir -p -- "$LVS_DIR/extract" && cd "$LVS_DIR/extract" || exit 1

# Transistors of the cells in the netlist. Prints each file that defines one that no other did.
awk '
  FILENAME == ARGV[1] { if (NF > 1) used[$1]; next }
  FNR == 1 { is_printed = 0 }
  tolower($1) == ".subckt" && ($2 in used) {
    delete used[$2]
    if (!is_printed) { print FILENAME; is_printed = 1 }
  }' "$LVS_NETLIST" "$PDKPATH"/libs.ref/*/spice/*.spice > libraries
if [ ! -s libraries ]; then
  say "cell:$(awk '/^[ \t]*[A-Za-z_][A-Za-z0-9_$]*[ \t]+[^ \t]+[ \t]*\([ \t]*(\.|$)/ && $1 != "module" { print $1; exit }' "$LVS_NETLIST")"
  exit 95
fi

# The netlist of ORFS does not say what the wells of some cells are connected to, since their LEF has
# no pins for them. In the layout, they are connected to the supply.
awk '
  tolower($1) == ".subckt" { cell = $2 }
  tolower($1) == ".subckt" || $1 == "+" {
    for (i = 2; i <= NF; i++) if ($i == "VNW" || $i == "VPW") print cell
  }' $(cat libraries) | sort -u > cells_with_wells
awk '
  FILENAME == ARGV[1] { wells[$1]; next }
  function net(pin,   at) {
    if (!match($0, "[.]" pin "[ \t]*[(][^)]*[)]")) return ""
    at = substr($0, RSTART, RLENGTH); sub(/^[^(]*[(]/, "", at); sub(/[)]$/, "", at); return at
  }
  { if ($1 in wells && $0 !~ /[.]VNW/) {
      high = net("VDD"); low = net("VSS")
      if (high != "" && low != "") sub(/[(]/, "(.VNW(" high "), .VPW(" low "), ")
    }
    printf "%s%s", sep, $0; sep = ";" }' cells_with_wells RS=';' "$LVS_NETLIST" > netlist.v

cat > extract.tcl <<'END'
drc off
gds rescale false
gds readonly true
gds read $::env(LVS_GDS)
load $::env(LVS_TOP)
select top cell
extract no all
extract do local
extract unique
extract all
ext2spice lvs
ext2spice -o layout.spice
quit -noprompt
END
say "step:extract"
magic -dnull -noconsole -rcfile "$PDKPATH/libs.tech/magic/$PDK.magicrc" extract.tcl < /dev/null 2>&1
if ! grep -q -i '^[XM]' layout.spice 2>/dev/null; then exit 96; fi
# Labels of the top cell become its pins.
say "pins:$(awk -v top="$LVS_TOP" '
  is_top && $1 != "+" { exit }
  is_top { pins += NF - 1 }
  tolower($1) == ".subckt" && $2 == top { is_top = 1; pins = NF - 2 }
  END { print pins + 0 }' layout.spice)"

cat > compare.tcl <<'END'
set layout [readnet spice layout.spice]
set libraries [open libraries]
set source -1
foreach library [split [string trim [read $libraries]] "\n"] {
  if {$source < 0} { set source [readnet spice $library] } else { readnet spice $library $source }
}
readnet verilog netlist.v $source
set pdk $::env(PDK)
lvs "$layout $::env(LVS_TOP)" "$source $::env(LVS_TOP)" $::env(PDKPATH)/libs.tech/netgen/${pdk}_setup.tcl $::env(LVS_REPORT)
END
say "step:compare"
$netgen -batch source compare.tcl < /dev/null 2>&1
if ! grep -q 'Final result' "$LVS_REPORT" 2>/dev/null; then exit 97; fi
exit 0
