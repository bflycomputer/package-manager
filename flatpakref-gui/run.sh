#!/bin/sh
# Runs the GUI tests on a private, invisible Broadway display with no session bus.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
runtime=$(mktemp -d)
XDG_RUNTIME_DIR=$runtime gtk4-broadwayd --unixsocket="$runtime/http" :7 >/dev/null 2>&1 &
server=$!
trap 'kill $server; rm -rf "$runtime"' EXIT
for _ in $(seq 100); do [ -S "$runtime/broadway8.socket" ] && break; sleep 0.05; done
cd "$here"
env -u DISPLAY -u WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS=disabled: XDG_RUNTIME_DIR="$runtime" \
  GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 NO_AT_BRIDGE=1 PYTHONDONTWRITEBYTECODE=1 \
  python3 tests.py "$@"
