# Stops a command in a warm container with everything that it has started. Fails if something is left.
# $1: seconds until those that do not end by themselves are killed.
: >"$state.stop"
now=$(date +%s)
end=$((now + $1))
told=
while :; do
  leader=
  { read -r leader <"$state.pid"; } 2>/dev/null
  [ -d "/proc/${leader:-none}" ] || leader=
  find_left
  [ -n "$left$leader" ] || break
  now=$(date +%s)
  [ "$now" -lt $((end + 5)) ] || exit 1
  for process in $left; do
    if [ "$now" -ge "$end" ]; then
      kill -KILL "$process" 2>/dev/null
    else
      case " $told " in
        *" $process "*) ;;
        *) kill -TERM "$process" 2>/dev/null; told="$told $process" ;;
      esac
    fi
  done
  pause
done
rm -rf "$scratch"
rm -f "$state.pid"
# The file has to stay for a command that has not begun yet.
[ -z "$told" ] || rm -f "$state.stop"
