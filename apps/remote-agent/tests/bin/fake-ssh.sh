#!/bin/sh
# Stand-in for the ssh client: skips the options and runs the command like sshd would, through
# the login shell of the "remote" account. Its home directory is `home` next to the (linked) script.
home=$(cd "$(dirname "$0")" && pwd)/home
while [ "$1" != "--" ]; do shift; done
echo "$2" >> "$home/logins"
if [ "$2" = unreachable ]; then
  echo "ssh: connect to host unreachable port 22: Connection refused" >&2
  exit 255
fi
HOME=$home; export HOME
PATH=$HOME/bin:$PATH; export PATH
# Not `exec`: killing the client must not kill the remote command directly.
cd "$HOME" && sh -c "$3"
