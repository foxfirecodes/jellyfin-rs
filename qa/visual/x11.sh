#!/usr/bin/env bash
# Launch one app in a private X11 session for the visual QA capture commands.
set -euo pipefail

if (( $# == 0 )); then
  printf 'Usage: %s COMMAND [ARGUMENTS ...]\n' "$0" >&2
  exit 2
fi

session=$(mktemp -d -t jellyfin-visual.XXXXXXXX)
Xvfb -displayfd 3 -screen 0 1440x1000x24 -dpi 96 -nolisten tcp \
  3>"$session/display" >"$session/xvfb.log" 2>&1 &
xvfb=$!
trap 'kill "$xvfb" 2>/dev/null || true; wait "$xvfb" 2>/dev/null || true' EXIT

for _ in {1..80}; do
  [[ -s "$session/display" ]] && break
  kill -0 "$xvfb"
  sleep .05
done
if [[ ! -s "$session/display" ]]; then
  printf 'Xvfb did not start. See %s/xvfb.log\n' "$session" >&2
  exit 1
fi
mkdir -m 700 "$session/runtime"
export XDG_RUNTIME_DIR="$session/runtime"
export DISPLAY=":$(cat "$session/display")"
export XDG_CONFIG_HOME="${JELLYFIN_QA_CONFIG_HOME:-$session/config}"
export XDG_CACHE_HOME="$session/cache" XDG_DATA_HOME="$session/data"
export LIBGL_ALWAYS_SOFTWARE=1 GDK_SCALE=1 QT_SCALE_FACTOR=1 WINIT_X11_SCALE_FACTOR=1
unset WAYLAND_DISPLAY
printf 'Display %s · session %s\n' "$DISPLAY" "$session"
printf 'Find the client ID with DISPLAY=%s xdotool search --onlyvisible --name TITLE\n' "$DISPLAY"
dbus-run-session -- bash -c '
  xfwm4 --compositor=off --sm-client-disable >"$1/wm.log" 2>&1 &
  shift
  exec "$@"
' visual "$session" "$@"
