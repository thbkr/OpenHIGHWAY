# Builds a simulation unless it is in the cache, runs it, and finds its waveform. All of that is one
# script, because every container that has to be started takes time.
#
# Arguments: number of directories to create, those directories, and the files to compile, the
# testbench last. Paths of files have no spaces and special characters. Variables:
#
# SIM_MARK        In front of lines that are not output of the tools.
# SIM_TOOLS       Tool location of the target, may be empty.
# SIM_WORK        Work directory of the project.
# SIM_SIMULATORS  Those that may be used, the best one first.
# SIM_FALLBACK    1 to try the next one if the sources cannot be compiled.
# SIM_KEY_IVERILOG, SIM_KEY_VERILATOR  Names for what is built from the current sources.
# SIM_CLEAN       1 to build again in any case.
# SIM_MODE        rtl, post_synth or post_pnr.
# SIM_PROFILE     fast_debug or fast_run.
# SIM_TOP         Top module of the testbench.
# SIM_DESIGN      Module that a netlist replaces.
# SIM_PDK, SIM_PLATFORM  What the PDK, and the platform of ORFS, may be called.
# SIM_HEADERS, SIM_INCLUDES  Files that are included, and options with their directories.
# SIM_FORMAT      Waveform that the testbench writes: vcd or fst.
# SIM_PLUSARGS    Arguments for the simulation, without spaces and special characters.
# SIM_TIMEOUT     Seconds that the simulation may take.
# SIM_FILE_LIMIT  Limit for every file that is written, in blocks of 512 bytes.
#
# Only for tests of a regression, several of which may run at the same time:
#
# SIM_TEST        Number of the test.
# SIM_RESULTS     Directory for its waveform and its coverage.
# SIM_COVERAGE    1 to collect the coverage, which only Verilator can do.
# SIM_PARALLEL    How many tests run at the same time.

if [ -n "$SIM_TOOLS" ]; then PATH="$SIM_TOOLS:$SIM_TOOLS/bin:$PATH"; export PATH; fi

has() { command -v "$1" >/dev/null 2>&1; }
say() { printf '%s%s\n' "$SIM_MARK" "$1"; }

# Whatever containers and login scripts print comes before this.
say begin
say begin >&2

workspace=$PWD
# For the waveform of testbenches that do not write one, in the directory where the simulation runs.
waves=openhighway-waves
results=$SIM_WORK/sim
if [ -z "$SIM_TEST" ]; then
  cache=$SIM_WORK/sim-cache
  kept_builds=8
  mkdir -p -- "$cache" "$results" || exit 1
  : > "$results/started"
else
  cache=$SIM_WORK/regression-cache
  kept_builds=32
  mkdir -p -- "$cache" "$SIM_RESULTS" || exit 1
fi

# Simulations would overwrite the files of each other, and those of other projects, so each one runs in
# a directory of its own, which has links to everything in the workspace. Waveforms are left out, so
# that new ones do not end up there.
link_all() {
  find "$1" -mindepth 1 -maxdepth 1 ! -name .git ! -name '*.vcd' ! -name '*.fst' \
    -exec sh -c 'to=$1; shift; ln -s -- "$@" "$to/"' sh "$2" {} +
}
# In the work directory, where a waveform can be watched while it grows. Some file systems, such as
# shared folders of Windows, do not support links.
use_own_scratch() {
  scratch=$workspace/$results/run
  # What is left of a simulation that was killed.
  rm -rf -- "${scratch:?}"
  mkdir -- "$scratch" && ln -s -- "$workspace" "$scratch/link" 2>/dev/null && [ -L "$scratch/link" ] &&
    [ -d "$scratch/link/" ] && rm -f -- "$scratch/link" && return
  rm -rf -- "${scratch:?}"
  return 1
}
use_new_scratch() {
  scratch_root=${TMPDIR:-/tmp}
  # What is left of tests that were killed. None takes a day.
  find "$scratch_root"/openhighway-sim.* -prune -user "$(id -u)" -mtime +0 -exec rm -rf -- {} + 2>/dev/null
  scratch=$(mktemp -d "$scratch_root/openhighway-sim.XXXXXX")
}
enter_scratch() {
  { [ -z "$SIM_TEST" ] && use_own_scratch; } || use_new_scratch || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  # The trap above is not used if a signal ends the shell.
  trap 'exit 143' HUP INT TERM
  link_all "$workspace" "$scratch"
}
# A directory for waveforms. It must not be a link either.
make_dir() {
  rest=$1/ made=
  while [ -n "$rest" ]; do
    made=$made/${rest%%/*} rest=${rest#*/}
    if [ -L "$scratch$made" ]; then
      rm -f -- "$scratch$made"
      mkdir -- "$scratch$made" && link_all "$workspace$made" "$scratch$made"
    else
      mkdir -p -- "$scratch$made"
    fi
  done
}
enter_scratch
make_dir "$waves"
while [ "$SIM_DIRS" -gt 0 ]; do make_dir "$1"; shift; SIM_DIRS=$((SIM_DIRS - 1)); done

missing=
for file in $SIM_HEADERS "$@"; do
  if [ ! -f "$file" ]; then say "missing:$file"; missing=1; fi
done
if [ -n "$missing" ]; then exit 92; fi

# --- Netlist

newest() { ls -1t -- "$@" 2>/dev/null | head -n 1; }

netlist=
defines=
case $SIM_MODE in
  post_synth)
    netlist=$(newest "$SIM_WORK"/results/*/"$SIM_DESIGN"/*/1_synth.v \
      "$SIM_WORK"/results/*/"$SIM_DESIGN"/*/1_2_yosys.v \
      "$SIM_WORK"/results/*/"$SIM_DESIGN"/*/1_1_yosys.v \
      "$SIM_WORK"/runs/openhighway/*-yosys-synthesis/"$SIM_DESIGN".nl.v) ;;
  post_pnr)
    netlist=$(newest "$SIM_WORK"/results/*/"$SIM_DESIGN"/*/6_final.v \
      "$SIM_WORK"/runs/openhighway/final/nl/"$SIM_DESIGN".nl.v)
    if [ -z "$netlist" ]; then
      netlist=$(newest "$SIM_WORK/runs/openhighway/final/pnl/$SIM_DESIGN.pnl.v")
      defines=${netlist:+-DUSE_POWER_PINS}
    fi ;;
esac
if [ "$SIM_MODE" != rtl ]; then
  if [ -z "$netlist" ]; then exit 94; fi
  # GNU and BSD have different options.
  made=$(stat -c %Y -- "$netlist" 2>/dev/null || stat -f %m -- "$netlist" 2>/dev/null)
  case $made in *[!0-9]*) made= ;; esac
  say "netlist:${made:+$(($(date +%s) - made))}:$netlist"
  defines="$defines -DFUNCTIONAL -DUNIT_DELAY=#0"
fi

# Prints the Verilog models of the cells in the netlist. A library belongs to it if it defines one
# of its cells. Only one PDK may be used, since variants define the same ones.
find_models() {
  for root in "$PDK_ROOT" "${SIM_TOOLS:-/usr}/share/pdk" /foss/pdks "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk; do
    if [ -n "$root" ] && [ -d "$root/$SIM_PDK/libs.ref" ]; then
      models_in "$root/$SIM_PDK/libs.ref"/*/verilog && return
    fi
  done
  for root in "$FLOW_HOME" "$SIM_TOOLS/flow" "$SIM_TOOLS" /OpenROAD-flow-scripts/flow; do
    if [ -d "$root/platforms/$SIM_PLATFORM/verilog" ]; then
      models_in "$root/platforms/$SIM_PLATFORM/verilog" "$root/platforms/$SIM_PLATFORM/verilog"/*/ && return
    fi
  done
  return 1
}
models_in() {
  found=1
  for library in "$@"; do
    models=$(ls -1 -- "$library"/*.v 2>/dev/null | grep -v -e 'blackbox' -e '_bb\.v$' -e '_pg\.v$' -e '_pwr\.v$')
    if [ -n "$models" ] && awk '
      NR == FNR { if (NF > 1) used[$1]; next }
      $1 == "module" { name = $2; sub(/[(;#].*/, "", name); if (name in used) { found = 1; exit } }
      END { exit !found }' "$netlist" $models
    then
      echo "$models"; found=0
    fi
  done
  return $found
}

# Prints a cell of the netlist that Verilator cannot simulate, if there is one. In the models of some
# PDKs, flip-flops get their inputs from the delayed signals of a timing check, which are the last two
# arguments of `$setuphold` and `$recrem`. Verilator ignores the `specify` blocks that they are in, so
# that no flip-flop would ever change.
needs_specify() {
  awk '
    NR == FNR { if (NF > 1) used[$1]; next }
    # Other macros are used within one line at times.
    /`endif/ { if ($1 == "`endif") depth--; next }
    $1 == "`ifdef" || $1 == "`ifndef" {
      depth++
      functional[depth] = $1 == "`ifdef" && $2 == "FUNCTIONAL"
      is_out[depth] = is_out[depth - 1] || ($1 == "`ifndef" && $2 == "FUNCTIONAL")
      next
    }
    $1 == "`else" { is_out[depth] = is_out[depth - 1] || functional[depth]; next }
    $1 == "module" { name = $2; sub(/[(;#].*/, "", name) }
    !is_out[depth] && name in used && /[$](setuphold|recrem)/ && split($0, arguments, ",") > 7 {
      print name; exit
    }' "$netlist" $models
}

# --- Simulators

available=
for candidate in $SIM_SIMULATORS; do
  case $candidate in
    iverilog) has iverilog && has vvp || continue ;;
    verilator) has verilator || continue ;;
    # Earlier ones cannot run testbenches.
    verilator5)
      has verilator || continue
      case $(verilator --version 2>/dev/null) in "Verilator "[1-4].*) continue ;; esac
      candidate=verilator ;;
  esac
  case " $available " in *" $candidate "*) ;; *) available="$available $candidate" ;; esac
done
if [ -z "$available" ]; then exit 93; fi
if [ "$SIM_FALLBACK" != 1 ]; then available=$(set -- $available; echo "$1"); fi

use() {
  simulator=$1
  case $simulator in
    iverilog) entry=$cache/$SIM_KEY_IVERILOG; binary=$entry/simv ;;
    verilator) entry=$cache/$SIM_KEY_VERILATOR; binary=$entry/obj/simv ;;
  esac
}

# --- Cache

if has sha256sum; then sum=sha256sum; elif has shasum; then sum='shasum -a 256'; else sum=cksum; fi

# What an entry was built from. The key does not know the version of the simulator, and files that
# are included without being listed.
state() {
  case $simulator in
    iverilog) iverilog -V 2>/dev/null | head -n 1 ;;
    verilator) verilator --version 2>/dev/null ;;
  esac
  echo "$netlist"
  tr '\n' '\0' < "$entry/inputs" | xargs -0 $sum
}

is_cached() {
  [ -f "$entry/state" ] && [ -f "$binary" ] && [ "$(state 2>/dev/null)" = "$(cat "$entry/state")" ]
}

# --- Build

if sed 's|//.*||' $SIM_HEADERS "$@" 2>/dev/null | grep -q '[$]dumpvars'; then dumps=1; else dumps=; fi

# Records all signals of a testbench that does not do so itself. Arguments: extension, scope, and
# what follows the module.
write_dump_module() {
  cat > "$entry/openhighway_dump.v" <<END
// Generated by OpenHIGHWAY: records the signals of testbenches without \$dumpvars.
module openhighway_dump;
  initial begin
    \$dumpfile("$waves/waves.$1");
    \$dumpvars$2;
  end
endmodule
$3
END
}

build_iverilog() {
  if [ -z "$dumps" ]; then
    # A second top module. It comes after the testbench, so that its time scale applies.
    write_dump_module fst "(0, $SIM_TOP)" ""
    set -- "$@" "$entry/openhighway_dump.v"
    dump_top='-s openhighway_dump'
  else dump_top=
  fi
  # All options come before the first file: the getopt of macOS takes whatever follows it for files as well.
  iverilog -g2012 -M "$entry/read" -o "$binary" -s "$SIM_TOP" $dump_top -grelative-include $defines $SIM_INCLUDES "$@" $netlist $models || return 1
  sort -u "$entry/read" > "$entry/inputs"
}

# Whether the C++ compiler finds the headers and libraries that Verilator needs to write FST files. Those of
# Homebrew are in no standard place on a Mac with Apple Silicon, so FST_CFLAGS and FST_LDFLAGS name them if that helps.
can_write_fst() {
  cat > "$entry/fst.cpp" <<'END'
#include <lz4.h>
#include <zlib.h>
int main() { return LZ4_versionNumber() > 0 && zlibVersion() ? 0 : 1; }
END
  for prefix in '' /opt/homebrew /usr/local; do
    FST_CFLAGS= FST_LDFLAGS=
    if [ -n "$prefix" ]; then
      if [ ! -f "$prefix/include/lz4.h" ]; then continue; fi
      FST_CFLAGS=-I$prefix/include FST_LDFLAGS=-L$prefix/lib
    fi
    if ${CXX:-c++} $FST_CFLAGS -o "$entry/fst" "$entry/fst.cpp" $FST_LDFLAGS -llz4 -lz >/dev/null 2>&1; then return 0; fi
  done
  FST_CFLAGS= FST_LDFLAGS=
  return 1
}

build_verilator() {
  FST_CFLAGS= FST_LDFLAGS=
  if [ -n "$dumps" ]; then format=$SIM_FORMAT; else format=fst; fi
  if [ "$format" = fst ] && ! can_write_fst; then
    # A testbench that names its file *.fst gets a VCD file of that name, which the viewer recognizes by its content.
    format=vcd
    echo "The C++ compiler does not find zlib.h and lz4.h with their libraries, so the waveform is written as VCD instead of FST." >&2
  fi
  if [ -z "$dumps" ]; then
    # Only one top module is possible, so it becomes a part of the testbench.
    write_dump_module "$format" "" "bind $SIM_TOP openhighway_dump openhighway_dump_i();"
    set -- "$@" "$entry/openhighway_dump.v"
  fi
  if [ "$format" = fst ]; then
    trace=--trace-fst
    if [ -n "$FST_CFLAGS" ]; then set -- -CFLAGS "$FST_CFLAGS" -LDFLAGS "$FST_LDFLAGS" "$@"; fi
  else trace=--trace
  fi
  if [ "$SIM_PROFILE" = fast_run ]; then
    set -- -O3 -CFLAGS -O3 "$@"
  else
    set -- -CFLAGS -O0 "$@"
  fi
  # Models of cells mix both kinds of assignments.
  if [ -n "$netlist" ]; then set -- -Wno-BLKANDNBLK "$@"; fi
  if has ccache; then
    OBJCACHE=ccache
    CCACHE_DIR=${CCACHE_DIR:-$PWD/$cache/.ccache}
    CCACHE_MAXSIZE=${CCACHE_MAXSIZE:-1G}
    export OBJCACHE CCACHE_DIR CCACHE_MAXSIZE
    if [ "$SIM_CLEAN" = 1 ]; then CCACHE_RECACHE=1; export CCACHE_RECACHE; fi
  fi
  mkdir -p -- "$entry/obj"
  # Otherwise, the waveform of a simulation that is stopped would be incomplete.
  cat > "$entry/obj/openhighway_stop.cpp" <<'END'
// Generated by OpenHIGHWAY: ends the simulation in an orderly way if it is told to stop.
#include <csignal>
#include "verilated.h"
static void stop(int number) {
    std::signal(number, SIG_DFL);
    Verilated::threadContextp()->gotFinish(true);
}
static const auto previous = std::signal(SIGTERM, stop);
END
  # Verilator before 5.038 ignores assertions unless told otherwise, so that a testbench would pass
  # whatever they say.
  if [ "$SIM_COVERAGE" = 1 ]; then set -- --coverage-line --coverage-toggle "$@"; fi
  jobs=0
  if [ "${SIM_PARALLEL:-1}" -gt 1 ]; then
    jobs=$(($(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1) / SIM_PARALLEL))
    if [ "$jobs" -lt 1 ]; then jobs=1; fi
  fi
  verilator --binary --timing --assert "$trace" -Wno-fatal -j "$jobs" --top-module "$SIM_TOP" \
    --Mdir "$entry/obj" -o simv $defines $SIM_INCLUDES "$@" $netlist $models openhighway_stop.cpp || return 1
  # `targets : files`
  sed 's/^[^:]*: *//' "$entry/obj/V${SIM_TOP}__ver.d" | tr ' ' '\n' | grep -v -e '^$' -e 'verilator_bin' |
    sort -u > "$entry/inputs"
}

build() {
  rm -rf -- "${entry:?}"
  mkdir -p -- "$entry" || return 1
  "build_$simulator" "$@" || return 1
  # Without it, the entry is not used again.
  state > "$entry/state.tmp" 2>/dev/null && mv -f -- "$entry/state.tmp" "$entry/state"
  return 0
}

ulimit -f "$SIM_FILE_LIMIT" 2>/dev/null
cached=
if [ "$SIM_CLEAN" != 1 ]; then
  for candidate in $available; do
    use "$candidate"
    if is_cached; then cached=1; break; fi
  done
fi
if [ -n "$cached" ]; then
  say "simulator:$simulator"
  say cached:
else
  models=
  if [ -n "$netlist" ]; then
    models=$(find_models) || {
      say "cell:$(awk '$1 ~ /__|_ASAP7_|^sg13|_X[0-9]+$/ { print $1; exit }' "$netlist")"
      exit 95
    }
  fi
  built= tried=
  for candidate in $available; do
    use "$candidate"
    if [ -n "$netlist" ] && [ "$simulator" = verilator ]; then
      cell=$(needs_specify)
      if [ -n "$cell" ]; then say "cell:$cell"; continue; fi
    fi
    say "simulator:$simulator"
    tried=1
    if build "$@"; then built=1; break; fi
    rm -rf -- "${entry:?}"
  done
  if [ -z "$tried" ]; then exit 96; fi
  if [ -z "$built" ]; then exit 90; fi
fi

# The latest ones stay, and those that another test may be using.
touch -- "$entry"
ls -1td -- "$cache"/*/ | tail -n "+$((kept_builds + 1))" | while read -r old; do
  if [ -z "$SIM_TEST" ] || [ -n "$(find "$old" -prune -mmin +120)" ]; then rm -rf -- "${old:?}"; fi
done

# --- Run

set -- $SIM_PLUSARGS
binary=$workspace/$binary
cd "$scratch" || exit 1
collects=
if [ "$simulator" = iverilog ]; then
  if [ -z "$dumps" ] || [ "$SIM_FORMAT" = fst ]; then set -- -fst "$@"; fi
  set -- vvp -n "$binary" "$@"
else
  if [ "$SIM_COVERAGE" = 1 ]; then
    collects=1
    set -- "+verilator+coverage+file+$scratch/openhighway-coverage.dat" "$@"
  fi
  set -- "$binary" "$@"
fi
# Otherwise, output would only arrive in large blocks.
if has stdbuf; then set -- stdbuf -oL "$@"; fi
say running:
"$@" &
simulation=$!
# Stops a simulation that takes too long. It is told to end as soon as the simulation has ended, and must not
# leave its `sleep` behind then, which would go on for the rest of the time. Short simulations tell it so while
# it is only starting: before there is a trap, when the simulation is gone already, or before the number of
# `sleep` is known, when the trap can only leave a note. A `sleep` that is only starting ignores other signals
# than KILL.
(
  nap= told=
  trap 'told=1; [ -z "$nap" ] || kill -KILL "$nap"' TERM
  # Fails if it was told to end.
  rest() {
    nap=
    sleep "$1" & nap=$!
    if [ -n "$told" ]; then kill -KILL "$nap"; fi
    wait "$nap"
    [ -z "$told" ] && return
    wait "$nap"
    return 1
  }
  kill -0 "$simulation" && rest "$SIM_TIMEOUT" || exit
  : > "$waves/timeout"
  kill -TERM "$simulation"
  rest 5 || exit
  kill -KILL "$simulation"
) >/dev/null 2>&1 &
watchdog=$!
wait "$simulation"
code=$?
kill -TERM "$watchdog" 2>/dev/null
wait "$watchdog" 2>/dev/null
if [ -f "$waves/timeout" ]; then say timeout:; fi

# --- Waveform

latest=
while read -r file; do
  if [ ! -s "$file" ]; then continue; fi
  if [ -z "$latest" ] || [ "$file" -nt "$latest" ]; then latest=$file; fi
done <<END
$(find . -type f \( -name '*.vcd' -o -name '*.fst' \) -print)
END

# --- What stays of a simulation

if [ -z "$SIM_TEST" ]; then
  results=$workspace/$results
  # Everything that the testbench has written, with the same path. The rest are links.
  find . -type f ! -path "./$waves/timeout" -print | while read -r file; do
    kept=${file#./}; kept=$results/${kept#"$waves/"}
    mkdir -p -- "$(dirname "$kept")" && [ ! -d "$kept" ] && mv -f -- "$file" "$kept"
  done
  cd "$workspace" || exit 1
  if [ -n "$latest" ]; then
    latest=${latest#./}
    say "waveform:$SIM_WORK/sim/${latest#"$waves/"}"
    exit "$code"
  fi
  # In a directory of the workspace whose name is not in the testbench, for example from a plusarg.
  while read -r file; do
    if [ ! -s "$file" ] || [ "$results/started" -nt "$file" ]; then continue; fi
    if [ -z "$latest" ] || [ "$file" -nt "$latest" ]; then latest=$file; fi
  done <<END
$(find . \( -name .git -o -name .openhighway-work -o -name .venv -o -name node_modules -o -name target \) -prune -o -type f \( -name '*.vcd' -o -name '*.fst' \) -print
find "$SIM_WORK/sim" -type f \( -name '*.vcd' -o -name '*.fst' \) -print)
END
  if [ -n "$latest" ]; then say "waveform:$latest"; fi
  exit "$code"
fi

cd "$workspace" || exit 1
# Arguments: name of the mark, file in the directory of the test, file to keep it in.
keep() {
  if cp -- "$scratch/$2" "$SIM_RESULTS/$3"; then say "$1:$SIM_RESULTS/$3"; fi
}
if [ -n "$latest" ]; then keep waveform "$latest" "test_$SIM_TEST.${latest##*.}"; fi
if [ -n "$collects" ] && [ "$code" = 0 ] && [ -s "$scratch/openhighway-coverage.dat" ]; then
  keep coverage openhighway-coverage.dat "coverage_$SIM_TEST.dat"
fi
exit "$code"
