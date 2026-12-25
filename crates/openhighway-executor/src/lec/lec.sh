# Proves with Yosys, and EQY if it is installed, that a netlist does the same as the RTL. Variables:
#
# LEC_TOP      Name of the design in both.
# LEC_NETLIST  The netlist.
# LEC_READ     Commands of Yosys that read the RTL.
# LEC_LIBS     Liberty files of the macros, which are black boxes.
# LEC_PDKS     Names that the PDK may have.
# LEC_REPORT   Where the report goes. It is the only file that is written to the workspace.

yosys=$(find_yosys) || exit 93

root=$PWD
enter_scratch
# The RTL may read files with paths that are relative to the workspace.
cd "$root" || exit 1

# Runs commands of Yosys, which are the input. Arguments: a name for the log, and the most seconds that
# it may take, if there is a limit.
yosys_run() {
  cat > "$scratch/$1.ys"
  "$yosys" -ql "$scratch/$1.log" "$scratch/$1.ys" < /dev/null > "$scratch/$1.out" 2>&1 &
  process=$!
  if [ -n "$2" ]; then stop_after "$2" "$process"; fi
  # Shells tell when a process was stopped.
  { wait "$process"; } 2>/dev/null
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
    kill "$2"
  ) > /dev/null 2>&1 &
}
# The errors that ended runs of Yosys. Arguments: the names of their logs.
problem() {
  for log; do grep -h 'ERROR: \|: error: ' "$scratch/$log.out" "$scratch/$log.log" 2>/dev/null; done | head -n 5
}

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
for lib in $LEC_LIBS; do macros="$macros
read_liberty -lib -ignore_miss_dir -ignore_miss_func -overwrite $lib"; done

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
# Cells that gate a clock have no function there, so they become modules in gating.v.
copy_cells() {
  : > "$scratch/cells"
  : > "$scratch/gating.v"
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
      awk -v wanted="$scratch/wanted" -v cells="$scratch/cells" -v gating="$scratch/gating.v" '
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
        !in_cell && /^[ \t]*cell[ \t]*\(/ {
          name = argument($0)
          if (name in missing) { in_cell = 1; depth = 0; text = ""; kind = ""; pins = 0; split("", role); split("", is_output) }
        }
        in_cell {
          text = text $0 "\n"
          if ($0 ~ /clock_gating_integrated_cell/) { kind = $0; sub(/^[^:]*:[ \t"]*/, "", kind); sub(/[" \t;].*/, "", kind) }
          if ($0 ~ /^[ \t]*pin[ \t]*\(/) pin[++pins] = argument($0)
          if ($0 ~ /^[ \t]*direction[ \t]*:/) {
            if ($0 ~ /output/) is_output[pins] = 1
            if ($0 ~ /internal/) pins--
          }
          if ($0 ~ /clock_gate_[a-z]*_pin[ \t]*:[ \t"]*true/) { r = $0; sub(/.*clock_gate_/, "", r); sub(/_pin.*/, "", r); role[r] = pin[pins] }
          line = $0; opened = gsub(/\{/, "", line); depth += opened - gsub(/\}/, "", line)
          if (opened) begun = 1
          if (begun && depth <= 0) {
            in_cell = begun = 0; delete missing[name]
            if (kind != "" && role["clock"] != "" && role["out"] != "") gate(); else printf "%s", text >> cells
          }
        }
        END { close(cells); close(gating); printf "" > wanted; for (name in missing) print name > wanted }'
  done < "$scratch/ordered"
  { echo 'library (openhighway) {'; cat "$scratch/cells"; echo '}'; } > "$scratch/cells.lib"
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
select =A:blackbox
write_rtlil -selected $scratch/boxes.il
select -clear
write_rtlil $scratch/rtl.il
END
}
# Slang refuses cells that it does not know. They get their function later.
read_rtl_with_cells() {
  cat "$scratch/rtl.out" "$scratch/rtl.log" 2>/dev/null | sed -n "s/.*unknown module '\\([^']*\\)'.*/\\1/p" | sort -u > "$scratch/wanted"
  if [ ! -s "$scratch/wanted" ]; then return 1; fi
  remove=$(sed 's/^/delete =/' "$scratch/wanted")
  copy_cells
  if [ -s "$scratch/wanted" ]; then return 1; fi
  read_rtl "read_liberty -lib -ignore_miss_func $scratch/cells.lib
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
write_rtlil $scratch/netlist.il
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
sed -n 's/^module \\//p' "$scratch/boxes.il" > "$scratch/boxes"
awk 'FILENAME != ARGV[3] { is_other[$1]; next } !($1 in is_other)' "$scratch/physical" "$scratch/boxes" "$scratch/netlist.cells" |
  cat - "$scratch/rtl.cells" | sort -u > "$scratch/wanted"

copy_cells
# What the RTL lacks is reported when its hierarchy is checked.
unknown=$(awk 'FILENAME == ARGV[1] { rtl[$1]; next } !($1 in rtl)' "$scratch/rtl.cells" "$scratch/wanted" | head -n 3 | tr '\n' ' ')
if [ -n "$unknown" ]; then say "cell:$unknown"; exit 95; fi
models="read_liberty -ignore_miss_func $scratch/cells.lib
read_verilog $scratch/gating.v"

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
write_rtlil $scratch/proc.il
fsm -encfile $scratch/states
END
then say "problem:$(problem gold | head -n 1)"; problem gold; exit 96; fi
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
tribuf -logic
simplemap
opt_expr
opt_dff -nodffe -nosdff
rename -top gate
$registers
opt_merge
opt_clean
write_rtlil $scratch/gate.il
select -write $scratch/gate.wires gate/w:*
select -write $scratch/gate.ports gate/x:*
select -write $scratch/gate.outputs gate/o:*
select -set zeros t:\$_DFF_??0_ t:\$_DFFE_??0?_ %u %co1:+[Q] w:* %i %a
select -set ones t:\$_DFF_??1_ t:\$_DFFE_??1?_ %u %co1:+[Q] w:* %i %a
select -write $scratch/gate.zeros @zeros @ones %co1:+[A] t:\$_NOT_ %i %co1:+[Y] w:* %i %a %u
select -write $scratch/gate.ones @ones @zeros %co1:+[A] t:\$_NOT_ %i %co1:+[Y] w:* %i %a %u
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
# Compares the modules gold and gate of two files. Arguments: a name for the results, the files, options
# of equiv_make. Results: all comparisons in NAME.all and NAME.cells, those that are not proven in NAME.left.
compare() {
  yosys_run "$1" <<END || return 1
read_rtlil $scratch/$2.il
read_rtlil $scratch/$3.il
equiv_make $4 gold gate equiv
hierarchy -top equiv
setattr -unset keep t:\$_BUF_
techmap
opt_clean
tee -o $scratch/$1.all equiv_status
select -write $scratch/$1.cells t:\$equiv
write_rtlil $scratch/$1.il
techmap -max_iter 1 -map $scratch/follow.v t:\$equiv
abc -g AND -script +strash;&get,-n;&fraig,-x,-C,1000;&sweep,-C,10000;&put;map
opt_merge
opt_clean
tee -o $scratch/$1.status equiv_status
write_rtlil $scratch/$1.next.il
END
  cells_left "$1.status" > "$scratch/$1.left"
}
# Tries what is left with a SAT solver, which can take very long. Arguments: the name, the seconds that it
# may take, and `undefined` if undefined values of the RTL must be taken into account, which is slower.
compare_rest() {
  if [ ! -s "$scratch/$1.left" ]; then return 0; fi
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
  # 143: it was stopped.
  case $code in 0) cells_left "$1.sat.status" > "$scratch/$1.left" ;; 143) ;; *) return 1 ;; esac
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
write_rtlil $scratch/recoded.il
$(keep_states)
$gates
$only_registers
$steps
rename gold gate
write_rtlil $scratch/codes_new.il
design -load original
$(wrap_states old "")
$(keep_states)
$gates
$only_registers
$steps
write_rtlil $scratch/codes_old.il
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
write_rtlil $scratch/gold.il
select -write $scratch/gold.wires gold/w:*
select -write $scratch/gold.ports gold/x:*
select -write $scratch/gold.outputs gold/o:*
select -write $scratch/gold.all_registers gold/t:\$_DFF* gold/t:\$_DLATCH* %u %co1:+[Q] w:* %i
END
  } | yosys_run ports; then say "problem:$(problem ports | head -n 1)"; problem ports; exit 96; fi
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
rename -hide w:* @registers a:lec_valid %u %d
select -write $scratch/gold.wires gold/w:*
$steps
write_rtlil $scratch/gold_ready.il
END
  then say "problem:$(problem names | head -n 1)"; problem names; exit 98; fi
  not_shared "$scratch/gate.wires" "$scratch/gold.wires" > "$scratch/gate.hidden"
  sed -n 's/^gold.\([^$]\)/gate\/\1/p' "$scratch/gold.registers" > "$scratch/gate.registers"
  awk 'FILENAME == ARGV[1] { registers[$0]; next } !($0 in registers) { sub(/^gold./, ""); print }' \
    "$scratch/gold.registers" "$scratch/shared.outputs" > "$scratch/logic.outputs"
  cat "$scratch/gold.registers" "$scratch/shared.outputs" | sort -u > "$scratch/points.names"
  # Some libraries only have registers with an inverted output. Those get inverted, so that they have the
  # value of the RTL. The initial value of 1, which no other register has, only serves to do that.
  if ! yosys_run ready <<END
read_rtlil $scratch/gate.il
cd gate
$(adapt_ports gate gold)
$(cat "$scratch/bits" "$scratch/state.bits")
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
$(buffer_outputs gate)
write_rtlil $scratch/gate_ready.il
$(awk '{
  state = $1 $2; valid = $1 ".valid" $2
  printf "cd gate\nrename %s %s\nadd -wire %s 1\nconnect -nomap -nounset -set %s %s\ncd ..\n", state, valid, state, state, valid }' "$scratch/state.names")
insbuf
write_rtlil $scratch/gate_valid.il
design -reset
read_rtlil $scratch/gold_ready.il
$(buffer_outputs gold)
write_rtlil $scratch/gold_valid.il
rename -hide a:lec_valid
write_rtlil $scratch/gold_ready.il
END
  then say "problem:$(problem ready | head -n 1)"; problem ready; exit 98; fi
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
techmap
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
  echo "$gates"
}
# The flows build multipliers and sums in different ways, and a SAT solver cannot prove for larger ones that
# they do the same. This is the way that has most in common with the netlist.
kind=plain
arithmetic() {
  case $kind in *booth*) echo booth ;; esac
  echo alumacc
  case $kind in *tree*) echo arith_tree ;; esac
}
choose_arithmetic() {
  like_synthesis | prepare || exit
  if ! grep -q 'cell \$\(mul\|add\|sub\) ' "$scratch/proc.il"; then return; fi
  if ! compare plain gold_valid gate_valid || [ ! -s "$scratch/plain.left" ]; then return; fi
  say "step:Looking for the kind of arithmetic that the netlist has..."
  best=plain
  kinds=booth
  if ! "$yosys" -p 'help arith_tree' 2>&1 | grep -q 'No such command'; then kinds='tree booth booth_tree'; fi
  for kind in $kinds; do
    case $kind in booth*) if ! grep -q 'cell \$mul ' "$scratch/proc.il"; then continue; fi ;; esac
    like_synthesis | prepare || exit
    if compare "$kind" gold_valid gate_valid && [ "$(count_lines "$kind.left")" -lt "$(count_lines "$best.left")" ]; then
      best=$kind
      if [ ! -s "$scratch/$kind.left" ]; then return; fi
    fi
  done
  kind=$best
  like_synthesis | prepare || exit
}

# Compares with Yosys. Result: the signals that are not proven in unproven.names. Arguments: a name, the
# seconds that the SAT solver may take, and those for undefined values.
prove_with_yosys() {
  if ! compare "$1" gold_valid gate_valid || ! compare_rest "$1" "$2" || { [ -n "$3" ] && ! compare_rest "$1" "$3" undefined; }; then
    say "problem:$(problem "$1" "$1.sat" | head -n 1)"; problem "$1" "$1.sat"; exit 98
  fi
  sed -n 's/^Presumably equivalent wires: .* -> //p' "$scratch/$1.log" > "$scratch/$1.compared"
  # What has not been compared is not proven either.
  awk 'FILENAME == ARGV[1] { left[$1]; next }
    FILENAME == ARGV[2] { compared[$0]; next }
    FILENAME == ARGV[3] { sub(/^gold./, ""); if (!($0 in compared)) print; next }
    $1 == "Unproven" { cell = "equiv/" $3; sub(/:$/, "", cell); if (cell in left) { sub(/^\\/, "", $4); sub(/_gold$/, "", $4); print $4 } }
    ' "$scratch/$1.left" "$scratch/$1.compared" "$scratch/points.names" "$scratch/$1.all" |
    sed 's/\.valid\(\[[0-9]*\]\)$/\1/' | sort -u > "$scratch/$1.names"
  # The attempt that proves the most counts.
  if [ "$engine" != yosys_equiv ] || [ "$(count_lines "$1.names")" -lt "$(count_lines unproven.names)" ]; then
    engine=yosys_equiv; attempt=$1
    checked=$(count_lines "$1.cells")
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
write_rtlil $scratch/small_gold.il
design -reset
read_rtlil $scratch/small.il
delete gold
write_rtlil $scratch/small_gate.il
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
  checked=$(count_lines eqy.compared)
  : > "$scratch/unproven.names"
}

choose_arithmetic
engine=; checked=0; attempt=
: > "$scratch/unproven.names"
# EQY does not know macros, and takes too long for thousands of points.
eqy=
points=$(count_lines points.names)
if [ ! -s "$scratch/boxes" ] && [ "$points" -le 2500 ]; then eqy=$(find_eqy); fi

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

# Tells real differences from those that are only hard to prove, for some of the signals: looks for values
# of the inputs and registers that lead to different values.
: > "$scratch/different"
if [ -s "$scratch/unproven.names" ] && [ -s "$scratch/equiv.il" ]; then
  say "step:Looking for inputs that show the difference..."
  grep -v '^\$' "$scratch/unproven.names" | head -n 20 > "$scratch/suspects"
  yosys_run difference 100 <<END
read_rtlil $scratch/equiv.il
setattr -set keep 1 w:*_gold w:*_gate
techmap -max_iter 1 -map $scratch/follow.v t:\$equiv
delete t:\$equiv
cd equiv
$(awk -v prefix="$scratch/difference." '{
  print "tee -o " prefix NR " sat -timeout 5 -tempinduct -tempinduct-inductonly -maxsteps 1 -prove " $0 "_gold " $0 "_gate" }' "$scratch/suspects")
END
  number=0
  while read -r name; do
    number=$((number + 1))
    if grep -q 'proof failed' "$scratch/difference.$number" 2>/dev/null; then echo "$name" >> "$scratch/different"; fi
  done < "$scratch/suspects"
fi

# Ports of only one of the designs have not been compared.
awk 'FILENAME == ARGV[1] { other[$0]; next } !($0 in other)' "$scratch/gate.names" "$scratch/gold.names" > "$scratch/no.port"
extra=$(awk 'FILENAME == ARGV[1] { other[$0]; next } !($0 in other)' "$scratch/gold.names" "$scratch/gate.names" | head -n 5 | tr '\n' ' ')
if [ -n "$extra" ]; then say "note:Only the netlist has these ports: $extra"; fi

awk '
  FILENAME == ARGV[1] { missing[$0]; print $0 "|The netlist has no such port."; next }
  FILENAME == ARGV[2] { different[$0]; next }
  { is_register = sub(/^\$missing\./, "") }
  $0 in missing { next }
  is_register { print $0 "|The netlist has no register of this name."; next }
  $0 in different { print $0 "|The netlist gives another value than the RTL for some values of the inputs and registers."; next }
  { print $0 "|It could not be proven that the netlist does the same as the RTL here." }
  ' "$scratch/no.port" "$scratch/different" "$scratch/unproven.names" > "$scratch/mismatches"
checked=$((checked + $(count_lines no.port)))

report=$(writable_dir "$(dirname "$LEC_REPORT")") || exit 94
report=$report/$(basename "$LEC_REPORT")
{
  echo "Formal equivalence check of $LEC_TOP"
  echo
  echo "Netlist:     $LEC_NETLIST"
  echo "Tool:        $("$yosys" -V 2>/dev/null | head -n 1)"
  echo "Engine:      $engine"
  echo "Compared:    $checked signals (bits of registers and outputs)"
  echo "Not proven:  $(count_lines mismatches)"
  echo "Result:      $(if [ -s "$scratch/mismatches" ] || [ "$checked" = 0 ]; then echo FAIL; else echo PASS; fi)"
  if [ -s "$scratch/mismatches" ]; then echo; sed 's/|/: /; s/^/  /' "$scratch/mismatches"; fi
  for log in "$scratch/$attempt.out" "$scratch/$attempt.log" "$scratch/$attempt.sat.log"; do
    if [ -s "$log" ]; then echo; echo "---- $(basename "$log") ----"; grep -v '^ *Unproven \$equiv' "$log"; fi
  done
} > "$report" || exit 94

head -n 200 "$scratch/mismatches" | while read -r line; do say "mismatch:$line"; done
if [ -s "$scratch/mismatches" ] && [ -s "$scratch/states.note" ]; then say "$(cat "$scratch/states.note")"; fi
say "engine:$engine"
say "checked:$checked"
say "unproven:$(count_lines mismatches)"
say "report:$report"
