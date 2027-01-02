# What both scripts begin with. $1: the id of the command.
id=$1
shift
state=/tmp/.openhighway-$id
scratch=/tmp/openhighway-$id
pause() { sleep 0.05 2>/dev/null || sleep 1; }

# Sets `left` to the processes of the command $id: those that have its id in their environment, and
# those in the session that `docker exec` has started for it. The shell that leads the session waits
# for them, and is not one of them.
find_left() {
  left=
  marked=$(LC_ALL=C grep -lasF "OPENHIGHWAY_EXEC=$id." /proc/[0-9]*/environ 2>/dev/null)
  for process in /proc/[0-9]*; do
    stat=
    { read -r stat <"$process/stat"; } 2>/dev/null
    # The name before the state is in parentheses, and may have some itself.
    set -- ${stat##*) }
    case ${process#/proc/}:$1 in "$leader":* | *: | *:Z | *:X) continue ;; esac
    case $marked in
      *"$process/environ"*) left="$left ${process#/proc/}" ;;
      *) [ "$4" != "$leader" ] || left="$left ${process#/proc/}" ;;
    esac
  done
}
