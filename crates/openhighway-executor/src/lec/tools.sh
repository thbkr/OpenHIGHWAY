# Shell functions that find Yosys and EQY. LEC_FLOW_HOME and LEC_PDK_ROOT are the locations of ORFS and
# of the PDKs in the settings, and may be empty.

if [ -n "$LEC_FLOW_HOME" ]; then
  FLOW_HOME=$LEC_FLOW_HOME
  if [ -d "$FLOW_HOME/flow/platforms" ]; then FLOW_HOME=$FLOW_HOME/flow; fi
fi
if [ -n "$LEC_PDK_ROOT" ]; then PDK_ROOT=$LEC_PDK_ROOT; fi

# Prints the first of the files that is a program. If there is none, that of the given name in PATH.
find_program() {
  name=$1; shift
  for file in "$@"; do
    if [ -f "$file" ] && [ -x "$file" ]; then echo "$file"; return; fi
  done
  command -v "$name"
}
# The Yosys of ORFS has the plugins that ORFS needs.
find_yosys() {
  find_program yosys "$YOSYS_EXE" \
    ${SCRIPT_TOOLS:+"$SCRIPT_TOOLS/tools/install/yosys/bin/yosys" "$SCRIPT_TOOLS/bin/yosys" "$SCRIPT_TOOLS/yosys"} \
    ${FLOW_HOME:+"$FLOW_HOME/../tools/install/yosys/bin/yosys"} \
    /OpenROAD-flow-scripts/tools/install/yosys/bin/yosys /foss/tools/bin/yosys
}
find_eqy() { find_program eqy "$(dirname "$yosys")/eqy" /foss/tools/bin/eqy; }

# Yosys comes with it.
find_abc() { find_program yosys-abc "$(dirname "$yosys")/yosys-abc" /foss/tools/bin/yosys-abc; }
