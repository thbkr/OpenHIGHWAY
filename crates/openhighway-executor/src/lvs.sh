# Extracts the devices of a layout with Magic, and compares them to a netlist with Netgen. Variables:
#
# LVS_TOP      Name of the design in both files.
# LVS_GDS, LVS_NETLIST  The files to compare.
# LVS_PDK      Name of the PDK in open_pdks.
# LVS_LEFS     LEF files of the macros. Those, and the memories and I/O cells of the PDK, are black boxes:
#              only what is connected to their pins is compared.
# LVS_REPORT   Where the report goes. It is the only file that is written to the workspace.

netgen=
for name in netgen-lvs netgen; do
  if has "$name"; then netgen=$name; break; fi
done
if [ -z "$netgen" ] || ! has magic; then exit 93; fi

if ! find_pdk "" "$LVS_PDK"; then exit 94; fi

root=$PWD
for name in LVS_GDS LVS_NETLIST; do
  eval "path=\$$name"
  case $path in /*) ;; *) eval "$name=\$root/\$path" ;; esac
done
export LVS_GDS LVS_NETLIST

enter_scratch

# The macros in the netlist, as their LEF files describe them. The first description counts.
for lef in $LVS_LEFS "$PDKPATH"/libs.ref/*sram*/lef/*.lef "$PDKPATH"/libs.ref/*_io/lef/*.lef; do
  case $lef in /*) ;; *) lef=$root/$lef ;; esac
  if [ -f "$lef" ]; then echo "$lef"; fi
done > lefs
awk '
  FILENAME == ARGV[1] { if (NF > 1) used[$1]; next }
  $1 == "MACRO" && ($2 in used) { macro = $2; delete used[macro]; print macro > "macros" }
  macro != "" { print }
  $1 == "END" && $2 == macro { macro = "" }' "$LVS_NETLIST" $(cat lefs) /dev/null > macros.lef
touch macros
if [ -s macros ]; then say "macros:$(head -n 5 macros | tr '\n' ' ')"; fi
# The same for Netgen, which takes the first bit of a bus in the netlist for the first one here. Magic
# leaves out the exclamation mark of global nets.
awk '
  $1 == "MACRO" { macro = $2 }
  $1 == "PIN" { pin = $2; sub(/!$/, "", pin); at = match(pin, /\[[0-9]+\]$/)
    print macro, at ? substr(pin, 1, at - 1) : pin, at ? substr(pin, at + 1, RLENGTH - 2) : "-" }' macros.lef |
  sort -k 1,1 -k 2,2 -k 3,3nr |
  awk '
    $1 != macro { if (macro != "") print ".ends"; macro = $1; print ".subckt " macro }
    { print "+ " $2 ($3 == "-" ? "" : "[" $3 "]") }
    BEGIN { print "* Macros" }
    END { if (macro != "") print ".ends" }' > macros.spice
sed 's/[.]\\\([^ ]*\)! *(/.\1 (/g' "$LVS_NETLIST" > global.v
# Netgen flattens cells without content if one of the netlists has more of them, so nobody would notice a
# macro that is missing, unless it is told that they are black boxes. Those without pins are not connected
# to anything, and Magic leaves them out.
awk 'tolower($1) == ".subckt" && NF == 2 { cell = $2 } $1 == "+" && cell != "" { print cell; cell = "" }' \
  macros.spice > black_boxes

# Transistors of the other cells. Prints each file that defines one that no other did.
awk '
  FILENAME == ARGV[1] { is_macro[$1]; next }
  FILENAME == ARGV[2] { if (NF > 1 && !($1 in is_macro)) used[$1]; next }
  FNR == 1 { is_printed = 0 }
  tolower($1) == ".subckt" && ($2 in used) {
    delete used[$2]
    if (!is_printed) { print FILENAME; is_printed = 1 }
  }' macros "$LVS_NETLIST" "$PDKPATH"/libs.ref/*/spice/*.spice > libraries
if [ ! -s libraries ] && [ ! -s macros ]; then
  say "cell:$(awk '/^[ \t]*[A-Za-z_][A-Za-z0-9_$]*[ \t]+[^ \t]+[ \t]*\([ \t]*(\.|$)/ && $1 != "module" { print $1; exit }' "$LVS_NETLIST")"
  exit 95
fi

# The netlist of ORFS does not say what the wells of some cells are connected to, since their LEF has
# no pins for them. In the layout, they are connected to the supply.
awk '
  tolower($1) == ".subckt" { cell = $2 }
  tolower($1) == ".subckt" || $1 == "+" {
    for (i = 2; i <= NF; i++) if ($i == "VNW" || $i == "VPW") print cell
  }' $(cat libraries) /dev/null | sort -u > cells_with_wells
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
    printf "%s%s", sep, $0; sep = ";" }' cells_with_wells RS=';' global.v > netlist.v

cat > extract.tcl <<'END'
drc off
gds rescale false
gds readonly true
# The layout of the macros is not read if there are cells of their names.
if {[file size macros.lef]} { lef read macros.lef; gds noduplicates true }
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
say "step:Extracting layout with Magic ($LVS_PDK)..."
run_magic extract.tcl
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
set source [readnet spice macros.spice]
foreach library [split [string trim [read $libraries]] "\n"] { readnet spice $library $source }
readnet verilog netlist.v $source
lvs "$layout $::env(LVS_TOP)" "$source $::env(LVS_TOP)" setup.tcl report
END
# The setup of the PDK goes through the cells of both netlists, which it can only do while they are compared.
cat > setup.tcl <<'END'
set boxes [open black_boxes]
foreach cell [split [string trim [read $boxes]] "\n"] {
  foreach side {-circuit1 -circuit2} {
    if {[lsearch [cells list -all $side] $cell] >= 0} { model "$side $cell" blackbox }
  }
}
close $boxes
source $::env(PDKPATH)/libs.tech/netgen/$::env(PDK)_setup.tcl
END
say "step:Comparing layout vs schematic with Netgen..."
run "$netgen" -batch source compare.tcl
if ! grep -q 'Final result' report 2>/dev/null; then exit 97; fi

cd "$root" && dir=$(writable_dir "$(dirname "$LVS_REPORT")") || exit 1
report=$dir/$(basename "$LVS_REPORT")
rm -f -- "$report" && cp -- "$scratch/report" "$report" || exit 1
say "report:$report"
exit 0
