# Functions of the scripts for signoff, most of which use Magic.

# Finds the first of the PDKs that is installed. Arguments: the configured directory of PDKs, which may
# be empty, and their names.
find_pdk() {
  configured=$1; shift
  for name in "$@"; do
    if [ -n "$configured" ]; then
      set -- "$configured"
    else
      set -- "$PDK_ROOT" "${SCRIPT_TOOLS:-/usr}/share/pdk" /foss/pdks "$HOME/.ciel" "$HOME/.volare" /usr/local/share/pdk
    fi
    for root in "$@"; do
      if [ -n "$root" ] && [ -f "$root/$name/libs.tech/magic/$name.magicrc" ]; then
        PDK_ROOT=$(cd "$root" && pwd); PDK=$name; PDKPATH=$PDK_ROOT/$PDK
        export PDK_ROOT PDK PDKPATH
        return
      fi
    done
  done
  return 1
}

# Changes to a new directory, which is removed in the end. Magic writes a file for every cell. In the
# workspace, that is slow in Docker Desktop, and fails if another user has created the directory.
enter_scratch() {
  scratch_root=${TMPDIR:-/tmp}
  # What is left of jobs that were killed. None takes a day.
  find "$scratch_root"/openhighway-lvs.* -prune -user "$(id -u)" -mtime +0 -exec rm -rf -- {} + 2>/dev/null
  scratch=$(mktemp -d "$scratch_root/openhighway-lvs.XXXXXX") || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  # The trap above is not used if a signal ends the shell.
  trap 'exit 143' HUP INT TERM
  cd "$scratch" && scratch=$PWD || exit 1
}

# Runs a tool so that signals are handled at once, and lines are printed as soon as there are any.
run() {
  if has stdbuf; then set -- stdbuf -oL "$@"; fi
  "$@" < /dev/null 2>&1 &
  wait "$!"
}

run_magic() {
  run magic -dnull -noconsole -rcfile "$PDKPATH/libs.tech/magic/$PDK.magicrc" "$1"
}
