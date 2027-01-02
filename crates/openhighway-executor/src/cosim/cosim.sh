# Compiles RTL into a library for ngspice, and simulates it together with a circuit. Variables:
#
# COSIM_DIR       Where the generated files are, and where results go. Relative to the workspace.
# COSIM_LIBRARY   Name of the library, of the Verilog file around the RTL, and of the list of sources.
# COSIM_DECK      Name of the netlist to simulate.
# COSIM_NGSPICE   Location of ngspice, if that is configured.
# COSIM_PDKS      Names that the PDK can have, the best one first. Empty if no models are loaded.
# COSIM_PDK_ROOT  Where it is, if that is configured.

missing() { say "missing:$1"; exit 93; }

if [ -n "$COSIM_NGSPICE" ]; then
  if [ ! -d "$COSIM_NGSPICE" ]; then COSIM_NGSPICE=$(dirname "$COSIM_NGSPICE"); fi
  PATH="$COSIM_NGSPICE:$COSIM_NGSPICE/bin:$PATH"; export PATH
fi
has ngspice || missing "ngspice was"
has verilator || missing "Verilator was"
has g++ || missing "The C++ compiler g++, which Verilator needs, was"

workspace=$PWD
results=$workspace/${COSIM_DIR:?}
if [ ! -w "$results" ]; then echo "the directory $COSIM_DIR cannot be written" >&2; exit 1; fi
rm -f -- "${results:?}/${COSIM_LIBRARY:?}.so" "${results:?}/cosim.raw" "${results:?}/ngspice.log" "${results:?}/pdk" "${results:?}/pdk-models" "${results:?}/.spiceinit"

# Finds the models of the PDK. The netlist loads them through links next to it, because they are
# somewhere else on every machine.
link_models() {
  for pdk in $COSIM_PDKS; do
    if [ -n "$COSIM_PDK_ROOT" ]; then
      set -- "$COSIM_PDK_ROOT"
    else
      set -- "$PDK_ROOT" "${SCRIPT_TOOLS:-/usr}/share/pdk" /foss/pdks "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk
    fi
    for root in "$@"; do
      if [ -n "$root" ] && [ -d "$root/$pdk/libs.tech/ngspice" ]; then
        installed=$(cd "$root/$pdk" && pwd) && ln -s "$installed" "$results/pdk" || exit 1
        # sky130 has the same models once more in one library, which takes a third of the time.
        models=$installed/libs.tech/combined
        if [ ! -f "$models/sky130.lib.spice" ]; then models=$installed/libs.tech/ngspice; fi
        ln -s "$models" "$results/pdk-models" || exit 1
        # Settings that the models rely on. Images may preset those of another PDK.
        case $pdk in
          ihp-*) for model in "$results"/pdk/libs.tech/ngspice/osdi/*.osdi; do echo "osdi '$COSIM_DIR/${model#"$results"/}'"; done ;;
          *) echo "set ngbehavior=hsa" ;;
        esac > "$results/.spiceinit"
        echo "set ng_nomodcheck" >> "$results/.spiceinit"
        SPICE_USERINIT_DIR=$results; export SPICE_USERINIT_DIR
        say "pdk:$pdk"
        return
      fi
    done
  done
  exit 94
}
if [ -n "$COSIM_PDKS" ]; then link_models; fi
# The models take the number of threads from this setting instead of the environment. Images come with one of
# their own, such as 8, which is too many if several simulations run side by side.
if [ -n "$OMP_NUM_THREADS" ] && [ -f "$results/.spiceinit" ]; then
  echo "set num_threads=${OMP_NUM_THREADS%%,*}" >> "$results/.spiceinit"
fi

# Neither ngspice nor make can handle all characters that the path of the workspace may have.
enter_scratch
ln -s "$workspace" workspace && cp -- "$results/$COSIM_LIBRARY.v" "$results/$COSIM_LIBRARY.f" . || exit 1

say "step:Compiling the RTL with $(verilator --version 2>/dev/null)..."
CCACHE_DISABLE=1; export CCACHE_DISABLE
set -- -Wno-fatal -f "$COSIM_LIBRARY.f" "$COSIM_LIBRARY.v"
# Takes a moment only, unlike the compiler. With `--lint-only`, it would not complain about delays.
check() { verilator --cc --Mdir check "$@" > check.log 2>&1; }
if ! check "$@" && grep -q NEEDTIMINGOPT check.log; then
  # There are delays. Simulations are faster without this option.
  set -- --timing "$@"
  check "$@"
fi
cat check.log
if grep -q '^%Error' check.log; then exit 95; fi
# ngspice comes with a script that makes a library for its model `d_cosim`. It ends successfully in any
# case. All warnings have been shown already.
run ngspice vlnggen -- -Wno-lint -Wno-style "$@" > build.log
if [ ! -s "$COSIM_LIBRARY.so" ]; then
  cat build.log
  if grep -q "vlnggen.*[Nn]o such file" build.log; then
    missing "A version of ngspice with the script 'vlnggen', which compiles RTL for co-simulations, was"
  fi
  exit 95
fi
cp -f -- "$COSIM_LIBRARY.so" "$results/" || exit 1

# In the workspace, where flows and other simulations run as well, so that `$readmemh` finds its files.
cd "$workspace" || exit 1
say "step:Simulating with $(ngspice --version 2>/dev/null | grep -o 'ngspice-[^ ]*' | head -n 1)..."
{ run ngspice -b "$COSIM_DIR/$COSIM_DECK"; echo "$?" > "$scratch/exit_code"; } | tee "$results/ngspice.log"
if [ "$(cat "$scratch/exit_code")" != 0 ]; then exit 96; fi
exit 0
