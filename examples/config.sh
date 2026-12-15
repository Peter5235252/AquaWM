#!/bin/sh
# AquaWM config program written in POSIX shell, delegating JSON transport to
# `aquawm-ctl` so any language with subprocess support can configure AquaWM.
#
#   ./examples/config.sh
#
# aquawm-ctl reads the socket from AQUAWM_CONFIG_SOCKET (exported by the
# compositor for its config program) or --socket.
set -eu

CTL="${AQUAWM_CTL:-aquawm-ctl}"

tmp="$(mktemp "${TMPDIR:-/tmp}/aquawm-config.XXXXXX.json")"
trap 'rm -f "$tmp"' EXIT INT TERM

cat >"$tmp" <<'JSON'
{
  "gaps": 8,
  "mfact": 0.6,
  "nmaster": 1,
  "workspaces": 4,
  "layout": "master",
  "terminal": "kitty",
  "decorations": {
    "corner_radius": 10,
    "border_width": 2,
    "active_border": "#4ea1ff",
    "inactive_border": "#3a3a44",
    "shadow": {"enabled": true, "size": 18, "opacity": 0.35, "all_windows": false}
  },
  "animations": {
    "enabled": true,
    "duration_ms": 180,
    "curve": "ease-out",
    "window_close": true,
    "border_transition": true
  },
  "effects": {
    "window_opacity": 1.0,
    "inactive_opacity": 1.0
  }
}
JSON

"$CTL" apply "$tmp"
