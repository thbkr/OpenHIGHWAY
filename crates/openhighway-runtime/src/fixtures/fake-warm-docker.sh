#!/bin/sh
# Stand-in for the docker CLI whose containers stay until they are removed. Each is a file next to the
# script, and its commands run on this computer, in sessions of their own like those of `docker exec`.
# Tests link it into the directory that is the workspace.
here=$(dirname "$0")
# In one piece, because several may run at the same time.
call=$(printf '%s' "$*" | tr '\n' ' ')
echo "$call" >> "$here/calls"
name_of() { while [ "$1" != --name ]; do shift; done; echo "$2"; }
processes_of() { grep -lasF "FAKE_CONTAINER=$1." /proc/[0-9]*/environ | tr -cd '0-9\n'; }
case "$1" in
  image) cat "$here/image" 2>/dev/null || echo '{"Id": "sha256:1", "Config": {}}' ;;
  run)
    if [ "$2" != -d ]; then echo cold; exit 0; fi
    [ ! -f "$here/slow" ] || sleep 1
    [ ! -f "$here/refuse" ] || { echo "no such shell" >&2; exit 127; }
    echo running > "$here/container-$(name_of "$@")" ;;
  container) cat "$here/container-$5" ;;
  exec)
    shift
    # Containers do not have the variables of the client.
    unset TMPDIR
    directory=/workspace
    while :; do
      case "$1" in
        -w) directory=$2; shift 2 ;;
        -e) export "$2"; shift 2 ;;
        *) break ;;
      esac
    done
    container=$1
    shift
    [ -f "$here/container-$container" ] || { echo "No such container: $container" >&2; exit 1; }
    cd "$here/${directory#/workspace}" || exit 126
    FAKE_CONTAINER=$container. setsid -w "$@"
    code=$?
    if [ ! -f "$here/container-$container" ]; then
      # The files of the command, which has the id $5, would have ended with the container.
      rm -rf "/tmp/openhighway-${5:-none}" "/tmp/.openhighway-${5:-none}.pid"
      exit 137
    fi
    exit $code ;;
  rm)
    [ ! -f "$here/slow-removal" ] || sleep 1
    shift 3
    for container in "$@"; do
      rm "$here/container-$container" || exit 1
      kill -KILL $(processes_of "$container") 2>/dev/null
    done
    exit 0 ;;
esac
