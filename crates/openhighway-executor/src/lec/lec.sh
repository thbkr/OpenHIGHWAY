# Proves with Yosys, and EQY if it is installed, that a netlist does the same as the RTL. Variables:
#
# LEC_TOP      Name of the design in both.
# LEC_PORTS    What the ports of a chip are for that has them declared as `inout`: NAME=input or NAME=output. The
#              others are found out.
# LEC_NETLIST  The netlist.
# LEC_READ     Commands of Yosys that read the RTL.
# LEC_LIBS     Liberty files or empty modules of the macros, which are black boxes.
# LEC_MACROS   Names of all macros of the project.
# LEC_DEFINED  Those that the RTL has a module for: NAME=FILE with a file as above, or NAME= without one.
# LEC_HIERARCHICAL  Whether those are black boxes as well, if the netlist has the macro.
# LEC_GUIDANCE Files that may tell how the synthesis has coded the states of state machines, the best one first.
#              They may have wildcards. Empty if that is not wanted.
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
  cat > "$scratch/$1.ys"
  run_limited "$2" "$yosys" -ql "$scratch/$1.log" "$scratch/$1.ys" < /dev/null > "$scratch/$1.out" 2>&1
}
# Runs a program. Arguments: like the second one above, and the command.
run_limited() {
  seconds_left=$1; shift
  rm -f "$scratch/stopped"
  "$@" &
  process=$!
  if [ -n "$seconds_left" ]; then stop_after "$seconds_left" "$process"; fi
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
# Lists what is part of a combinational loop in NAME.loops. The proofs take any value there that fits, so they
# could also prove what is wrong.
list_loops() { printf 'scc -select\nselect -write %s/%s.loops\nselect -clear\n' "$scratch" "$1"; }
# Lists the inputs that clock registers of the RTL in gold.clocks, and registers whose output is a clock in gold.derived.
flip_flops='$_DFF_P_,$_DFF_PP0_,$_DFF_PP1_,$_DFFSR_PPP_'
list_clocks() {
  echo "select -set clocks t:\$_DFF* %ci1:+[C] w:* %i %ci*:-$flip_flops
select -write $scratch/gold.clocks @clocks i:* %i
select -write $scratch/gold.derived @clocks t:\$_DFF* %co1:+[Q] w:* %i %i"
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

# The RTL may also have a module for a macro. It is not part of the comparison if the netlist has the macro, which
# has been verified by itself. The synthesis may also have used the module instead of the macro.
libs=$LEC_LIBS
boxed=; emptied=
: > "$scratch/inside"
for word in $LEC_DEFINED; do
  name=${word%%=*}
  uses=$(awk -v name="$name" '
    { word = $1; sub(/^\\/, "", word); sub(/\(.*/, "", word) }
    word == name { is_used = 1 }
    word == "module" { word = $2; sub(/^\\/, "", word); sub(/\(.*/, "", word); if (word == name) is_defined = 1 }
    END { print (is_used ? "used" : "") (is_defined ? "defined" : "") }' "$LEC_NETLIST" 2>/dev/null)
  case $LEC_HIERARCHICAL,$uses in
    1,?* | ,used)
      boxed="$boxed =$name"
      case $LEC_READ in
        # Its instances also set constants of the module, which only its own empty modules know.
        read_slang*) LEC_READ="read_slang --blackboxed-module $name ${LEC_READ#read_slang }" ;;
        *)
          if [ -n "${word#*=}" ]; then libs="$libs ${word#*=}"
          else emptied="$emptied =$name =\$paramod*\\$name =\$paramod*\\$name\\*"; fi ;;
      esac ;;
    1,) echo "$name" >> "$scratch/inside" ;;
  esac
done
if [ -n "$emptied" ]; then emptied="blackbox$emptied"; fi
if [ -n "$boxed" ]; then boxed="delete$boxed"; fi

macros=
for lib in $libs; do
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
          if ($0 ~ /(^|[{;[:space:]])direction[ \t]*:/) {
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
$emptied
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

# A chip often declares the ports of all its pads as `inout`, whatever they are for. The proofs would compare such a
# port like an output. Nothing drives a clock that comes in there, so it would always be 0, no register would ever
# change, and every netlist would be right. This finds out what each `inout` port is for, and also each such pin of a
# macro: an output if anything of the design drives it, and an input otherwise. If a macro drives a port, the pin of
# the macro is the input, and may have any value, and the port the output that has to get it. The RTL decides, and
# the netlist gets the same directions.
# Arguments: `gold` or `gate`, and the name of its file, without .il. Result: the file, without `inout` ports, and
# NAME.directions with each port. For the netlist, `driven` has the inputs that it drives.
set_directions() {
  yosys_run "$1.bits" <<END || return 1
read_rtlil $scratch/$2.il
cd $1
select -set both i:* o:* %i
splitnets -ports @both
opt_clean
select -write $scratch/$1.both i:* o:* %i
$write $scratch/$1.split.il
splitnets -ports
opt_clean
select -write $scratch/$1.driven t:* %co1 w:* %i
$write $scratch/$1.bits.il
END
  if [ "$1" = gold ]; then given=; else given=$scratch/gold.directions; fi
  : > "$scratch/driven"
  sort "$scratch/$1.both" | awk -v ports="$LEC_PORTS" -v given="$given" -v wrong="$scratch/driven" -v module="\\\\$1" '
    BEGIN {
      count = split(ports, words, " ")
      for (i = 1; i <= count; i++) { at = index(words[i], "="); planned[substr(words[i], 1, at - 1)] = substr(words[i], at + 1) }
      while (given != "" && (getline line < given) > 0) { split(line, words, " "); fixed[words[1]] = words[2] }
      count = 0
    }
    function plain(name) { sub(/^\\/, "", name); return name }
    # What is connected to each other is a net, and has a driver, if there is one.
    function root(name) { while (name in parent) name = parent[name]; return name }
    # The bits of one side of a connection. Defined constants are drivers.
    function bits_of(text, bits,   words, n, i, k, value, size) {
      n = split(text, words, " "); k = 0
      for (i = 1; i <= n; i++) {
        if (words[i] == "{" || words[i] == "}") continue
        if (words[i] !~ /^[0-9]+\047/) { bits[++k] = plain(words[i]); continue }
        size = words[i] + 0; value = words[i]; sub(/^[0-9]+\047/, "", value)
        for (; size > 0; size--) { bits[++k] = value ~ /^[01]/ ? "=" : ""; value = substr(value, 2) }
      }
      return k
    }
    FILENAME == ARGV[1] { sub(/^[^\/]*\//, ""); is_top[$0]; next }
    FILENAME == ARGV[2] { sub(/^[^\/]*\//, ""); driven[$0]; next }
    FILENAME == ARGV[3] {
      if ($1 == "module") is_own = $2 == module
      else if (!is_own) next
      else if ($1 == "cell") in_cell = 1
      else if ($1 == "end") { if (in_cell) in_cell = 0; else is_own = 0 }
      else if ($1 == "wire" && / input [0-9]/) direction[plain($NF)] = "input"
      else if ($1 == "wire" && / output [0-9]/) direction[plain($NF)] = "output"
      else if ($1 == "connect" && !in_cell) {
        text = $0; sub(/^ *connect +/, "", text)
        end = text ~ /^\{/ ? index(text, "}") : index(text, " ")
        n = bits_of(substr(text, 1, end), left); bits_of(substr(text, end + 1), right)
        for (i = 1; i <= n; i++) {
          if (right[i] == "=") driven[left[i]]
          else if (right[i] != "" && root(left[i]) != root(right[i])) parent[root(left[i])] = root(right[i])
        }
      }
      next
    }
    { sub(/^[^\/]*\//, ""); names[++count] = $0; word = $0; sub(/\[[0-9]*\]$/, "", word); is_port[$0] = $0 in is_top || word in is_top }
    function set(name, wanted) {
      direction[name] = wanted
      if (wanted == "input") has_driver[root(name)]
    }
    END {
      for (name in driven) has_driver[root(name)]
      for (name in direction) if (direction[name] == "input") has_driver[root(name)]
      for (i = 1; i <= count; i++) if (names[i] in fixed) {
        if (fixed[names[i]] == "input" && root(names[i]) in has_driver) print names[i] > wrong
        set(names[i], fixed[names[i]])
      }
      # Inputs of the chip, then the pins of macros, then all other ports.
      for (step = 1; step <= 3; step++) for (i = 1; i <= count; i++) {
        name = names[i]
        if (name in direction || (step == 1 && planned[name] != "input") || (step == 2 && is_port[name])) continue
        set(name, root(name) in has_driver ? "output" : "input")
      }
      for (name in direction) print name, direction[name]
    }' "$scratch/$1.tops" "$scratch/$1.driven" "$scratch/$1.bits.il" - > "$scratch/$1.directions"
  awk -v module="\\\\$1" '
    FILENAME == ARGV[1] { direction["\\" $1] = $2; next }
    $1 == "module" { is_own = $2 == module }
    is_own && $1 == "wire" && $NF in direction { sub(/ inout /, " " direction[$NF] " ") }
    { print }' "$scratch/$1.directions" "$scratch/$1.split.il" > "$scratch/$1.set.il"
  # What was connected to such a port may be driven from the other side now.
  yosys_run "$1.set" <<END
read_rtlil $scratch/$1.set.il
opt_clean
$write $scratch/$2.il
select -write $scratch/$1.outputs $1/o:*
END
}
has_inout() { awk -v module="\\\\$1" '$1 == "module" { is_own = $2 == module } is_own && $1 == "wire" && / inout [0-9]/ { found = 1; exit } END { exit !found }' "$scratch/$2.il"; }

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
$boxed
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
$(list_loops gate)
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
if has_inout gold proc || has_inout gate gate; then
  if ! set_directions gold proc; then say "problem:$(problem gold.bits gold.set | head -n 1)"; problem gold.bits gold.set; exit 96; fi
  if ! set_directions gate gate; then say "problem:$(problem gate.bits gate.set | head -n 1)"; problem gate.bits gate.set; exit 97; fi
fi
touch "$scratch/driven"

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
# Tries what is left with a SAT solver, which can take very long. Registers that only one design has may have
# any value, since the solver takes for granted that the designs begin with the same outputs. Arguments: the name, the
# seconds that it may take, and `undefined` if undefined values of the RTL must be taken into account, which is slower.
compare_rest() {
  free='select -set compared t:$equiv %ci1:+[A,B] %ci1:+[Q]
delete t:$_FF_ @compared %d'
  # Both designs are made from the RTL there, and read their registers through a check of the state.
  if [ "$1" = codes ]; then free=; fi
  if [ ! -s "$scratch/$1.left" ] || [ ! -e "$scratch/$1.next.il" ]; then return 0; fi
  if [ -z "$3" ]; then
    yosys_run "$1.sat" "$2" <<END
read_rtlil $scratch/$1.next.il
$free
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
$free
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

# Finds out how the design starts. Result: lines with `clock` and an input, or with `reset`, an input, and its
# active value. Resets that wait for a clock edge only count if there are no others.
find_resets() {
  yosys_run start 60 <<END || return 1
read_rtlil $scratch/proc.il
opt_dff
opt_clean
$write $scratch/start.il
END
  awk '
    # `\rst [1]` is `rst[1]`.
    function input_of(text) { sub(/^\\/, "", text); sub(/ \[/, "[", text); word = text; sub(/\[[0-9]+\]$/, "", word); return text in inputs || word in inputs ? text : "" }
    $1 == "module" { is_gold = $2 == "\\gold" }
    !is_gold { next }
    $1 == "wire" && / input [0-9]/ { name = $NF; sub(/^\\/, "", name); inputs[name]; next }
    $1 == "cell" { is_register = $2 ~ /^\$_?(a|al|s)?(dff|dlatch)/; split("", active); split("", port); next }
    is_register && $1 == "parameter" && $2 ~ /_POLARITY$/ { name = $2; gsub(/\\|_POLARITY/, "", name); active[name] = $3 ~ /1$/; next }
    is_register && $1 == "connect" { name = substr($2, 2); $1 = $2 = ""; sub(/^ +/, ""); port[name] = $0; next }
    is_register && $1 == "end" {
      is_register = 0
      if ((name = input_of(port["CLK"])) != "") clocks[name]
      if ((name = input_of(port["ARST"])) != "") at_once[name, active["ARST"]]++
      if ((name = input_of(port["SRST"])) != "") with_clock[name, active["SRST"]]++
    }
    # The most common value counts, and of those that need a clock the most common input, unless it is named like a reset.
    function add(count,   key, field, most, best) {
      for (key in count) { split(key, field, SUBSEP); if (count[key] > most[field[1]]) { most[field[1]] = count[key]; resets[field[1]] = field[2] } }
    }
    END {
      add(at_once)
      for (name in resets) is_any = 1
      if (!is_any) {
        add(with_clock)
        for (name in resets) { n = with_clock[name, resets[name]]; if (n > most) { most = n; best = name } }
        for (name in resets) if (name != best && tolower(name) !~ /rst|reset|clr|clear/) delete resets[name]
      }
      for (name in clocks) print "clock", name
      for (name in resets) if (!(name in clocks)) print "reset", name, resets[name]
    }' "$scratch/start.il" > "$scratch/start"
}
# Proves signals over time with PDR of ABC. That finds out by itself which states the designs can be in, so that
# registers do not need a counterpart, such as those of a state machine whose states have other codes. The designs
# start with any values in all registers, and get 8 cycles of a reset. After that, the signals must be the same in
# each cycle, whatever the inputs are. Registers far from the signals may have any value in every cycle, which
# makes the proof harder, but never wrong. Arguments: a name like that of compare, and the seconds that it may take.
prove_over_time() {
  if [ ! -s "$scratch/$1.left" ] || [ -e "$scratch/$1.stopped" ] || [ "$(count_lines "$1.left")" -gt 200 ]; then return 0; fi
  abc=$(find_abc) || return 0
  if [ ! -e "$scratch/start" ] && ! find_resets; then : > "$scratch/start"; fi
  ends=$(($(date +%s) + $2))
  # Lines with a number, the cell, and what it compares.
  awk '
    FILENAME == ARGV[1] { left[$1]; next }
    $1 == "cell" { cell = $2 == "$equiv" && ("equiv/" $3) in left ? "equiv/" $3 : "" }
    cell != "" && $1 == "connect" { name = $2; $1 = $2 = ""; gsub(/ /, ""); net[name] = $0 }
    cell != "" && $1 == "end" { print ++n, cell, net["\\A"], net["\\B"]; cell = "" }
    ' "$scratch/$1.left" "$scratch/$1.il" > "$scratch/$1.wanted"
  # The logic in front of the signals, with the registers that lead to them in this number of steps.
  depths='1 3 all'; last=
  yosys_run "$1.cones" "$2" <<END || return 0
read_rtlil $scratch/$1.il
techmap -max_iter 1 -map $scratch/follow.v t:\$equiv
delete t:\$equiv
cd equiv
delete -port o:*
$(awk '{ for (i = 3; i <= 4; i++) printf "add -output lec_%s%s 1\nconnect -nomap -nounset -set lec_%s%s %s\n", i == 3 ? "a" : "b", $1, i == 3 ? "a" : "b", $1, $i }' "$scratch/$1.wanted")
design -save signals
$(for depth in $depths; do
    echo 'select -set cone o:* %ci*:-$_FF_'
    if [ $depth = all ]; then echo 'select -set cone @cone %ci*'
    else for _ in $(seq $depth); do echo 'select -set cone @cone %ci2:+$_FF_ %ci*:-$_FF_'; done; fi
    echo "delete t:\$_FF_ @cone %d
opt_clean -purge
setundef -undriven -anyseq
opt_clean -purge
select -write $scratch/$1.inputs.$depth i:*
select -write $scratch/$1.registers.$depth t:\$_FF_
$write $scratch/$1.cone.$depth.il
design -load signals
cd equiv"
  done)
END
  for depth in $depths; do
    # Everything has been tried already.
    if [ -n "$last" ] && cmp -s "$scratch/$1.registers.$depth" "$scratch/$1.registers.$last"; then continue; fi
    last=$depth
    awk '
      FILENAME == ARGV[1] { if ($1 == "clock") is_clock[$2]; else value[$2] = $3; next }
      FILENAME == ARGV[2] {
        name = $0; sub(/^[^\/]*\//, "", name); head = head ", input \\" name " "
        start = name in is_clock ? "!count[0]" : name in value ? "1\047b" value[name] : ""
        ports = ports ",\n    .\\" name " (" (start == "" ? "" : "count[3] ? ") "\\" name " " (start == "" ? "" : ": " start) ")"; next
      }
      {
        head = head ", output lec_differs" $1; wires = wires ", a" $1 ", b" $1
        ports = ports sprintf(",\n    .lec_a%s(a%s), .lec_b%s(b%s)", $1, $1, $1, $1)
        differs = differs sprintf("  assign lec_differs%s = count[3] & (a%s ^ b%s);\n", $1, $1, $1)
      }
      END {
        printf "module lec_time(%s);\n  (* init = 4\047d0 *) wire [3:0] count;\n", substr(head, 3)
        print "  \\$ff #(.WIDTH(4)) counter (.D(count[3] ? count : count + 4\047d1), .Q(count));"
        printf "  wire %s;\n  equiv cone (%s);\n%sendmodule\n", substr(wires, 3), substr(ports, 3), differs
      }' "$scratch/start" "$scratch/$1.inputs.$depth" "$scratch/$1.wanted" > "$scratch/$1.time.v"
    seconds=$((ends - $(date +%s)))
    if [ "$seconds" -lt 1 ]; then return 0; fi
    yosys_run "$1.time" "$seconds" <<END || return 0
read_rtlil $scratch/$1.cone.$depth.il
read_verilog -icells $scratch/$1.time.v
hierarchy -top lec_time
flatten
techmap
opt_clean -purge
aigmap
write_aiger -zinit -symbols -map $scratch/$1.time.map $scratch/$1.time.aig
END
    seconds=$((ends - $(date +%s)))
    if [ "$seconds" -lt 1 ]; then return 0; fi
    run_limited $((seconds + 10)) "$abc" -c "read_aiger $scratch/$1.time.aig; pdr -a -T $seconds; print_status" < /dev/null > "$scratch/$1.time.out" 2>&1
    # Outputs are numbered from 0 there.
    awk '
      FILENAME == ARGV[1] { if ($1 == "output" && $4 ~ /^lec_differs/) number[$2] = substr($4, 12); next }
      FILENAME == ARGV[2] { cell[$1] = $2; next }
      $1 == "Proved" && $2 == "output" && $3 in number { print cell[number[$3]] }
      ' "$scratch/$1.time.map" "$scratch/$1.wanted" "$scratch/$1.time.out" | sort -u > "$scratch/$1.new"
    cat "$scratch/$1.new" >> "$scratch/$1.over_time"
    for list in left wanted; do
      awk -v field=$([ $list = left ]; echo $((1 + $?))) 'FILENAME == ARGV[1] { proven[$1]; next } !($field in proven)' "$scratch/$1.new" "$scratch/$1.$list" > "$scratch/filtered"
      mv "$scratch/filtered" "$scratch/$1.$list"
    done
    if [ ! -s "$scratch/$1.left" ]; then return 0; fi
  done
}

# What the synthesis has said about the states of state machines, like in a file of `fsm_recode -encfile`: a line
# `.fsm`, the module and the signal for each one, and lines `.map` with an old code and the new one. The last line
# is `complete` if there are no other ones whose codes have changed.
find_guidance() {
  for files in $LEC_GUIDANCE; do
    log=$(ls -t $files 2>/dev/null | head -n 1)
    # A file of Yosys is empty if it has not changed any codes.
    case $log in *.fsm) is_file=1; break ;; esac
    if [ -s "$log" ]; then is_file=0; break; fi
    log=
  done
  # Something else has made the netlist after that.
  netlist=${LEC_NETLIST%/*}/1_2_yosys.v
  if [ -z "$log" ] || { [ "${log##*.}" = txt ] && [ "$netlist" -nt "$log" ]; }; then log=; return 1; fi
  awk -v is_file="$is_file" '
    is_file { if ($1 == ".fsm" || $1 == ".map") print; next }
    /^Recoding FSM / {
      # The name of the cell has the one of the signal, and a number.
      name = $0; sub(/^Recoding FSM [^$]*\$fsm\$\\?/, "", name); module = name
      sub(/\$[0-9]+\047 from module .*/, "", name)
      sub(/.*\047 from module [`\047]\\?/, "", module); sub(/\047 using .*/, "", module)
      print ".fsm", module, name; in_codes = 1; next
    }
    in_codes && $2 == "->" && NF == 3 { print ".map", $1, $3; next }
    /^  mapping/ { next }
    { in_codes = 0 }
    / Executing Verilog backend/ { is_whole = 1 }
    END { if (is_file || is_whole) print "complete" }' "$log" > "$scratch/guidance"
  [ -s "$scratch/guidance" ]
}
# Finds the state machines of the RTL in that. In a netlist with a hierarchy, a machine is in each instance of its module.
# Results: `guided` like the file of Yosys, with the names of the flat design, and `states` with the codes of the
# netlist. Machines that Yosys codes in another way here are in `coded`, with a number and the type of the register. In
# proc.il, that has the name lec_state and the number. Those whose codes the synthesis has not changed are in `unchanged`.
follow_guidance() {
  awk -v top="$LEC_TOP" '
    function plain(name) { sub(/^\\/, "", name); return name }
    FILENAME == ARGV[1] {
      if ($1 == "module") module = plain($2)
      else if ($1 == "cell" && $2 ~ /^\\|^\$paramod/) { n = ++cells[module]; type[module, n] = plain($2); instance[module, n] = plain($3) }
      next
    }
    $1 == ".fsm" { m++; module = $2; signal = $3; of[module] = of[module] " " m; name[m] = plain(signal); next }
    $1 == ".map" { codes[m]++; old[m, codes[m]] = $2; new[m, codes[m]] = $3; next }
    $1 == "complete" { is_complete = 1 }
    function visit(module, path,   i, n, list, m, k) {
      n = split(of[module], list, " ")
      for (i = 1; i <= n; i++) {
        m = list[i]; is_found[m]
        # A machine can be coded twice.
        k = path name[m]
        if (k in last) last[k] = last[k] " " m
        else { last[k] = m; order[++count] = k }
      }
      for (i = 1; i <= cells[module]; i++) visit(type[module, i], path instance[module, i] ".")
    }
    function filled(code) { gsub(/-/, "0", code); return code }
    END {
      visit(top, "")
      for (i = 1; i <= m; i++) if (!(i in is_found)) is_complete = 0
      for (i = 1; i <= count; i++) {
        k = order[i]; n = split(last[k], list, " "); size = codes[list[1]]; text = ""
        for (c = 1; c <= size; c++) {
          code = new[list[1], c]
          for (j = 2; j <= n; j++) if (codes[list[j]]) {
            found = ""
            for (d = 1; d <= codes[list[j]]; d++) if (filled(old[list[j], d]) == filled(code)) found = new[list[j], d]
            code = found
          }
          if (code == "") text = "none"
          if (text != "none") text = text ".map " old[list[1], c] " " code "\n"
        }
        if (text == "none") is_complete = 0
        else if (size) printf ".fsm %s %s\n%s", top, k, text
      }
      if (is_complete) print "complete"
    }' "$scratch/rtl.il" "$scratch/guidance" > "$scratch/guided.all"
  grep -v '^complete$' "$scratch/guided.all" > "$scratch/guided"
  mv "$scratch/states" "$scratch/states.own"
  # Which register has a state, and how many bits.
  awk '
    $1 == "module" { is_gold = $2 == "\\gold" }
    is_gold && $1 == "cell" { type = $2; split("", port); next }
    is_gold && $1 == "connect" && ($2 == "\\Q" || $2 == "\\D") { port[$2] = NF == 3 ? $3 : ""; next }
    is_gold && $1 == "wire" { width[$NF] = $2 == "width" ? $3 : 1; next }
    $1 == "end" { if ((type == "$dff" || type == "$adff") && port["\\Q"] ~ /^\\/) print substr(port["\\Q"], 2), width[port["\\Q"]], type; type = "" }
    ' "$scratch/proc.il" > "$scratch/state.registers"
  awk -v prefix="$scratch" '
    FILENAME == ARGV[1] { width[$1] = $2; type[$1] = $3; next }
    $1 == ".fsm" {
      k = $3
      if (FILENAME == ARGV[2]) { is_own[k]; if (!(k in seen)) order[++count] = k; seen[k] } else { is_guided[k]; if (!(k in seen)) order[++count] = k; seen[k] }
      next
    }
    $1 == ".map" {
      if (FILENAME == ARGV[2]) own[k] = own[k] $0 "\n"; else { guided[k] = guided[k] $0 "\n"; bits[k] = length($2) }
      next
    }
    $1 == "complete" { is_complete = 1 }
    END {
      for (i = 1; i <= count; i++) {
        k = order[i]
        if (k in is_guided) {
          # The order of the codes does not matter.
          is_same = own[k] != "" && length(own[k]) == length(guided[k])
          n = split(guided[k], line, "\n")
          for (j = 1; j < n; j++) if (index("\n" own[k], "\n" line[j] "\n") == 0) is_same = 0
          if (is_same) { print k > (prefix "/guided.names"); printf ".fsm gold %s\n%s", k, own[k]; machines++; continue }
          if (width[k] == bits[k]) {
            print ++coded, type[k], k > (prefix "/coded")
            print k > (prefix "/guided.names"); printf ".fsm gold %s\n%s", k, guided[k]; machines++; continue
          }
          # The synthesis has seen another register there.
          if (!(k in is_own)) continue
        } else if (is_complete && own[k] != "") { print k > (prefix "/unchanged"); print k > (prefix "/guided.names"); continue }
        printf ".fsm gold %s\n%s", k, own[k]
      }
    }' "$scratch/state.registers" "$scratch/states.own" "$scratch/guided.all" > "$scratch/states"
}
touch "$scratch/coded" "$scratch/unchanged" "$scratch/guided.names" "$scratch/guided"
if [ -n "$LEC_GUIDANCE" ] && find_guidance; then
  follow_guidance
  if [ -s "$scratch/guided.names" ]; then say "step:The synthesis tells the codes of $(grep -c . "$scratch/guided.names") state machines, in $log."; fi
fi
# Gives a state other codes than Yosys would.
if [ -s "$scratch/coded" ]; then
  awk '
    FILENAME == ARGV[1] { number["\\" $3] = $1; next }
    $1 == "module" { is_gold = $2 == "\\gold" }
    !in_cell && $1 == "cell" && is_gold && ($2 == "$dff" || $2 == "$adff") { in_cell = 1; head = $0; text = ""; type = $2; n = 0; next }
    in_cell {
      if ($1 == "connect" && $2 == "\\Q" && NF == 3 && $3 in number) n = number[$3]
      if ($1 != "end") { text = text $0 "\n"; next }
      if (n) print "  cell " type " \\lec_state" n; else print head
      printf "%s", text; in_cell = 0
    }
    { print }' "$scratch/coded" "$scratch/proc.il" > "$scratch/proc.il.new"
  mv "$scratch/proc.il.new" "$scratch/proc.il"
  awk -v prefix="$scratch/code" '
    FILENAME == ARGV[1] { number[$3] = $1; type[$3] = $2; next }
    $1 == ".fsm" { if (n) finish(); n = $3 in number ? number[$3] : 0; kind = type[$3]; next }
    n && $1 == ".map" {
      width = length($2); bits = length($3); code = $3; gsub(/-/, "0", code); count++
      mask = $3; gsub(/[01]/, "1", mask); gsub(/-/, "0", mask)
      to = to sprintf(" | ({%d{D == %d\047b%s}} & %d\047b%s)", bits, width, $2, bits, code)
      from = from sprintf(" | ({%d{(code & %d\047b%s) == %d\047b%s}} & %d\047b%s)", width, bits, mask, bits, code, width, $2)
      reset = reset sprintf("ARST_VALUE == %d\047b%s ? %d\047b%s : ", width, $2, bits, code)
    }
    function finish(   file, has_reset) {
      file = prefix n ".v"; has_reset = kind == "$adff"
      printf "module \\%s (CLK, %sD, Q);\n  parameter WIDTH = 1; parameter CLK_POLARITY = 1;\n", kind, has_reset ? "ARST, " : "" > file
      if (has_reset) printf "  parameter ARST_POLARITY = 1; parameter ARST_VALUE = 0; input ARST;\n" > file
      printf "  input CLK; input [WIDTH-1:0] D; output [WIDTH-1:0] Q;\n  (* fsm_encoding = \"none\" *) wire [%d:0] \\_TECHMAP_REPLACE_.code ;\n", bits - 1 > file
      printf "  wire [%d:0] code = \\_TECHMAP_REPLACE_.code ;\n", bits - 1 > file
      printf "  \\%s #(.WIDTH(%d), .CLK_POLARITY(CLK_POLARITY)", kind, bits > file
      if (has_reset) printf ", .ARST_POLARITY(ARST_POLARITY), .ARST_VALUE(%s%d\047b0)", reset, bits > file
      printf ") _TECHMAP_REPLACE_ (.CLK(CLK), %s.D(%s), .Q(\\_TECHMAP_REPLACE_.code ));\n", has_reset ? ".ARST(ARST), " : "", substr(to, 4) > file
      printf "  assign Q = %s;\nendmodule\n", substr(from, 4) > file
      close(file); to = from = reset = ""
    }
    END { if (n) finish() }' "$scratch/coded" "$scratch/states"
fi
# Commands that give the state machines the codes of the netlist.
recode() {
  sed 's/^/setattr -set fsm_encoding "none" w:/' "$scratch/unchanged"
  while read -r number _ name; do
    printf 'cd gold\ntechmap -max_iter 1 -map %s c:lec_state%s\nrename %s $lec_old.%s\nrename lec_state%s.code %s\ncd ..\n' \
      "$scratch/code$number.v" "$number" "$name" "$name" "$number" "$name"
  done < "$scratch/coded"
  echo fsm
}

# The synthesis gives the states of state machines other codes, mostly with one bit per state. The codes
# of Yosys are the same here. Bits may only have the name of an output that they drive.
if ! yosys_run aliases <<END
read_rtlil $scratch/proc.il
$(recode)
splitnets -ports
opt_clean
$(awk -v prefix="$scratch/alias" '
  $1 == ".fsm" { name = $3; n++; is_first = 1 }
  $1 == ".map" && is_first { is_first = 0; for (i = 0; i < length($3); i++) print "select -write " prefix "." n "." i " w:" name "[" i "] %a" }' "$scratch/states")
END
then say "problem:$(problem aliases | head -n 1)"; problem aliases; exit 96; fi
awk -v prefix="$scratch" '
  FILENAME == ARGV[1] { is_guided[$0]; next }
  FILENAME == ARGV[2] {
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
      # If the synthesis has told that, the names do not matter.
      if (name[m] in is_guided) is_recoded = 1
      if (!is_recoded) { print name[m] >> (prefix "/unchanged"); continue }
      print m, name[m] > (prefix "/recoded")
      for (i = 0; i < after; i++) if ((found = find_bit(m, i)) != "" && found != name[m] "[" i "]") {
        bit = name[m] "[" i "]"; printf "add -wire %s 1\nconnect -nomap -nounset -set %s %s\n", bit, bit, found > (prefix "/state.bits")
        print "gate/" bit > (prefix "/state.wires")
      }
      file = prefix "/old" m ".v"; wrap(m, old, "$dff", "", file); wrap(m, old, "$adff", "ARST, ", file); close(file)
      file = prefix "/new" m ".v"; wrap(m, new, "$dff", "", file); wrap(m, new, "$adff", "ARST, ", file); close(file)
    }
  }' "$scratch/guided.names" "$scratch/states" "$scratch/gate.wires"
sed 's/^gate.//' "$scratch/gate.ports" | sort > "$scratch/gate.names"
touch "$scratch/recoded" "$scratch/state.bits" "$scratch/state.wires"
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
  yosys_run states <<END && compare codes codes_old codes_new "-encfile $scratch/states" && compare_rest codes 60 && prove_over_time codes 60 && compare_rest codes 120 undefined && [ ! -s "$scratch/codes.left" ]
read_rtlil $scratch/proc.il
$(wrap_states old "-D CHECK")
$gates
$steps
sat -tempinduct -tempinduct-inductonly -maxsteps 2 -prove-asserts -verify gold
design -reset
read_rtlil $scratch/proc.il
design -save original
$(recode)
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
    awk 'FILENAME == ARGV[1] { coded[$3]; next } !($0 in coded)' "$scratch/coded" "$scratch/guided.names" > "$scratch/filtered"
    mv "$scratch/filtered" "$scratch/guided.names"
    : > "$scratch/coded"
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
$(list_loops gold)
$(list_clocks)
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
  # Registers that the netlist does not have keep their name, since they are a mismatch if they stay. Yosys
  # also adds some that have no name in the RTL, such as for the address of a memory that is read on a
  # clock edge, or for a second copy of a state. They get one here. If the netlist has none that belongs to it,
  # such a register is no mismatch itself, but may have any value in the proof.
  # Two registers that always get the same value are one for Yosys, with both names. Only one of them is in the
  # list, and the other one is hidden. `opt_clean` keeps names of the RTL rather than those that Yosys has made up,
  # so it must run before the first one is renamed. Otherwise that could be lost, and nothing tells what the
  # register is. It leaves unused names of the RTL there, so each of them can still be renamed.
  : > "$scratch/gold.missing"
  awk -v missing="$scratch/gold.missing" '
    FILENAME == ARGV[1] { sub(/^gate\//, ""); is_shared[$0]; next }
    FILENAME == ARGV[2] {
      registers[$0]
      if (sub(/^gold\/\$/, "")) {
        name = $0; gsub(/\\/, ".", name); sub(/^[$.]+/, "", name); gsub(/[^][A-Za-z0-9_$.]/, "_", name)
        while (name in given) name = "_" name
        given[name]; print "rename $" $0 " " (name in is_shared ? "" : "$hidden.") name > missing
      }
      next
    }
    !($0 in registers) { print; next }
    { sub(/^gold\//, ""); print "rename " $0 " $missing." $0 > missing }
    ' "$scratch/gate.wires" "$scratch/gold.all_registers" "$scratch/gold.hidden" > "$scratch/gold.unnamed"
  if ! yosys_run names <<END
read_rtlil $scratch/gold.il
cd gold
$(cat "$scratch/gold.outputs.open" 2>/dev/null)
$(adapt_ports gold gate)
$(grep '^rename \$' "$scratch/gold.missing")
cd ..
select -read $scratch/gold.unnamed
rename -hide
select -clear
opt_clean
cd gold
$(grep -v '^rename \$' "$scratch/gold.missing")
cd ..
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
  cat "$scratch/gold.registers" "$scratch/shared.outputs" | grep -v '^gold.\$hidden\.' | sort -u > "$scratch/points.names"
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

# Some registers have no name that both designs share. Some libraries have no registers that a reset sets to 1,
# so the synthesis stores the inverted value. Unless the flow names its registers after their signals, the
# netlist does not tell anymore which one it is. Others have no name in the RTL either. This looks for registers
# that get the same value as one that the netlist seems to lack, while those that are known have the same value
# in both designs. First a simulation compares what they store over time, then ABC what the simulation does
# not tell apart. Each one that is found tells more about the others. All of this is only a guess, which the
# comparison proves or not. Fails if it finds nothing.
match_registers() {
  # Lines with a letter for the design, a number, the value after a reset, and the name.
  for design in gold gate; do
    awk -v letter="$(if [ $design = gold ]; then echo m; else echo u; fi)" '
      { sub(/^[^\/]*\//, "") }
      FILENAME ~ /\.[01]$/ { value[$0] = substr(FILENAME, length(FILENAME)); next }
      letter == "u" || /^\$(missing|hidden)\./ { print letter, ++n, $0 in value ? value[$0] : "x", $0 }
      ' "$scratch/$design.flops.0" "$scratch/$design.flops.1" "$scratch/$design.flops" > "$scratch/$design.unknown"
    if [ ! -s "$scratch/$design.unknown" ]; then return 1; fi
  done
  # Another kind of arithmetic does not help if they were not found with the last one.
  if cmp -s "$scratch/gold.unknown" "$scratch/gold.not_found"; then return 1; fi
  cp "$scratch/gold.unknown" "$scratch/gold.not_found"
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
$(prepare_gate "$(awk '{ printf "add -wire lec_u%s 1\nconnect -nomap -nounset -set lec_u%s %s\n", $2, $2, $4 } END { print "setattr -set keep 1 w:lec_u*" }' "$scratch/gate.unknown")")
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
    $1 == "m" || $2 in unnamed { print $1, $2, 0, $3 }
    ' "$scratch/cut.unnamed" "$scratch/gold.unknown" "$scratch/gate.unknown" > "$scratch/classes"
  if ! grep -q '^u' "$scratch/classes"; then return 1; fi
  simulate_registers
  : > "$scratch/guessed"
  rounds=0; began=$(date +%s)
  while [ "$rounds" -lt 100 ] && [ $(($(date +%s) - began)) -lt "$LEC_SECONDS" ]; do
    if ! grep -v ' =[^ ]*$' "$scratch/classes" | grep -q '^m'; then break; fi
    rounds=$((rounds + 1))
    match_module < "$scratch/classes" > "$scratch/match.v"
    yosys_run match 60 <<END || break
$(read_match match)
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
          split(line[i], field); key[i] = class[i] SUBSEP root("lec_" kind[i] field[2] "_next")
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
  done
  # The registers get another name. What is left may be the ones that are wrong: these are pairs as well if
  # there is only one way to put them together.
  awk -v module="$scratch/gate.il" -v more="$scratch/gate.wires" '
    FILENAME == ARGV[1] { if ($4 ~ /^=/) { pair[$1, $4] = $2 } else { left[$4, $1]++; pair[$1, "=" $4] = $2 } inverted[$1, $2] = $3; class[$4]; next }
    { register[$1, $2] = $4 }
    END {
      for (c in class) {
        if (c !~ /^=/) { if (left[c, "m"] != 1 || left[c, "u"] != 1) continue; c = "=" c }
        m = pair["m", c]; u = pair["u", c]
        name = register["m", m]; sub(/^\$(missing|hidden)\./, "", name); from = register["u", u]
        added = added "  wire \\" name "\n"
        if (inverted["m", m] != inverted["u", u]) added = added "  cell $_NOT_ $lec_match$" ++n "\n    connect \\A \\" from "\n    connect \\Y \\" name "\n  end\n"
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
  : > "$scratch/gold.not_found"
}
# Prints a module with what the unknown registers of both designs get. Its inputs are those that the designs
# share, and lec_c1, lec_c2, ... with the values of the classes, in the order in which they come in the input.
match_module() {
  awk '
    FILENAME == ARGV[1] || FILENAME == ARGV[2] {
      name = $0; sub(/^[^\/]*\//, "", name); design = FILENAME; sub(/.*\./, "", design)
      if (name ~ /^lec_[mu][0-9]+\.i$/) next
      inputs[name]; ports[design] = ports[design] sprintf(",\n    .\\%s (\\%s )", name, name); next
    }
    {
      if (!($4 in classes)) classes[$4] = ++n
      design = $1 == "m" ? "gold" : "gate"; name = "lec_" $1 $2; value = ($3 ? "~" : "") "lec_c" classes[$4]
      ports[design] = ports[design] sprintf(",\n    .\\%s.i (%s)", name, value)
      if ($4 ~ /^=/) next
      ports[design] = ports[design] sprintf(",\n    .%s(%s_)", name, name)
      wires = wires sprintf("  wire %s_;\n  assign %s_next = %s%s_;\n", name, name, $3 ? "~" : "", name)
      head = head ", output " name "_next"
    }
    END {
      for (name in inputs) head = head sprintf(", input \\%s ", name)
      for (i = 1; i <= n; i++) head = head ", input lec_c" i
      printf "module match(%s);\n%s", substr(head, 2), wires
      for (design in ports) printf "  lec_%s %s(%s);\n", design, design, substr(ports[design], 2)
      print "endmodule"
    }' "$scratch/cut.gold" "$scratch/cut.gate" -
}
# Commands that read such a module. Argument: its name.
read_match() {
  cat <<END
read_rtlil $scratch/cut.il
read_verilog $scratch/$1.v
hierarchy -top match
flatten
simplemap
opt_clean -purge
END
}
# Simulates what the unknown registers store for up to 256 cycles, in which the inputs and all known registers
# have the same random values in both designs. The unknown ones are undefined until a reset or a clock edge
# gives them a value. Two that always store the same after that, or always the opposite, are a pair if no other
# one does the same. Result: classes, where the registers of a pair have the same class, which begins with =.
simulate_registers() {
  # Each has a value of its own.
  awk '{ print $1, $2, 0, NR }' "$scratch/classes" | match_module > "$scratch/signature.v"
  # What is undefined in the RTL becomes an input without a name.
  yosys_run signature 60 <<END || : > "$scratch/signature.aag"
$(read_match signature)
setundef -undriven -anyseq
abc -g AND -script +strash;map
aigmap
opt_clean -purge
write_aiger -ascii -symbols $scratch/signature.aag
END
  run_limited 60 awk '
    BEGIN { srand(1) }
    FILENAME == ARGV[1] { kind[++n] = $1; number[n] = $2; reset[n] = $4; next }
    FNR == 1 { inputs = $3; outputs = $5; ands = $6; next }
    FNR <= inputs + 1 { input[FNR - 2] = $1 / 2; next }
    FNR <= inputs + outputs + 1 { i = FNR - 2 - inputs; out[i] = int($1 / 2); out_not[i] = $1 % 2; next }
    FNR <= inputs + outputs + ands + 1 {
      i = FNR - 1 - inputs - outputs
      gate[i] = $1 / 2; a[i] = int($2 / 2); a_not[i] = $2 % 2; b[i] = int($3 / 2); b_not[i] = $3 % 2; next
    }
    /^c/ { exit }
    /^i/ { i = substr($1, 2); if ($2 ~ /^lec_c[0-9]+$/) state[substr($2, 6)] = input[i]; else is_random[input[i]]; next }
    /^o/ { split($2, field, "_"); of[field[2]] = substr($1, 2); next }
    # 2 is undefined.
    END {
      steps = int(12000000 / (ands + 1)); if (steps > 256) steps = 256; if (steps < 64) steps = 64
      value[0] = 0
      for (i = 0; i < inputs; i++) value[input[i]] = 2
      for (step = 1; step <= steps; step++) {
        # Some differences need many inputs with the same value.
        if (step % 16 == 1) for (i in is_random) { x = rand(); chance[i] = x < 0.5 ? 0.5 : x < 0.75 ? 0.1 : 0.9 }
        for (i in is_random) value[i] = rand() < chance[i]
        for (i = 1; i <= ands; i++) {
          x = value[a[i]]; if (a_not[i] && x != 2) x = 1 - x
          y = value[b[i]]; if (b_not[i] && y != 2) y = 1 - y
          value[gate[i]] = x == 0 || y == 0 ? 0 : x == 2 || y == 2 ? 2 : 1
        }
        for (i = 1; i <= n; i++) {
          k = of[kind[i] number[i]]; x = value[out[k]]; if (out_not[k] && x != 2) x = 1 - x
          stored[i] = x; signature[i] = signature[i] x
        }
        for (i in state) value[state[i]] = stored[i]
      }
      # The first defined value is 0 in the signatures.
      for (i = 1; i <= n; i++) {
        text = signature[i]; is_not[i] = 0
        if (!match(text, /[01]/) || text !~ /0.*1|1.*0/) { signature[i] = ""; continue }
        if (substr(text, RSTART, 1) == 1) { gsub(/0/, "-", text); gsub(/1/, "0", text); gsub(/-/, "1", text); is_not[i] = 1 }
        signature[i] = text; count[text, kind[i]]++
        if (kind[i] == "m") first[text] = number[i]
      }
      for (i = 1; i <= n; i++) {
        text = signature[i]; is_known[i] = text != "" && count[text, "m"] && count[text, "u"]
        if (kind[i] == "m" && !is_known[i]) lacks[reset[i]]
      }
      # What is left without a hint is probably stored inverted if there is none with the same value after a reset.
      for (i = 1; i <= n; i++) {
        text = signature[i]; class = reset[i]; inverted = 0
        if (is_known[i]) { class = (count[text, "m"] == 1 && count[text, "u"] == 1 ? "=" : "s") first[text]; inverted = is_not[i] }
        else if (kind[i] == "u" && class != "x" && !(class in lacks)) { class = 1 - class; inverted = 1 }
        print kind[i], number[i], inverted, class
      }
    }' "$scratch/classes" "$scratch/signature.aag" > "$scratch/classes.new"
  if [ -s "$scratch/classes.new" ]; then mv "$scratch/classes.new" "$scratch/classes"; fi
}

# Turns the RTL into gates in the way of the synthesis, also where the RTL leaves a value open. Then most
# of the logic has the same structure in both.
like_synthesis() {
  cat <<END
read_rtlil $scratch/proc.il
$(recode)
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
    if match_registers; then like_synthesis | prepare || exit; fi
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
  prove_over_time "$1" 120
  sed -n 's/^Presumably equivalent wires: .* -> //p' "$scratch/$1.log" > "$scratch/$1.compared"
  # What has not been compared is not proven either.
  awk 'FILENAME == ARGV[1] { left[$1]; next }
    FILENAME == ARGV[2] { compared[$0]; next }
    FILENAME == ARGV[3] { sub(/^gold./, ""); if (!($0 in compared)) print; next }
    $1 in left { print $2 }
    ' "$scratch/$1.left" "$scratch/$1.compared" "$scratch/points.names" "$scratch/$1.signals" |
    sed 's/\.valid\(\[[0-9]*\]\)$/\1/' | sort -u > "$scratch/$1.names"
  # The proofs let registers that only the RTL has take any value. If all else is proven nevertheless, nothing
  # depends on them, and the synthesis may leave them out.
  : > "$scratch/$1.unused"
  if ! grep -v -q '^\$missing\.' "$scratch/$1.names"; then mv "$scratch/$1.names" "$scratch/$1.unused"; : > "$scratch/$1.names"; fi
  # The attempt that proves the most counts.
  if [ "$engine" != yosys_equiv ] || [ "$(count_lines "$1.names")" -lt "$(count_lines unproven.names)" ]; then
    engine=yosys_equiv; attempt=$1
    sed 's/^gold.//' "$scratch/points.names" | grep -v -x -F -f "$scratch/$1.unused" > "$scratch/checked.names"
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
# Whatever drives an input of the netlist would hide what comes in there.
sed 's/^gate.//' "$scratch/gate.outputs" | awk '
  FILENAME == ARGV[1] { is_port[$0]; next }
  FILENAME == ARGV[2] { is_output[$0]; next }
  $0 in is_port && !($0 in is_output)' "$scratch/gold.names" "$scratch/gold.driven" - | sort -u - "$scratch/driven" > "$scratch/driven.inputs"
extra=$(not_shared "$scratch/gate.names" "$scratch/gold.names" | of_macros 0 gate | head -n 5 | tr '\n' ' ')
if [ -n "$extra" ]; then say "note:Only the netlist has these ports: $extra"; fi

if [ -s "$scratch/gate.loops" ]; then
  if [ -s "$scratch/gold.loops" ]; then say "note:Both designs have combinational loops, and a proof cannot tell how these behave."
  else
    # Those that the netlist has a name for.
    sed 's/^gate.//' "$scratch/gate.loops" | awk '
      { if (/^\$/) hidden = $0; else if (n < 5) name[++n] = $0 }
      END { if (!n) name[n = 1] = hidden; for (i = 1; i <= n; i++) print name[i] "|The netlist has a combinational loop here, and the RTL has none." }' > "$scratch/loops"
  fi
fi
touch "$scratch/loops"

# For the proofs, a clock is like an enable, so they do not notice if the netlist exchanges the two. Each register
# needs a clock that comes from one of the RTL. That cannot be told if registers make clocks there.
: > "$scratch/unclocked"
if [ -s "$scratch/gold.clocks" ] && [ ! -s "$scratch/gold.derived" ]; then
  yosys_run clocks <<END || { say "problem:$(problem clocks | head -n 1)"; problem clocks; exit 98; }
read_rtlil $scratch/gate.il
cd gate
select -set clocked $(sed 's/^gold./w:/; 1 ! s/$/ %u/' "$scratch/gold.clocks" | tr '\n' ' ') %co*:-$flip_flops
select -set clocks t:\$_DFF* %ci1:+[C] w:* %i @clocked %d
select -write $scratch/gate.unclocked @clocks %co1:+$flip_flops[C] t:* %i %co1:+[Q] w:* %i
END
  sed -e 's/^gate.//' -e 's/$/|The netlist clocks this register with a signal that does not come from a clock of the RTL./' "$scratch/gate.unclocked" |
    awk '{ if (/^\$/) hidden = $0; else { print; n++ } } END { if (!n && hidden != "") print hidden }' > "$scratch/unclocked"
fi
sed 's/$/|The netlist drives this, but it is an input in the RTL./' "$scratch/driven.inputs" > "$scratch/inputs"
awk '
  FILENAME == ARGV[1] { missing[$0]; print $0 "|The netlist has no such port."; next }
  FILENAME == ARGV[2] { missing[$0]; print $0 "|The netlist does not have this macro, or not this input of it."; next }
  FILENAME == ARGV[3] { different[$0]; next }
  { is_register = sub(/^\$missing\./, "") }
  $0 in missing { next }
  is_register { print $0 "|The netlist has no register of this name."; next }
  $0 in different { print $0 "|The netlist gives another value than the RTL for some values of the inputs and registers."; next }
  { print $0 "|It could not be proven that the netlist does the same as the RTL here." }
  ' "$scratch/no.port" "$scratch/no.pin" "$scratch/different" "$scratch/unproven.names" | cat "$scratch/loops" "$scratch/unclocked" "$scratch/inputs" - > "$scratch/mismatches"
checked=$(sed 's/^gold.//' "$scratch/checked.names" | cat - "$scratch/no.port" "$scratch/no.pin" "$scratch/driven.inputs" | sort -u | grep -c .)

# What the result depends on. Arguments: a file with names, and how to call them.
some_of() { echo "$(count_lines "$1") $2: $(awk 'NR <= 5 { printf "%s%s", (NR > 1 ? ", " : ""), $0 } NR == 6 { printf ", ..." }' "$scratch/$1")"; }
: > "$scratch/notes"
if [ -s "$scratch/inside" ]; then
  echo "The netlist has the logic of some macros instead of the macros, so that has been compared. $(some_of inside macros)" >> "$scratch/notes"
fi
touch "$scratch/$attempt.unused"
if [ -s "$scratch/$attempt.unused" ]; then
  sed 's/^\$missing\.//' "$scratch/$attempt.unused" > "$scratch/unused"
  echo "Nothing depends on some registers of the RTL, so the netlist does not need them. $(some_of unused bits)" >> "$scratch/notes"
fi
for name in codes "$attempt"; do
  if [ -s "$scratch/$name.over_time" ] && { [ "$name" != codes ] || [ -s "$scratch/recoded" ]; }; then
    awk 'FILENAME == ARGV[1] { proven[$1]; next } $1 in proven { print $2 }' "$scratch/$name.over_time" "$scratch/$name.signals"
  fi
done | sort -u > "$scratch/over_time"
if [ -s "$scratch/over_time" ]; then
  resets=$(awk '$1 == "reset" { text = text (text == "" ? "" : ", ") $2 " = " $3 } END { print text }' "$scratch/start")
  echo "Some signals are proven for all cycles after a reset${resets:+ ($resets)}, but not for states that cannot be reached. $(some_of over_time signals)" >> "$scratch/notes"
fi

report=$(writable_dir "$(dirname "$LEC_REPORT")") || exit 94
report=$report/$(basename "$LEC_REPORT")
rm -f "${report%.rpt}.fsm"
if [ -s "$scratch/guided" ]; then cp "$scratch/guided" "${report%.rpt}.fsm"; fi
{
  echo "Formal equivalence check of $LEC_TOP"
  echo
  echo "Netlist:     $LEC_NETLIST"
  echo "Tool:        $("$yosys" -V 2>/dev/null | head -n 1)"
  echo "Engine:      $engine"
  echo "Compared:    $checked signals (bits of registers, outputs and inputs of macros)"
  if [ -s "$scratch/macros" ]; then echo "Black boxes: $(tr '\n' ' ' < "$scratch/macros")"; fi
  if [ -s "$scratch/guided.names" ]; then echo "Guidance:    codes of $(count_lines guided.names) state machines, from $log"; fi
  echo "Not proven:  $(count_lines mismatches)"
  echo "Result:      $(if [ -s "$scratch/mismatches" ] || [ "$checked" = 0 ]; then echo FAIL; else echo PASS; fi)"
  if [ -s "$scratch/mismatches" ]; then echo; sed 's/|/: /; s/^/  /' "$scratch/mismatches"; fi
  if [ -s "$scratch/notes" ]; then echo; cat "$scratch/notes"; fi
  for log in "$scratch/$attempt.out" "$scratch/$attempt.log" "$scratch/$attempt.sat.log"; do
    if [ -s "$log" ]; then echo; echo "---- $(basename "$log") ----"; grep -v '^ *Unproven \$equiv' "$log"; fi
  done
} > "$report" || exit 94

while read -r line; do say "note:$line"; done < "$scratch/notes"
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
# Macros with parameters have more names.
sed -e 's/^\$paramod[^\\]*\\//' -e 's/\\.*//' "$scratch/macros" > "$scratch/macro.names"
for name in $LEC_MACROS; do
  if grep -q -x -F -e "$name" "$scratch/macro.names"; then say "blackbox:$name"; fi
done
say "guided:$(count_lines guided.names)"
say "engine:$engine"
say "checked:$checked"
say "unproven:$(count_lines mismatches)"
say "report:$report"
