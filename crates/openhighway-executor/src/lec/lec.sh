# Proves with Yosys, and EQY if it is installed, that a netlist does the same as the RTL. Variables:
#
# LEC_TOP      Name of the design in both.
# LEC_NETLIST  The netlist.
# LEC_READ     Commands of Yosys that read the RTL.
# LEC_LIBS     Liberty files or empty modules of the macros, which are black boxes.
# LEC_PDKS     Names that the PDK may have.
# LEC_KINDS    Kinds of arithmetic that the synthesis may use, the most likely one first. The words in a
#              name, with _ between them, are: booth, tree, prefix. None of them is `plain`.
# LEC_SECONDS  The most seconds that the comparison with one kind of arithmetic may take.
# LEC_REPORT   Where the report goes. It is the only file that is written to the workspace.

yosys=$(find_yosys) || exit 93

root=$PWD
enter_scratch
# Yosys leaves files there if it is stopped.
TMPDIR=$scratch; export TMPDIR
# The RTL may read files with paths that are relative to the workspace.
cd "$root" || exit 1

# Runs commands of Yosys, which are the input. Arguments: a name for the log, and the most seconds that
# it may take, if there is a limit. If that is over, there is a file `stopped`.
yosys_run() {
  rm -f "$scratch/stopped"
  cat > "$scratch/$1.ys"
  "$yosys" -ql "$scratch/$1.log" "$scratch/$1.ys" < /dev/null > "$scratch/$1.out" 2>&1 &
  process=$!
  if [ -n "$2" ]; then stop_after "$2" "$process"; fi
  # Shells tell when a process was stopped.
  { wait "$process"; } 2>/dev/null
}
# Lists a process, and what it has started. The ABC of Yosys would go on without it.
family() {
  { ps -A -o pid= -o ppid= 2>/dev/null || sed 's/^\([0-9]*\) (.*) . \([0-9]*\) .*/\1 \2/' /proc/[0-9]*/stat 2>/dev/null; } |
    awk -v first="$1" '
      { parent[$1] = $2 }
      END {
        print first; family[first]
        do {
          is_new = 0
          for (p in parent) if (!(p in family) && parent[p] in family) { print p; family[p]; is_new = 1 }
        } while (is_new)
      }'
}
# Stops a process if it is still running after some seconds.
stop_after() {
  (
    seconds=0
    while [ "$seconds" -lt "$1" ]; do
      sleep 1
      kill -0 "$2" || exit
      seconds=$((seconds + 1))
    done
    : > "$scratch/stopped"
    kill $(family "$2")
  ) > /dev/null 2>&1 &
}
# What ended runs of Yosys: its errors, or the last thing that it said if it has crashed. Arguments: the
# names of their logs.
problem() {
  for log; do grep -h 'ERROR: \|: error: ' "$scratch/$log.out" "$scratch/$log.log" 2>/dev/null; done | head -n 5 > "$scratch/problem"
  if [ ! -s "$scratch/problem" ]; then
    for log; do
      echo "Yosys ended without an error message. The last line is: $(cat "$scratch/$log.log" "$scratch/$log.out" 2>/dev/null | grep . | tail -n 1)"
    done | tail -n 1 > "$scratch/problem"
  fi
  cat "$scratch/problem"
}
# Newer versions only write files that other programs can read if they are asked to.
write=write_rtlil
if "$yosys" -p 'help write_rtlil' 2>&1 | grep -q -e -readable; then write='write_rtlil -readable'; fi

# The clock is an enable: it is high in steps with an active edge. So the proofs notice if a register
# has another clock, or the other edge. Asynchronous resets do not wait for an edge, and latches pass
# their input on at once.
{
  # Arguments: type, ports, next state, output.
  ff() {
    printf 'module \\%s (%s, output Q);\n  wire q;\n' "$1" "$2"
    printf '  \\$_FF_ _TECHMAP_REPLACE_ (.D(%s), .Q(q));\n  assign Q = %s;\nendmodule\n' "$3" "$4"
  }
  ff '$_DFF_P_' 'input D, C' 'C ? D : Q' 'q'
  ff '$_DFFSR_PPP_' 'input C, S, R, D' "R ? 1'b0 : S ? 1'b1 : C ? D : Q" 'q'
  ff '$_DLATCH_P_' 'input E, D' 'Q' 'E ? D : q'
  ff '$_DLATCHSR_PPP_' 'input E, S, R, D' 'Q' "R ? 1'b0 : S ? 1'b1 : E ? D : q"
  for value in 0 1; do
    ff "\$_DFF_PP${value}_" 'input D, C, R' "R ? 1'b$value : C ? D : Q" 'q'
    ff "\$_DLATCH_PP${value}_" 'input E, R, D' 'Q' "R ? 1'b$value : E ? D : q"
  done
} > "$scratch/registers.v"
registers="splitnets -ports w:* a:lec_state %d
opt_clean
setattr -unset init w:*
dfflegalize -cell \$_DFF_P_ 01 -cell \$_DFF_PP?_ 01 -cell \$_DFFSR_PPP_ 01 -cell \$_DLATCH_P_ 01 -cell \$_DLATCH_PP?_ 01 -cell \$_DLATCHSR_PPP_ 01"
steps="techmap -map $scratch/registers.v
simplemap
opt_clean"
# Lists the registers of a design in NAME.flops, and in NAME.flops.0 and NAME.flops.1 those that an
# asynchronous reset sets to that value.
list_registers() {
  echo "select -write $scratch/$1.flops $1/t:\$_DFF* $1/t:\$_DLATCH* %u %co1:+[Q] w:* %i"
  for value in 0 1; do
    echo "select -write $scratch/$1.flops.$value $1/t:\$_DFF_PP${value}_ $1/t:\$_DLATCH_PP${value}_ %u %co1:+[Q] w:* %i"
  done
}
# Turns the RTL into gates. Undefined values must stay as they are, since any value is right for them.
# But registers go away if they are constant or the same as others, as in the synthesis.
again='opt_dff
opt_merge
opt -keepdc -fine'
gates="opt -keepdc -fine
$again
$again
memory -nomap
memory_map
opt -keepdc -undriven -fine
$again
tribuf -logic
techmap
opt -keepdc
$again
$registers"

macros=
for lib in $LEC_LIBS; do
  case $lib in
    *.v) read='read_verilog -lib -overwrite' ;;
    *) read='read_liberty -lib -ignore_miss_dir -ignore_miss_func -overwrite' ;;
  esac
  macros="$macros
$read $lib"
done

# Functions of the cells, from the Liberty files of the PDK. Each corner has the same.
liberty_files() {
  for name in $LEC_PDKS; do
    for dir in "$PDK_ROOT" "${SCRIPT_TOOLS:-/usr}/share/pdk" /foss/pdks "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk; do
      if [ -n "$dir" ] && [ -d "$dir/$name/libs.ref" ]; then ls "$dir/$name"/libs.ref/*/lib/*.lib "$dir/$name"/libs.ref/*/lib/*.lib.gz 2>/dev/null; break; fi
    done
    for dir in "$FLOW_HOME" "$SCRIPT_TOOLS/flow" "$SCRIPT_TOOLS" /OpenROAD-flow-scripts/flow; do
      if [ -n "$dir" ] && [ -d "$dir/platforms/$name" ]; then find "$dir/platforms/$name/" -name '*.lib' -o -name '*.lib.gz'; break; fi
    done
  done
}
# Copies the cells that are listed in the file `wanted` to one library, and removes them from the list.
# Cells that gate a clock have no function there, so they become modules in gating.v. Memories and other
# cells with buses have none that Yosys can read, and what I/O cells do with a pad is not logic, so each
# gets a library of black boxes, box.*.lib.
copy_cells() {
  : > "$scratch/cells"
  : > "$scratch/gating.v"
  rm -f "$scratch"/box.*.lib
  if grep -q -x OPENROAD_CLKGATE "$scratch/wanted"; then
    # ORFS gives this module a cell of the platform, but only if the macro is defined.
    case $LEC_READ in *-DOPENROAD_CLKGATE*) enable=lec_latch ;; *) enable="1'b1" ;; esac
    echo "module OPENROAD_CLKGATE (input CK, E, output GCK);
      reg lec_latch;
      always @* if (!CK) lec_latch = E;
      assign GCK = CK & $enable;
      endmodule" >> "$scratch/gating.v"
    grep -v -x OPENROAD_CLKGATE "$scratch/wanted" > "$scratch/others"
    mv "$scratch/others" "$scratch/wanted"
  fi
  if [ ! -f "$scratch/libraries" ]; then liberty_files > "$scratch/libraries"; fi
  # There are hundreds of them. Those that are named like the cells are read first, then those of the nominal corner.
  sed -e 's/__.*//' -e t -e 's/_[^_]*$//' "$scratch/wanted" | sort -u > "$scratch/prefixes"
  nominal='[^/]*\(tt\|TT\|typ\|nom\)[^/]*$'
  for order in 'grep -F -f prefixes' 'grep -v -F -f prefixes'; do
    (cd "$scratch" && $order libraries > named; grep "$nominal" named; grep -v "$nominal" named)
  done > "$scratch/ordered"
  while [ -s "$scratch/wanted" ] && read -r library; do
    case $library in *.gz) gzip -dc "$library" ;; *) cat "$library" ;; esac 2>/dev/null |
      awk -v wanted="$scratch/wanted" -v cells="$scratch/cells" -v gating="$scratch/gating.v" -v box="$scratch/box" '
        BEGIN { while ((getline line < wanted) > 0) missing[line]; close(wanted) }
        function argument(text) { sub(/^[^(]*\([ \t"]*/, "", text); sub(/[ \t"]*\).*/, "", text); return text }
        function gate(   i, ports, enable, test, clock, style) {
          for (i = 1; i <= pins; i++) ports = ports (i > 1 ? ", " : "") (is_output[i] ? "output " : "input ") pin[i]
          clock = role["clock"]; style = kind
          enable = role["enable"]; test = role["test"]
          if (test != "" && style !~ /postcontrol/) enable = "(" enable " | " test ")"
          print "module " name " (" ports ");\n  reg lec_latch;" >> gating
          if (style ~ /^latch/) print "  always @* if (" (style ~ /negedge/ ? "" : "!") clock ") lec_latch = " enable ";" >> gating
          else print "  always @* lec_latch = " enable ";" >> gating
          enable = "lec_latch"
          if (test != "" && style ~ /postcontrol/) enable = "(lec_latch | " test ")"
          print "  assign " role["out"] " = " clock (style ~ /negedge/ ? " | !" : " & ") enable ";\nendmodule" >> gating
        }
        # The buses of cells have a type.
        !in_cell && !in_type && /^[ \t]*type[ \t]*\(/ { in_type = 1; depth = begun = 0 }
        in_type {
          types = types $0 "\n"
          line = $0; opened = gsub(/\{/, "", line); depth += opened - gsub(/\}/, "", line)
          if (opened) begun = 1
          if (begun && depth <= 0) in_type = begun = 0
          next
        }
        !in_cell && /^[ \t]*cell[ \t]*\(/ {
          name = argument($0)
          if (name in missing) { in_cell = 1; depth = is_box = 0; text = ""; kind = ""; pins = 0; split("", role); split("", is_output) }
        }
        in_cell {
          text = text $0 "\n"
          if ($0 ~ /clock_gating_integrated_cell/) { kind = $0; sub(/^[^:]*:[ \t"]*/, "", kind); sub(/[" \t;].*/, "", kind) }
          if ($0 ~ /^[ \t]*(bus|bundle|memory)[ \t]*\(/) is_box = 1
          if ($0 ~ /^[ \t]*pin[ \t]*\(/) pin[++pins] = argument($0)
          if ($0 ~ /^[ \t]*direction[ \t]*:/) {
            if ($0 ~ /output/) is_output[pins] = 1
            if ($0 ~ /internal/) pins--
            if ($0 ~ /inout/) is_box = 1
          }
          if ($0 ~ /clock_gate_[a-z]*_pin[ \t]*:[ \t"]*true/) { r = $0; sub(/.*clock_gate_/, "", r); sub(/_pin.*/, "", r); role[r] = pin[pins] }
          line = $0; opened = gsub(/\{/, "", line); depth += opened - gsub(/\}/, "", line)
          if (opened) begun = 1
          if (begun && depth <= 0) {
            in_cell = begun = 0; delete missing[name]
            if (kind != "" && role["clock"] != "" && role["out"] != "") gate()
            else if (is_box) { file = box "." name ".lib"; printf "library (box) {\n%s%s}\n", types, text > file; close(file) }
            else printf "%s", text >> cells
          }
        }
        END { close(cells); close(gating); printf "" > wanted; for (name in missing) print name > wanted }'
  done < "$scratch/ordered"
  { echo 'library (openhighway) {'; cat "$scratch/cells"; echo '}'; } > "$scratch/cells.lib"
}

# Commands that read what copy_cells has found. Argument: options for the cells that have a function.
read_cells() {
  echo "read_liberty $1 -ignore_miss_func $scratch/cells.lib"
  for lib in "$scratch"/box.*.lib; do
    if [ -f "$lib" ]; then echo "read_liberty -lib -ignore_miss_dir -ignore_miss_func -overwrite $lib"; fi
  done
}

say "step:Reading the RTL of $LEC_TOP..."
slang=
case $LEC_READ in
  *read_slang*)
    if "$yosys" -p 'help read_slang' 2>&1 | grep -q 'No such command'; then slang='plugin -i slang'; fi ;;
esac
# Arguments: commands before those that read the RTL, and after them.
read_rtl() {
  yosys_run rtl <<END
$slang
$macros
$1
$LEC_READ
$2
$macros
hierarchy -top $LEC_TOP
tee -o $scratch/rtl.json stat -json
tee -o $scratch/rtl.modules select -list-mod =*
tee -o $scratch/boxes.names select -list-mod =A:blackbox
$write $scratch/rtl.il
delete =A:blackbox %n
$write $scratch/boxes.il
END
}
# Slang refuses cells that it does not know. They get their function later.
read_rtl_with_cells() {
  cat "$scratch/rtl.out" "$scratch/rtl.log" 2>/dev/null | sed -n "s/.*unknown module '\\([^']*\\)'.*/\\1/p" | sort -u > "$scratch/wanted"
  if [ ! -s "$scratch/wanted" ]; then return 1; fi
  remove=$(sed 's/^/delete =/' "$scratch/wanted")
  copy_cells
  if [ -s "$scratch/wanted" ]; then return 1; fi
  read_rtl "$(read_cells -lib)
read_verilog -lib $scratch/gating.v" "$remove"
}
if ! read_rtl && ! read_rtl_with_cells; then
  if grep -q "Can't load module\|No such command: *.*slang" "$scratch/rtl.out" "$scratch/rtl.log" 2>/dev/null; then exit 93; fi
  say "problem:$(problem rtl | head -n 1)"
  problem rtl
  exit 96
fi

say "step:Reading the netlist $LEC_NETLIST..."
for sum in sha256sum 'shasum -a 256'; do
  if has ${sum%% *}; then say "sha256:$($sum < "$LEC_NETLIST" | cut -d ' ' -f 1)"; break; fi
done
if ! yosys_run netlist <<END
read_verilog $LEC_NETLIST
select -assert-any =$LEC_TOP
tee -o $scratch/netlist.json stat -json
tee -o $scratch/netlist.modules select -list-mod =*
$write $scratch/netlist.il
END
then
  if ! grep -q "^ *module  *\\\\*$LEC_TOP\\([^A-Za-z0-9_\$]\\|\$\\)" "$LEC_NETLIST"; then
    say "problem:it has no module $LEC_TOP"
  else
    say "problem:$(problem netlist | head -n 1)"
  fi
  problem netlist
  exit 97
fi

# Types of cells that a design uses, but does not define.
undefined() {
  awk -v modules="$scratch/$1.modules" '
    BEGIN { while ((getline line < modules) > 0) { sub(/^[^A-Za-z0-9_$]*/, "", line); defined[line] } }
    /"num_cells_by_type"/ { in_types = 1; next }
    in_types && /}/ { in_types = 0 }
    in_types && match($0, /"[^"]*"/) {
      type = substr($0, RSTART + 1, RLENGTH - 2); sub(/^\\+/, "", type)
      if (type !~ /^\$/ && !(type in defined) && !seen[type]++) print type
    }' "$scratch/$1.json"
}
undefined rtl > "$scratch/rtl.cells"
# Cells of the netlist without any connection are only there for the layout, such as fill and taps.
undefined netlist > "$scratch/netlist.cells"
awk -v cells="$scratch/netlist.cells" '
  BEGIN { while ((getline line < cells) > 0) wanted[line]; RS = ";" }
  { sub(/^[ \t\r\n]*(\(\*[^*]*\*\)[ \t\r\n]*)*/, ""); type = $1; sub(/\(.*/, "", type) }
  type in wanted && /[.(][ \t\r\n]*[A-Za-z_\\][^()]*[(]/ && /\([ \t\r\n]*\./ { connected[type] }
  END { for (type in wanted) if (!(type in connected)) print type }' "$LEC_NETLIST" > "$scratch/physical"
# Macros are black boxes in both designs.
grep -v '^\$' "$scratch/boxes.names" > "$scratch/boxes"
awk 'FILENAME != ARGV[3] { is_other[$1]; next } !($1 in is_other)' "$scratch/physical" "$scratch/boxes" "$scratch/netlist.cells" |
  cat - "$scratch/rtl.cells" | sort -u > "$scratch/wanted"

copy_cells
# What the RTL lacks is reported when its hierarchy is checked.
unknown=$(awk 'FILENAME == ARGV[1] { rtl[$1]; next } !($1 in rtl)' "$scratch/rtl.cells" "$scratch/wanted" | head -n 3 | tr '\n' ' ')
if [ -n "$unknown" ]; then say "cell:$unknown"; exit 95; fi
models="$(read_cells)
read_verilog $scratch/gating.v"

# Both designs are cut at the pins of their macros: what drives an input is compared like an output, and
# outputs may have any value, like inputs. The macros themselves are not compared.
say "step:Preparing both designs..."
if ! yosys_run gold <<END
read_rtlil $scratch/rtl.il
$models
hierarchy -check -top $LEC_TOP
setattr -mod -unset keep_hierarchy *
proc
flatten
chformal -remove
delete t:\$print
opt_expr
opt_clean
opt -nodffe -nosdff
rename -top gold
select -write $scratch/gold.tops gold/x:*
select -set macros =A:blackbox %C
tee -o $scratch/macros select -list-mod @macros %M
$write $scratch/whole.il
expose -evert @macros
delete =A:blackbox
$write $scratch/proc.il
fsm -encfile $scratch/states
END
then say "problem:$(problem gold | head -n 1)"; problem gold; exit 96; fi
# Inputs of macros that the RTL leaves open can get any value in the netlist.
awk '
  { name = $NF; sub(/^\\/, "", name) }
  $1 == "module" { module = name }
  $1 == "wire" && / input [0-9]/ && module != "gold" { inputs[module] = inputs[module] " " name }
  $1 == "cell" { cell = module == "gold" ? name : ""; type = $2; sub(/^\\/, "", type); types[cell] = type }
  $1 == "end" { cell = "" }
  cell != "" && $1 == "connect" { sub(/^\\/, "", $2); if ($3 !~ /^[0-9]+\047[xz]+$/ && $4 != "}") driven[cell, $2] }
  END {
    for (cell in types) if (cell != "") {
      n = split(inputs[types[cell]], names)
      for (i = 1; i <= n; i++) if (!((cell, names[i]) in driven)) print cell "." names[i]
    }
  }' "$scratch/whole.il" > "$scratch/open"
if ! yosys_run gate <<END
read_rtlil $scratch/netlist.il
$(sed 's/^/delete t:/' "$scratch/physical")
read_rtlil -nooverwrite $scratch/boxes.il
$macros
$models
hierarchy -check -top $LEC_TOP
setattr -mod -unset keep_hierarchy *
proc
flatten
select -write $scratch/gate.tops $LEC_TOP/x:*
$(sed 's/^/expose -evert t:/' "$scratch/macros")
delete =A:blackbox %C
delete =A:blackbox
tribuf -logic
simplemap
opt_expr
opt_dff -nodffe -nosdff
rename -top gate
$registers
opt_merge
opt_clean
$write $scratch/gate.il
select -write $scratch/gate.wires gate/w:*
select -write $scratch/gate.ports gate/x:*
select -write $scratch/gate.outputs gate/o:*
select -set zeros t:\$_DFF_??0_ t:\$_DFFE_??0?_ %u %co1:+[Q] w:* %i %a
select -set ones t:\$_DFF_??1_ t:\$_DFFE_??1?_ %u %co1:+[Q] w:* %i %a
select -write $scratch/gate.zeros @zeros @ones %co1:+[A] t:\$_NOT_ %i %co1:+[Y] w:* %i %a %u
select -write $scratch/gate.ones @ones @zeros %co1:+[A] t:\$_NOT_ %i %co1:+[Y] w:* %i %a %u
$(list_registers gate)
END
then say "problem:$(problem gate | head -n 1)"; problem gate; exit 97; fi

# ORFS calls a register after its signal and its type, also where the signal itself has the name of an
# output. Some libraries only have registers with an inverted output, or none that a reset sets to 1, so
# the signal may only exist inverted in the netlist.
: > "$scratch/bits"
: > "$scratch/gate.wires.more"
awk -v bits="$scratch/bits" -v more="$scratch/gate.wires.more" -v module="$scratch/gate.il" \
  -v has_gate="$(grep -c -x OPENROAD_CLKGATE "$scratch/rtl.cells")" '
  { sub(/^gate\//, "") }
  # What a reset sets them to.
  FILENAME ~ /\.zeros$/ { value[$0] = 0; next }
  FILENAME ~ /\.ones$/ { value[$0] = 1; next }
  { wires[$0] }
  END {
    for (wire in wires) if (wire ~ /\$_[A-Z_0-9]+\.QN?$/) {
      name = wire; sub(/\$_[A-Z_0-9]+\.QN?$/, "", name)
      if (name ~ /^\$/ || name in wires || name in done) continue
      # The output that is not inverted counts if there are both.
      other = wire; sub(/N$/, "", other)
      if (other != wire && other in wires) continue
      is_inverted = other != wire
      type = substr(wire, length(name) + 1)
      if (wire in value && type ~ /^\$_DFFE?_[NP][NP][01]/) is_inverted = value[wire] != (type ~ /^\$_DFFE?_..1/)
      if (is_inverted) {
        added = added "  wire \\" name "\n  cell $_NOT_ $lec_signal$" ++n "\n    connect \\A \\" wire "\n    connect \\Y \\" name "\n  end\n"
      } else print "rename " wire " " name > bits
      print "gate/" name > more
      done[name]
    }
    # The cell that ORFS uses for its clock gate is inside of a module there.
    for (wire in wires) if (has_gate && wire ~ /\.[^.]*\.lec_latch$/) {
      name = wire; sub(/\.[^.]*\.lec_latch$/, ".lec_latch", name)
      if (!(name in wires)) { print "rename " wire " " name > bits; print "gate/" name > more }
    }
    while (added != "" && (getline line < module) > 0) {
      if (line ~ /^module /) is_gate = line == "module \\gate"
      if (is_gate && line == "end") printf "%s", added > (module ".new")
      print line > (module ".new")
    }
  }' "$scratch/gate.zeros" "$scratch/gate.ones" "$scratch/gate.wires"
if [ -f "$scratch/gate.il.new" ]; then mv "$scratch/gate.il.new" "$scratch/gate.il"; fi
cat "$scratch/gate.wires.more" >> "$scratch/gate.wires"

count_lines() { grep -c . "$scratch/$1"; }
# The comparisons that are not proven. Argument: the output of equiv_status.
cells_left() { awk '$1 == "Unproven" { sub(/:$/, "", $3); print "equiv/" $3 }' "$scratch/$1"; }
# The second design reads the registers of the first one, so that ABC can find what is the same in both.
cat > "$scratch/follow.v" <<'END'
module \$equiv (A, B, Y);
  input A, B; output Y; wire unused;
  (* keep *) \$equiv _TECHMAP_REPLACE_ (.A(A), .B(B), .Y(unused));
  assign Y = A;
endmodule
END
cat > "$scratch/same.v" <<'END'
module \$equiv (A, B, Y);
  input A, B; output Y;
  (* keep *) \$equiv _TECHMAP_REPLACE_ (.A(A), .B(A), .Y(Y));
endmodule
END
# Compares the modules gold and gate of two files, in a limited time. Nothing is proven if that is over.
# Arguments: a name for the results, the files, options of equiv_make. Results: all comparisons in
# NAME.cells, those that are not proven in NAME.left, lines with the cell, the signal and its two drivers
# in NAME.signals, and NAME.stopped if the time was over.
compare() {
  yosys_run "$1" "$LEC_SECONDS" <<END
read_rtlil $scratch/$2.il
read_rtlil $scratch/$3.il
equiv_make $4 gold gate equiv
hierarchy -top equiv
setattr -unset keep t:\$_BUF_
techmap
opt_clean
select -write $scratch/$1.cells t:\$equiv
$write $scratch/$1.il
techmap -max_iter 1 -map $scratch/follow.v t:\$equiv
abc -g AND -script +strash;&get,-n;&fraig,-x,-C,1000;&sweep,-C,10000;&put;map
opt_merge
opt_clean
tee -o $scratch/$1.status equiv_status
$write $scratch/$1.next.il
END
  code=$?
  rm -f "$scratch/$1.stopped"
  if [ -e "$scratch/stopped" ] && [ -s "$scratch/$1.il" ]; then
    cp "$scratch/$1.cells" "$scratch/$1.left"
    : > "$scratch/$1.stopped"
  elif [ "$code" = 0 ]; then cells_left "$1.status" > "$scratch/$1.left"
  else return 1; fi
  awk '
    $1 == "cell" { cell = $2 == "$equiv" ? "equiv/" $3 : "" }
    cell != "" && $1 == "connect" { net[$2] = $3 }
    cell != "" && $1 == "end" { name = net["\\Y"]; sub(/^\\/, "", name); print cell, name, net["\\A"], net["\\B"]; cell = "" }
    ' "$scratch/$1.il" > "$scratch/$1.signals"
}
# Tries what is left with a SAT solver, which can take very long. Arguments: the name, the seconds that it
# may take, and `undefined` if undefined values of the RTL must be taken into account, which is slower.
compare_rest() {
  if [ ! -s "$scratch/$1.left" ] || [ ! -e "$scratch/$1.next.il" ]; then return 0; fi
  if [ -z "$3" ]; then
    yosys_run "$1.sat" "$2" <<END
read_rtlil $scratch/$1.next.il
equiv_induct
tee -o $scratch/$1.sat.status equiv_status
END
    code=$?
  elif [ "$(count_lines "$1.left")" -le 200 ]; then
    awk 'FILENAME == ARGV[1] { left[$1]; next } !($1 in left)' "$scratch/$1.left" "$scratch/$1.cells" > "$scratch/$1.proven"
    yosys_run "$1.sat" "$2" <<END
read_rtlil $scratch/$1.il
select -read $scratch/$1.proven
techmap -max_iter 1 -map $scratch/same.v
select -clear
opt_clean
equiv_simple -undef
equiv_induct -undef
tee -o $scratch/$1.sat.status equiv_status
END
    code=$?
  else return 0; fi
  if [ -e "$scratch/stopped" ]; then return 0; fi
  if [ "$code" != 0 ]; then return 1; fi
  cells_left "$1.sat.status" > "$scratch/$1.left"
}

# The synthesis gives the states of state machines other codes, mostly with one bit per state. The codes
# of Yosys are the same here. Bits may only have the name of an output that they drive.
if ! yosys_run aliases <<END
read_rtlil $scratch/proc.il
fsm
splitnets -ports
opt_clean
$(awk -v prefix="$scratch/alias" '
  $1 == ".fsm" { name = $3; n++; is_first = 1 }
  $1 == ".map" && is_first { is_first = 0; for (i = 0; i < length($3); i++) print "select -write " prefix "." n "." i " w:" name "[" i "] %a" }' "$scratch/states")
END
then say "problem:$(problem aliases | head -n 1)"; problem aliases; exit 96; fi
awk -v prefix="$scratch" '
  FILENAME == ARGV[1] {
    if ($1 == ".fsm") name[++n] = $3
    if ($1 == ".map") { codes[n]++; old[n, codes[n]] = $2; new[n, codes[n]] = $3; gsub(/-/, "0", new[n, codes[n]]) }
    next
  }
  { sub(/^gate\//, ""); wires[$0] }
  # The name of a bit in the netlist, or nothing.
  function find_bit(m, i,   file, line, found) {
    if ((name[m] "[" i "]") in wires) return name[m] "[" i "]"
    file = prefix "/alias." m "." i
    while ((getline line < file) > 0) { sub(/^gold\//, "", line); if (line !~ /^\$/ && line in wires) found = line }
    close(file); return found
  }
  # Undefined after a code that the machine cannot have. Arguments: number of the machine, its codes, type and ports.
  function wrap(m, code, type, ports, file,   i, w, is_valid) {
    w = length(code[m, 1])
    for (i = 1; i <= codes[m]; i++) is_valid = is_valid (i > 1 ? " || " : "") "q == " w "\047b" code[m, i]
    printf "module \\%s (CLK, %sD, Q);\n", type, ports > file
    printf "  parameter WIDTH = 1;\n  parameter CLK_POLARITY = 1;\n" > file
    if (ports != "") printf "  parameter ARST_POLARITY = 1;\n  parameter ARST_VALUE = 0;\n  input ARST;\n" > file
    printf "  input CLK;\n  input [WIDTH-1:0] D;\n  output [WIDTH-1:0] Q;\n  wire [WIDTH-1:0] q;\n" > file
    printf "  wire is_valid = %s;\n", is_valid > file
    printf "  \\%s #(.WIDTH(WIDTH), .CLK_POLARITY(CLK_POLARITY)", type > file
    if (ports != "") printf ", .ARST_POLARITY(ARST_POLARITY), .ARST_VALUE(ARST_VALUE)" > file
    printf ") _TECHMAP_REPLACE_ (.CLK(CLK), %s.D(D), .Q(q));\n", ports != "" ? ".ARST(ARST), " : "" > file
    printf "`ifdef CHECK\n  \\$assert check (.A(is_valid), .EN(1\047b1));\n  assign Q = q;\n" > file
    printf "`else\n  assign Q = is_valid ? q : {WIDTH{1\047bx}};\n`endif\nendmodule\n" > file
  }
  END {
    for (m = 1; m <= n; m++) {
      if (!codes[m]) continue
      before = length(old[m, 1]); after = length(new[m, 1]); is_recoded = after <= before
      for (i = before; i < after; i++) if (find_bit(m, i) != "") is_recoded = 1
      for (i = after; i < before; i++) if ((name[m] "[" i "]") in wires) is_recoded = 0
      if (!is_recoded) { print name[m] > (prefix "/unchanged"); continue }
      print m, name[m] > (prefix "/recoded")
      for (i = 0; i < after; i++) if ((found = find_bit(m, i)) != "" && found != name[m] "[" i "]") {
        bit = name[m] "[" i "]"; printf "add -wire %s 1\nconnect -nomap -nounset -set %s %s\n", bit, bit, found > (prefix "/state.bits")
        print "gate/" bit > (prefix "/state.wires")
      }
      file = prefix "/old" m ".v"; wrap(m, old, "$dff", "", file); wrap(m, old, "$adff", "ARST, ", file); close(file)
      file = prefix "/new" m ".v"; wrap(m, new, "$dff", "", file); wrap(m, new, "$adff", "ARST, ", file); close(file)
    }
  }' "$scratch/states" "$scratch/gate.wires"
sed 's/^gate.//' "$scratch/gate.ports" | sort > "$scratch/gate.names"
touch "$scratch/recoded" "$scratch/unchanged" "$scratch/state.bits" "$scratch/state.wires"
# Commands that change the registers of the recoded machines. Arguments: `old` or `new`, options of techmap.
wrap_states() {
  while read -r number name; do
    echo "select -set state w:$name %ci1 w:* %d"
    echo "techmap -max_iter 1 $2 -map $scratch/$1$number.v @state"
    echo "select -write $scratch/$1$number.raw @state %co1:+[Q] w:* %i"
  done < "$scratch/recoded"
}
keep_states() { sed 's/^[0-9]* /setattr -set lec_state 1 w:/' "$scratch/recoded"; }

if [ -s "$scratch/recoded" ]; then
  say "step:Checking the states of $(grep -c '' "$scratch/recoded") state machines..."
  # First that no machine leaves its valid codes, then that both kinds of codes do the same.
  only_registers='select -set registers a:lec_state t:\$_DFF* t:\$_DLATCH* %u %co1:+[Q] w:* %i %u
rename -hide w:* @registers %d'
  yosys_run states <<END && compare codes codes_old codes_new "-encfile $scratch/states" && compare_rest codes 60 && compare_rest codes 120 undefined && [ ! -s "$scratch/codes.left" ]
read_rtlil $scratch/proc.il
$(wrap_states old "-D CHECK")
$gates
$steps
sat -tempinduct -tempinduct-inductonly -maxsteps 2 -prove-asserts -verify gold
design -reset
read_rtlil $scratch/proc.il
$(sed 's/^/setattr -set fsm_encoding "none" w:/' "$scratch/unchanged")
design -save original
fsm
$(wrap_states new "")
$write $scratch/recoded.il
$(keep_states)
$gates
$only_registers
$steps
rename gold gate
$write $scratch/codes_new.il
design -load original
$(wrap_states old "")
$(keep_states)
$gates
$only_registers
$steps
$write $scratch/codes_old.il
END
  if [ $? != 0 ]; then
    echo "note:The states of $(cut -d ' ' -f 2 "$scratch/recoded" | head -n 3 | tr '\n' ' ')could not be matched, so their registers are compared as they are." > "$scratch/states.note"
    problem states codes codes.sat
    : > "$scratch/recoded"; : > "$scratch/state.bits"; : > "$scratch/state.wires"
  fi
fi
cat "$scratch/state.wires" >> "$scratch/gate.wires"

# The registers get the names of the states. What reads them is undefined if their code is not valid.
name_states() {
  while read -r number name; do
    raw=$(sed 's/^gold.//' "$scratch/new$number.raw")
    printf 'cd gold\nrename %s %s.valid\nrename %s %s\ncd ..\n' "$name" "$name" "$raw" "$name"
  done < "$scratch/recoded"
}

# Registers and ports are compared by name. A register can have many. Those that the netlist does not
# have go away, and so does the choice between the others: both designs keep the same.
# Arguments: a list of signals, and that of the other design. Prints those that the other one does not have.
not_shared() {
  awk '
    { name = $0; sub(/^[^\/]*\//, "", name) }
    FILENAME == ARGV[1] { other[name]; next }
    name !~ /^\$/ && !(name in other)' "$2" "$1"
}

# Outputs that are no registers depend on each other, so they must not be taken for inputs of other
# logic. A buffer keeps that away. Argument: the module.
buffer_outputs() {
  echo "cd $1"
  while read -r name; do printf 'delete -port w:%s\nrename %s $%s.driver\n' "$name" "$name" "$name"; done < "$scratch/logic.outputs"
  printf 'setattr -set keep 1 w:$*.driver\nopt_clean -purge\n'
  while read -r name; do printf 'add -output %s 1\nconnect -nomap -nounset -set %s $%s.driver\n' "$name" "$name" "$name"; done < "$scratch/logic.outputs"
  printf 'insbuf\nsetattr -set keep 1 t:\\$_BUF_\nsetattr -unset keep w:$*.driver\nopt_clean -purge\nsetattr -unset keep w:*\ncd ..\n'
}

# Both designs need the same ports. Prints commands of Yosys that remove outputs that the other design does
# not have, and add its inputs, which nothing uses. Arguments: the design, and the other one.
adapt_ports() {
  awk '
    { name = $0; sub(/^[^\/]*\//, "", name) }
    FILENAME == ARGV[1] { own[name]; next }
    FILENAME == ARGV[2] { other[name]; next }
    FILENAME == ARGV[3] { if (!(name in other)) print "delete -port w:" name; next }
    FILENAME == ARGV[4] { delete other[name]; next }
    name in other && !(name in own) { print "rename " name " $own." name }
    END { for (name in other) if (!(name in own)) print "add -input " name " 1" }
    ' "$scratch/$1.ports" "$scratch/$2.ports" "$scratch/$1.outputs" "$scratch/$2.outputs" "$scratch/$1.wires"
}

# Makes the designs that get compared. Input: commands of Yosys that turn the RTL into gates. Results:
# gold_ready and gate_ready for EQY, gold_valid and gate_valid for Yosys.
prepare() {
  if ! { cat; cat <<END
$write $scratch/gold.il
select -write $scratch/gold.wires gold/w:*
select -write $scratch/gold.ports gold/x:*
select -write $scratch/gold.outputs gold/o:*
select -write $scratch/gold.all_registers gold/t:\$_DFF* gold/t:\$_DLATCH* %u %co1:+[Q] w:* %i
END
  } | yosys_run ports; then say "problem:$(problem ports | head -n 1)"; problem ports; exit 96; fi
  for list in ports outputs; do
    awk '
      FILENAME == ARGV[1] { open[$0]; next }
      { name = $0; sub(/^gold\//, "", name); word = name; sub(/\[[0-9]*\]$/, "", word) }
      name in open || word in open { print "delete -port w:" name > (ARGV[2] ".open"); next }
      { print }' "$scratch/open" "$scratch/gold.$list" > "$scratch/filtered"
    mv "$scratch/filtered" "$scratch/gold.$list"
  done
  sed 's/^gold.//' "$scratch/gold.ports" | sort > "$scratch/gold.names"
  awk 'FILENAME == ARGV[1] { sub(/^gate/, "gold"); ports[$0]; next } $0 in ports' \
    "$scratch/gate.ports" "$scratch/gold.outputs" > "$scratch/shared.outputs"
  # States may be read through a check of their code. That is the same in the netlist. These are the bits.
  awk '
    FILENAME == ARGV[1] { ports[$0]; next }
    FILENAME == ARGV[2] { sub(/^gate\//, ""); if (!($0 in ports)) wires[$0]; next }
    FILENAME == ARGV[3] { sub(/^[0-9]* /, ""); names[$0]; next }
    { sub(/^gold\//, ""); gold[$0] }
    END {
      for (wire in gold) {
        name = wire; sub(/\[[0-9]*\]$/, "", name); bit = substr(wire, length(name) + 1)
        if (name in names && wire in wires && name ".valid" bit in gold) print name, bit
      }
    }' "$scratch/gate.names" "$scratch/gate.wires" "$scratch/recoded" "$scratch/gold.wires" > "$scratch/state.names"
  not_shared "$scratch/gold.wires" "$scratch/gate.wires" |
    awk 'FILENAME == ARGV[1] { valid["gold/" $1 ".valid" $2]; next } !($0 in valid)' "$scratch/state.names" - > "$scratch/gold.hidden"
  # Registers that the netlist does not have keep their name, since they are a mismatch if they stay.
  : > "$scratch/gold.missing"
  awk -v missing="$scratch/gold.missing" '
    FILENAME == ARGV[1] { registers[$0]; next }
    !($0 in registers) { print; next }
    { sub(/^gold\//, ""); print "rename " $0 " $missing." $0 > missing }
    ' "$scratch/gold.all_registers" "$scratch/gold.hidden" > "$scratch/gold.unnamed"
  if ! yosys_run names <<END
read_rtlil $scratch/gold.il
cd gold
$(cat "$scratch/gold.outputs.open" 2>/dev/null)
$(adapt_ports gold gate)
$(cat "$scratch/gold.missing")
cd ..
select -read $scratch/gold.unnamed
rename -hide
select -clear
$(awk '{ print "setattr -set lec_valid 1 -set keep 1 gold/w:" $1 ".valid" $2 }' "$scratch/state.names")
opt_clean -purge
opt_dff -nodffe -nosdff -sat t:\$_DFF* w:\$* %ci1:+[Q] %i
opt -nodffe -nosdff -keepdc -purge
select -set registers t:\$_DFF* t:\$_DLATCH* %u %co1:+[Q] w:* %i
select -write $scratch/gold.registers @registers
$(list_registers gold)
rename -hide w:* @registers a:lec_valid %u %d
select -write $scratch/gold.wires gold/w:*
$steps
$write $scratch/gold_ready.il
END
  then say "problem:$(problem names | head -n 1)"; problem names; exit 98; fi
  not_shared "$scratch/gate.wires" "$scratch/gold.wires" > "$scratch/gate.hidden"
  sed -n 's/^gold.\([^$]\)/gate\/\1/p' "$scratch/gold.registers" > "$scratch/gate.registers"
  awk 'FILENAME == ARGV[1] { registers[$0]; next } !($0 in registers) { sub(/^gold./, ""); print }' \
    "$scratch/gold.registers" "$scratch/shared.outputs" > "$scratch/logic.outputs"
  cat "$scratch/gold.registers" "$scratch/shared.outputs" | sort -u > "$scratch/points.names"
  if ! yosys_run ready <<END
$(prepare_gate)
$(buffer_outputs gate)
$write $scratch/gate_ready.il
$(awk '{
  state = $1 $2; valid = $1 ".valid" $2
  printf "cd gate\nrename %s %s\nadd -wire %s 1\nconnect -nomap -nounset -set %s %s\ncd ..\n", state, valid, state, state, valid }' "$scratch/state.names")
insbuf
$write $scratch/gate_valid.il
design -reset
read_rtlil $scratch/gold_ready.il
$(buffer_outputs gold)
$write $scratch/gold_valid.il
rename -hide a:lec_valid
$write $scratch/gold_ready.il
END
  then say "problem:$(problem ready | head -n 1)"; problem ready; exit 98; fi
}
# Commands that turn the netlist into gates. Some libraries only have registers with an inverted output.
# Those get inverted, so that they have the value of the RTL. The initial value of 1, which no other
# register has, only serves to do that. Argument: commands that add names.
prepare_gate() {
  cat <<END
read_rtlil $scratch/gate.il
cd gate
$(adapt_ports gate gold)
$(cat "$scratch/bits" "$scratch/state.bits")
$1
cd ..
select -read $scratch/gate.hidden
rename -hide
select -clear
select -set named -read $scratch/gate.registers
setattr -set keep 1 @named
select -set inverted @named %a %ci1:+[Y] t:\$_NOT_ %i %ci1:+[A] w:* %i %a @named %a %d
select -set inverted @inverted %ci1:+[Q] t:\$_DFF_P* %i %co1:+[Q] w:* %i
setattr -set init 1'1 @inverted
dfflegalize -cell \$_DFF_P_ 0 -cell \$_DFF_PP?_ 0 -cell \$_DFFSR_PPP_ 0 -cell \$_DLATCH_P_ 01 -cell \$_DLATCH_PP?_ 01 -cell \$_DLATCHSR_PPP_ 01
setattr -unset init w:*
setundef -anyseq
$steps
abc -g AND -script +strash;map
opt_clean -purge
END
}

# Some libraries have no registers that a reset sets to 1, so the synthesis stores the inverted value. Unless
# the flow names its registers after their signals, the netlist does not tell anymore which one it is. This
# looks for registers without a name that get the same value as one that the netlist seems to lack, while
# those that are not known yet have the same value in both designs. Each one that is found tells more about
# the others. All of this is only a guess, which the comparison proves or not. Fails if it finds nothing.
match_registers() {
  # Lines with a letter for the design, a number, the value after a reset, and the name.
  for design in gold gate; do
    awk -v letter="$(if [ $design = gold ]; then echo m; else echo u; fi)" '
      { sub(/^[^\/]*\//, "") }
      FILENAME ~ /\.[01]$/ { value[$0] = substr(FILENAME, length(FILENAME)); next }
      letter == "u" || /^\$missing\./ { print letter, ++n, $0 in value ? value[$0] : "x", $0 }
      ' "$scratch/$design.flops.0" "$scratch/$design.flops.1" "$scratch/$design.flops" > "$scratch/$design.unknown"
    if [ ! -s "$scratch/$design.unknown" ]; then return 1; fi
  done
  say "step:Looking for $(count_lines gold.unknown) registers that have no name in the netlist..."
  echo 'module \$_FF_ (input D, output Q); assign Q = D; endmodule' > "$scratch/cut.v"
  # Only what the unknown registers get is left, and all registers are inputs.
  yosys_run cut <<END || return 1
read_rtlil $scratch/gold_ready.il
setattr -unset keep t:\$_BUF_
cd gold
$(awk '{ print "rename " $4 " lec_m" $2 }' "$scratch/gold.unknown")
select -set registers t:\$_FF_ %co1:+[Q] w:* %i
setattr -set keep 1 @registers
delete -port o:*
techmap -map $scratch/cut.v
opt_clean -purge
expose -cut @registers
delete -port o:* w:lec_m* %d
setattr -unset keep w:*
opt_clean -purge
select -write $scratch/cut.gold i:*
cd ..
rename gold lec_gold
design -save gold
design -reset
$(prepare_gate "$(awk '{ printf "add -wire lec_u%s 1\nconnect -nomap -nounset -set lec_u%s %s\nsetattr -set keep 1 w:lec_u%s\n", $2, $2, $4, $2 }' "$scratch/gate.unknown")")
cd gate
select -set registers t:\$_FF_ %co1:+[Q] w:* %i
select -set unnamed @registers @named %a %d %a w:lec_u* %i
select -write $scratch/cut.unnamed @unnamed
delete -port o:*
techmap -map $scratch/cut.v
opt_clean -purge
expose -cut @named @unnamed
delete -port o:* @unnamed %d
setattr -unset keep w:*
opt_clean -purge
select -write $scratch/cut.gate i:*
cd ..
rename gate lec_gate
design -copy-from gold lec_gold
$write $scratch/cut.il
END
  # Lines with the letter, the number, 1 if the value is inverted, and a class. All of a class have the
  # same value.
  awk '
    { sub(/^.*lec_u/, "") }
    FILENAME == ARGV[1] { unnamed[$0]; next }
    $1 == "m" { print $1, $2, 0, $3 }
    $1 == "u" && ($2 in unnamed) { print $1, $2, $3 != "x", $3 == "x" ? $3 : 1 - $3 }
    ' "$scratch/cut.unnamed" "$scratch/gold.unknown" "$scratch/gate.unknown" > "$scratch/classes"
  : > "$scratch/guessed"
  rounds=0; began=$(date +%s)
  while [ "$rounds" -lt 100 ] && [ $(($(date +%s) - began)) -lt "$LEC_SECONDS" ]; do
    rounds=$((rounds + 1))
    awk '
      FILENAME != ARGV[1] {
        name = $0; sub(/^[^\/]*\//, "", name); design = FILENAME; sub(/.*\./, "", design)
        if (name ~ /^lec_[mu][0-9]+\.i$/) next
        inputs[name]; ports[design] = ports[design] sprintf(",\n    .\\%s (\\%s )", name, name); next
      }
      {
        if (!($4 in classes)) classes[$4] = ++n
        design = $1 == "m" ? "gold" : "gate"; name = $1 $2; value = ($3 ? "~" : "") "c" classes[$4]
        ports[design] = ports[design] sprintf(",\n    .\\lec_%s.i (%s)", name, value)
        if ($4 ~ /^=/) next
        ports[design] = ports[design] sprintf(",\n    .lec_%s(%s_)", name, name)
        wires = wires sprintf("  wire %s_;\n  assign %s = %s%s_;\n", name, name, $3 ? "~" : "", name)
        head = head ", output " name
      }
      END {
        for (name in inputs) head = head sprintf(", input \\%s ", name)
        for (i = 1; i <= n; i++) head = head ", input c" i
        printf "module match(%s);\n%s", substr(head, 2), wires
        for (design in ports) printf "  lec_%s %s(%s);\n", design, design, substr(ports[design], 2)
        print "endmodule"
      }' "$scratch/classes" "$scratch/cut.gold" "$scratch/cut.gate" > "$scratch/match.v"
    yosys_run match 60 <<END || break
read_rtlil $scratch/cut.il
read_verilog $scratch/match.v
hierarchy -top match
flatten
simplemap
opt_clean -purge
abc -g AND -script +strash;&get,-n;&fraig,-x,-C,1000;&put;map
opt_merge
opt_clean -purge
write_blif $scratch/match.blif
END
    # Those of a class that also get the same value are the next class. If nothing else tells them apart,
    # they are probably the same, so any two of them are a pair.
    awk -v guessed="$scratch/guessed" '
      FILENAME == ARGV[1] {
        if ($1 == ".names" && NF == 3) { from = $2; to = $3; next }
        if (to != "" && $0 == "1 1") source[to] = from
        to = ""; next
      }
      { line[++n] = $0; kind[n] = $1; class[n] = $4 }
      function root(net) { while (net in source) net = source[net]; return net }
      function field_of(text, i,   field) { split(text, field); return field[i] }
      END {
        for (i = 1; i <= n; i++) if (class[i] !~ /^=/) {
          split(line[i], field); key[i] = class[i] SUBSEP root(kind[i] field[2])
          count[key[i], kind[i]]++
          if (kind[i] == "m" && !(key[i] in pair)) pair[key[i]] = "=" field[2]
        }
        for (i = 1; i <= n; i++) if (i in key) {
          if (!count[key[i], "m"] || !count[key[i], "u"]) { rest[class[i]]; continue }
          if (!(key[i] in name)) { name[key[i]] = class[i] "." ++parts[class[i]]; is_pair[key[i]] = count[key[i], "m"] == 1 && count[key[i], "u"] == 1 }
        }
        for (k in name) { split(k, field, SUBSEP); if (is_pair[k] || parts[field[1]] > 1 || field[1] in rest) is_new = 1 }
        for (i = 1; i <= n; i++) {
          if ((i in key) && (key[i] in name)) {
            k = key[i]; is_first = !((k, kind[i]) in seen); seen[k, kind[i]]
            if (is_pair[k] || (!is_new && is_first)) class[i] = pair[k]; else if (is_new) class[i] = name[k]
            if (!is_new && is_first && kind[i] == "m") print field_of(line[i], 2) >> guessed
          }
          split(line[i], field); print field[1], field[2], field[3], class[i]
        }
      }' "$scratch/match.blif" "$scratch/classes" > "$scratch/classes.new"
    if cmp -s "$scratch/classes" "$scratch/classes.new"; then break; fi
    mv "$scratch/classes.new" "$scratch/classes"
    if ! grep -v ' =[^ ]*$' "$scratch/classes" | grep -q '^m'; then break; fi
  done
  # The registers get another name. What is left may be the ones that are wrong: these are pairs as well if
  # there is only one way to put them together.
  awk -v module="$scratch/gate.il" -v more="$scratch/gate.wires" '
    FILENAME == ARGV[1] { if ($4 ~ /^=/) { pair[$1, $4] = $2 } else { left[$4, $1]++; pair[$1, "=" $4] = $2 } inverted[$1, $2] = $3; class[$4]; next }
    { register[$1, $2] = $4 }
    END {
      for (c in class) {
        if (c !~ /^=/) { if (left[c, "m"] != 1 || left[c, "u"] != 1) continue; c = "=" c }
        name = register["m", pair["m", c]]; sub(/^\$missing\./, "", name); from = register["u", pair["u", c]]
        added = added "  wire \\" name "\n"
        if (inverted["u", pair["u", c]]) added = added "  cell $_NOT_ $lec_match$" ++n "\n    connect \\A \\" from "\n    connect \\Y \\" name "\n  end\n"
        else added = added "  connect \\" name " \\" from "\n"
        print "gate/" name >> more
      }
      if (added == "") exit 1
      while ((getline line < module) > 0) {
        if (line ~ /^module /) is_gate = line == "module \\gate"
        if (is_gate && line == "end") printf "%s", added > (module ".new")
        print line > (module ".new")
      }
    }' "$scratch/classes" "$scratch/gold.unknown" "$scratch/gate.unknown" || return 1
  mv "$scratch/gate.il.new" "$scratch/gate.il"
}

# Turns the RTL into gates in the way of the synthesis, also where the RTL leaves a value open. Then most
# of the logic has the same structure in both.
like_synthesis() {
  cat <<END
read_rtlil $scratch/proc.il
$(sed 's/^/setattr -set fsm_encoding "none" w:/' "$scratch/unchanged")
fsm
opt
wreduce
peepopt
opt_clean
$(arithmetic)
share
opt
memory -nomap
opt_clean
opt -fast -full
memory_map
opt -full
tribuf -logic
$(map_arithmetic)
opt
opt_dff
opt_merge
opt_clean
$registers
END
}
# Turns the RTL into gates without a decision about undefined values.
like_rtl() {
  echo "read_rtlil $scratch/$(if [ -s "$scratch/recoded" ]; then echo recoded; else echo proc; fi).il"
  name_states
  arithmetic
  echo "$gates" | sed "s|^techmap\$|$(map_arithmetic)|"
}
# The flows build multipliers and sums in different ways, and a SAT solver cannot prove for larger ones that
# they do the same. This is the way that has most in common with the netlist.
kind=plain
arithmetic() {
  case $kind in *booth*) echo booth ;; esac
  echo alumacc
  case $kind in *tree*) echo arith_tree ;; esac
}
prefix_adders=+/choices/kogge-stone.v
map_arithmetic() {
  case $kind in *prefix*) echo "techmap -map +/techmap.v -map $prefix_adders" ;; *) echo techmap ;; esac
}
# Lists the kinds that this Yosys has, and that make a difference for the RTL.
possible_kinds() {
  if ! "$yosys" -p "read_verilog $prefix_adders" > /dev/null 2>&1; then set -- "$@" prefix; fi
  if "$yosys" -p 'help arith_tree' 2>&1 | grep -q 'No such command'; then set -- "$@" tree; fi
  if ! grep -q 'cell \$mul ' "$scratch/proc.il"; then set -- "$@" booth; fi
  for kind in $LEC_KINDS; do
    for word; do case $kind in *$word*) continue 2 ;; esac; done
    echo "$kind"
  done
}
kind_name() {
  echo "$kind" | sed -e 's/plain/the default arithmetic of Yosys/' -e 's/booth/Booth multipliers/' \
    -e 's/tree/adder trees/' -e 's/prefix/Kogge-Stone adders/' -e 's/_/, /g'
}
# Tells real differences from those that are only hard to prove: looks for values of the inputs and
# registers that lead to different values for the first ones of `suspects`. Arguments: the name of a
# comparison, and how many signals to try, each for a few seconds. Result: those in `different`. Fails if
# there are none.
find_differences() {
  : > "$scratch/different"
  yosys_run difference 100 <<END
read_rtlil $scratch/$1.il
setattr -set keep 1 w:*_gold w:*_gate
techmap -max_iter 1 -map $scratch/follow.v t:\$equiv
delete t:\$equiv
cd equiv
$(head -n "$2" "$scratch/suspects" | awk -v prefix="$scratch/difference." '
  FILENAME == ARGV[1] { drivers[$2] = $3 " " $4; next }
  $0 in drivers {
    split(drivers[$0], wire); wires = wires " w:" wire[1] " w:" wire[2]
    proofs = proofs "tee -o " prefix FNR " sat -timeout 5 -tempinduct -tempinduct-inductonly -maxsteps 1 -prove " drivers[$0] "\n"
  }
  # Only the logic in front of them, and of the registers that they come from, matters.
  END {
    if (wires == "") exit
    print "select -set near" wires " %ci*:-$_FF_"
    print "select -set far @near %ci2:+$_FF_ %ci*:-$_FF_"
    print "delete @near @far %u %n"
    printf "%s", proofs
  }' "$scratch/$1.signals" -)
END
  number=0
  while read -r name; do
    number=$((number + 1))
    if grep -q 'proof failed' "$scratch/difference.$number" 2>/dev/null; then echo "$name" >> "$scratch/different"; fi
  done < "$scratch/suspects"
  rm -f "$scratch"/difference.[0-9]*
  [ -s "$scratch/different" ]
}
choose_arithmetic() {
  if ! grep -q 'cell \$\(mul\|add\|sub\) ' "$scratch/proc.il"; then
    like_synthesis | prepare || exit
    if match_registers; then like_synthesis | prepare || exit; fi
    return
  fi
  best=
  kinds=$(possible_kinds)
  number=0
  for kind in $kinds; do
    number=$((number + 1))
    like_synthesis | prepare || exit
    if [ $number = 1 ] && match_registers; then like_synthesis | prepare || exit; fi
    say "step:Comparing $(count_lines points.names) signals with $(kind_name) ($number of $(echo "$kinds" | grep -c .), at most $LEC_SECONDS s)..."
    if ! compare "$kind" gold_valid gate_valid; then continue; fi
    if [ -e "$scratch/$kind.stopped" ]; then say "step:Stopped, since it takes too long."
    else say "step:$(count_lines "$kind.left") signals are left."; fi
    if [ -z "$best" ] || [ "$(count_lines "$kind.left")" -lt "$(count_lines "$best.left")" ]; then best=$kind; fi
    if [ ! -s "$scratch/$kind.left" ]; then break; fi
    # Another kind does not help if the netlist is wrong.
    if [ "$(count_lines "$kind.left")" -le 20 ]; then
      awk 'FILENAME == ARGV[1] { left[$1]; next } $1 in left { print $2 }' "$scratch/$kind.left" "$scratch/$kind.signals" > "$scratch/suspects"
      if find_differences "$kind" 3; then break; fi
    fi
  done
  if [ -z "$best" ]; then return; fi
  if [ "$kind" != "$best" ]; then
    kind=$best
    like_synthesis | prepare || exit
  fi
  # This is the first attempt of the proof.
  for file in "$scratch/$kind".*; do mv "$file" "$scratch/equiv.${file#"$scratch/$kind."}"; done
}

# Compares with Yosys. Result: the signals that are not proven in unproven.names. Arguments: a name, the
# seconds that the SAT solver may take, and those for undefined values.
prove_with_yosys() {
  if { [ ! -e "$scratch/$1.left" ] && ! compare "$1" gold_valid gate_valid; } || ! compare_rest "$1" "$2" || { [ -n "$3" ] && ! compare_rest "$1" "$3" undefined; }; then
    say "problem:$(problem "$1" "$1.sat" | head -n 1)"; problem "$1" "$1.sat"; exit 98
  fi
  sed -n 's/^Presumably equivalent wires: .* -> //p' "$scratch/$1.log" > "$scratch/$1.compared"
  # What has not been compared is not proven either.
  awk 'FILENAME == ARGV[1] { left[$1]; next }
    FILENAME == ARGV[2] { compared[$0]; next }
    FILENAME == ARGV[3] { sub(/^gold./, ""); if (!($0 in compared)) print; next }
    $1 in left { print $2 }
    ' "$scratch/$1.left" "$scratch/$1.compared" "$scratch/points.names" "$scratch/$1.signals" |
    sed 's/\.valid\(\[[0-9]*\]\)$/\1/' | sort -u > "$scratch/$1.names"
  # The attempt that proves the most counts.
  if [ "$engine" != yosys_equiv ] || [ "$(count_lines "$1.names")" -lt "$(count_lines unproven.names)" ]; then
    engine=yosys_equiv; attempt=$1
    cp "$scratch/points.names" "$scratch/checked.names"
    cp "$scratch/$1.names" "$scratch/unproven.names"
  fi
  [ ! -s "$scratch/$1.names" ]
}

# Every partition is a process, so the bits of a word, and more in large designs, share one.
eqy_words() {
  echo '[partition *]'
  sed 's/^gold.//' "$scratch/points.names" |
    awk -v most="$((points / 200 + 1))" '
      function flush() { if (count > 1) print "merge /" names "/"; names = ""; count = 0 }
      { word = $0; sub(/\[[0-9]*\]$/, "", word) }
      word != last && count >= most { flush() }
      { last = word; name = $0; gsub(/[][\\.$*+?(){}|^\/]/, "\\\\&", name); names = names (count++ ? "|" : "") name }
      END { flush() }'
}
# Runs EQY. Arguments: a name for the results, the files with the modules gold and gate. Results: a line
# with a status and signals for every partition in NAME.points. More than one step must not be allowed:
# with that, EQY of Yosys 0.71 also proves what is wrong.
run_eqy() {
  cat > "$scratch/$1.eqy" <<END
[gold]
read_rtlil $scratch/$2.il
rename gold $LEC_TOP

[gate]
read_rtlil $scratch/$3.il
rename gate $LEC_TOP

$4

[strategy sat]
use sat
depth 1
timeout 10
END
  # EQY runs what is called yosys.
  (
    PATH=$(dirname "$yosys"):$PATH; export PATH
    cd "$scratch" && exec "$eqy" -d "$1" -j "$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)" "$1.eqy"
  ) < /dev/null > "$scratch/$1.out" 2>&1 &
  process=$!
  # Every partition reads both designs again, which takes long if they are large.
  rm -f "$scratch/stopped"
  stop_after 60 "$process"
  # 0: all points are proven, 2: some are not.
  { wait "$process"; } 2>/dev/null
  code=$?
  case $code in 0 | 2) ;; *) tail -n 5 "$scratch/$1.out"; return 1 ;; esac
  while read -r _ name rest; do
    read -r status < "$scratch/$1/strategies/$name/sat/status" || status=ERROR
    echo "$status ${rest#*: }"
  done < "$scratch/$1/partition.list" > "$scratch/$1.points"
}
# Whether EQY tells a small wrong design from a right one.
eqy_works() {
  for gate in '&' '|'; do echo "
module $(if [ "$gate" = '&' ]; then echo gold; else echo gate; fi) (input clk, rst, a, b, output reg [1:0] q, output y);
  always @(posedge clk) if (rst) q <= 0; else q <= {a $gate b, a ^ b};
  assign y = q[0] & a;
endmodule"; done > "$scratch/small.v"
  yosys_run small <<END || return 1
read_verilog $scratch/small.v
proc
techmap
$registers
$steps
splitnets -ports
write_rtlil -selected $scratch/small.il
delete gate
$write $scratch/small_gold.il
design -reset
read_rtlil $scratch/small.il
delete gold
$write $scratch/small_gate.il
END
  run_eqy small small_gold small_gate "" || return 1
  [ "$(sed 's/ .*//' "$scratch/small.points" | sort | uniq -c | tr -d ' \n')" = 2PASS1UNKNOWN ] || return 1
  grep -q '^UNKNOWN q\[1\]' "$scratch/small.points"
}
# Compares with EQY. Fails if it did not prove everything.
prove_with_eqy() {
  if ! eqy_works; then say "note:This version of EQY does not notice a wrong netlist, so only Yosys is used."; return 1; fi
  if ! run_eqy eqy gold_ready gate_ready "$(eqy_words)"; then
    because=failed
    if [ -e "$scratch/stopped" ]; then because='took more than a minute'; fi
    say "note:EQY $because, so Yosys has compared the designs."; return 1
  fi
  if grep -v -q '^PASS ' "$scratch/eqy.points"; then return 1; fi
  # A bit has two indexes there, and the second one is always 0.
  sed 's/^PASS *//' "$scratch/eqy.points" | tr ' ' '\n' | sed 's/\[0\]$//' | sort -u > "$scratch/eqy.compared"
  if sed 's/^gold.//' "$scratch/points.names" | grep -v -x -q -F -f "$scratch/eqy.compared"; then return 1; fi
  engine=eqy; attempt=eqy
  cp "$scratch/points.names" "$scratch/checked.names"
  : > "$scratch/unproven.names"
}

choose_arithmetic
engine=; attempt=
: > "$scratch/unproven.names"; : > "$scratch/checked.names"
# EQY takes too long for thousands of points.
eqy=
points=$(count_lines points.names)
if [ "$points" -le 2500 ]; then eqy=$(find_eqy); fi

prove() {
  if [ -n "$eqy" ]; then
    say "step:Comparing $points signals with EQY..."
    if prove_with_eqy; then return; fi
  fi
  say "step:Comparing $points signals with Yosys..."
  if prove_with_yosys equiv 60; then return; fi
  say "step:Checking undefined values of the RTL for the $(count_lines unproven.names) signals that are left..."
  like_rtl | prepare || exit
  prove_with_yosys undefined 300 600
}
prove

: > "$scratch/different"
if [ -s "$scratch/unproven.names" ]; then
  say "step:Looking for inputs that show the difference..."
  grep -v '^\$' "$scratch/unproven.names" > "$scratch/suspects"
  find_differences equiv 20
fi

# Ports of only one of the designs have not been compared. Neither have inputs of macros that the netlist does
# not connect. But it does not have to use all of their outputs.
of_macros() {
  awk -v is_wanted="$1" '
    FILENAME == ARGV[1] { sub(/^[^\/]*\//, ""); is_top[$0]; next }
    { word = $0; sub(/\[[0-9]*\]$/, "", word); if (($0 in is_top || word in is_top) != is_wanted) print }' "$scratch/$2.tops" -
}
sed 's/^gold.//' "$scratch/gold.outputs" | sort > "$scratch/gold.driven"
not_shared "$scratch/gold.names" "$scratch/gate.names" | of_macros 0 gold > "$scratch/no.port"
not_shared "$scratch/gold.driven" "$scratch/gate.names" | of_macros 1 gold > "$scratch/no.pin"
extra=$(not_shared "$scratch/gate.names" "$scratch/gold.names" | of_macros 0 gate | head -n 5 | tr '\n' ' ')
if [ -n "$extra" ]; then say "note:Only the netlist has these ports: $extra"; fi

awk '
  FILENAME == ARGV[1] { missing[$0]; print $0 "|The netlist has no such port."; next }
  FILENAME == ARGV[2] { missing[$0]; print $0 "|The netlist does not have this macro, or not this input of it."; next }
  FILENAME == ARGV[3] { different[$0]; next }
  { is_register = sub(/^\$missing\./, "") }
  $0 in missing { next }
  is_register { print $0 "|The netlist has no register of this name."; next }
  $0 in different { print $0 "|The netlist gives another value than the RTL for some values of the inputs and registers."; next }
  { print $0 "|It could not be proven that the netlist does the same as the RTL here." }
  ' "$scratch/no.port" "$scratch/no.pin" "$scratch/different" "$scratch/unproven.names" > "$scratch/mismatches"
checked=$(sed 's/^gold.//' "$scratch/checked.names" | cat - "$scratch/no.port" "$scratch/no.pin" | sort -u | grep -c .)

report=$(writable_dir "$(dirname "$LEC_REPORT")") || exit 94
report=$report/$(basename "$LEC_REPORT")
{
  echo "Formal equivalence check of $LEC_TOP"
  echo
  echo "Netlist:     $LEC_NETLIST"
  echo "Tool:        $("$yosys" -V 2>/dev/null | head -n 1)"
  echo "Engine:      $engine"
  echo "Compared:    $checked signals (bits of registers, outputs and inputs of macros)"
  if [ -s "$scratch/macros" ]; then echo "Black boxes: $(tr '\n' ' ' < "$scratch/macros")"; fi
  echo "Not proven:  $(count_lines mismatches)"
  echo "Result:      $(if [ -s "$scratch/mismatches" ] || [ "$checked" = 0 ]; then echo FAIL; else echo PASS; fi)"
  if [ -s "$scratch/mismatches" ]; then echo; sed 's/|/: /; s/^/  /' "$scratch/mismatches"; fi
  for log in "$scratch/$attempt.out" "$scratch/$attempt.log" "$scratch/$attempt.sat.log"; do
    if [ -s "$log" ]; then echo; echo "---- $(basename "$log") ----"; grep -v '^ *Unproven \$equiv' "$log"; fi
  done
} > "$report" || exit 94

head -n 200 "$scratch/mismatches" | while read -r line; do say "mismatch:$line"; done
if [ -s "$scratch/mismatches" ]; then
  if [ -e "$scratch/$attempt.stopped" ]; then
    say "note:The comparison was stopped after $LEC_SECONDS s. That happens with multipliers if the netlist has another kind than those that Yosys can make."
  fi
  if [ -s "$scratch/states.note" ]; then say "$(cat "$scratch/states.note")"; fi
  if [ -s "$scratch/guessed" ]; then
    names=$(awk 'FILENAME == ARGV[1] { guessed[$1]; next } $2 in guessed { sub(/^\$missing\./, "", $4); print $4 }' "$scratch/guessed" "$scratch/gold.unknown" | head -n 5 | tr '\n' ' ')
    say "note:Nothing tells these registers from others that get the same values, and the netlist does not name them, so they may have been mixed up: $names"
  fi
fi
if [ -s "$scratch/macros" ]; then say "macros:$(head -n 5 "$scratch/macros" | tr '\n' ' ')"; fi
say "engine:$engine"
say "checked:$checked"
say "unproven:$(count_lines mismatches)"
say "report:$report"
