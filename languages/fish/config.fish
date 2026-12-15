#!/usr/bin/env fish
# AquaWM config program in Fish.
# Delegates transport to `aquawm-ctl apply -` (override binary with AQUAWM_CTL).
# Edit and save this file to hot-reload immediately.

set -l ctl aquawm-ctl
if set -q AQUAWM_CTL
    set ctl $AQUAWM_CTL
end

printf '%s\n' '{
  "gaps": 8,
  "mfact": 0.6,
  "nmaster": 1,
  "workspaces": 4,
  "layout": "dwindle",
  "split_ratio": 0.5,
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
}' | $ctl apply -
