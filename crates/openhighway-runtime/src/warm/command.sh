# Runs a command in a warm container, and leaves nothing behind, as if the container had ended with it.
# $1: `1` if only one command at a time may be started. The rest is the command.
leader=$$
alone=$1
shift
echo "$leader" >"$state.pid"
# Whoever stops the command writes one file and then looks for the other, so that one of both notices.
if [ -e "$state.stop" ]; then
  code=143
else
  if mkdir -m 700 "$scratch" 2>/dev/null; then : "${TMPDIR:=$scratch}"; export TMPDIR; fi
  if [ "$alone" = 1 ]; then
    # The command closes the file as soon as its entrypoint is done.
    (flock -w 10 9 2>/dev/null; exec env "OPENHIGHWAY_EXEC=$id." "$@") 9>/tmp/.openhighway-entrypoint
  else
    env "OPENHIGHWAY_EXEC=$id." "$@"
  fi
  code=$?
fi
for attempt in 1 2 3 4 5 6 7 8 9 10; do
  find_left
  [ -n "$left" ] || break
  kill -KILL $left 2>/dev/null
  pause
done
rm -rf "$scratch"
rm -f "$state.stop" "$state.pid"
exit "$code"
