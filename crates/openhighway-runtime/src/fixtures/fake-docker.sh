#!/bin/sh
# Stand-in for the docker CLI: records its calls next to itself and mimics the subcommands that
# DockerRuntime relies on. Tests link it into a directory of their own.
here=$(dirname "$0")
echo "$*" >> "$here/calls"
if [ -f "$here/problem" ]; then cat "$here/problem" >&2; exit 1; fi
case "$1" in
  version) echo 99.0 ;;
  image)
    if [ "$2" = ls ]; then printf 'busybox:latest\nhpretl/iic-osic-tools:latest\nopenroad/orfs:latest\n'
    else [ "$5" = openroad/orfs:latest ] || { echo "No such image" >&2; exit 1; }; fi ;;
  run)
    echo hello; echo 'WARNING: careful' >&2
    if [ -f "$here/block" ]; then
      touch "$here/started"
      while [ ! -f "$here/stopped" ]; do sleep 0.05; done
      exit 143
    fi
    exit "$(cat "$here/exit" 2>/dev/null || echo 0)" ;;
  stop) touch "$here/stopped" ;;
  ps)
    cat "$here/containers"
    # What there is the next time.
    if [ -f "$here/containers.next" ]; then mv "$here/containers.next" "$here/containers"; fi ;;
  # Like the real one, it tells what it has removed, and does not mind if that was nothing.
  rm) [ "$4" = "$(cat "$here/vanished" 2>/dev/null)" ] || echo "$4" ;;
esac
