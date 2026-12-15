#!/usr/bin/env lua
-- AquaWM config program in Lua.
-- Lua's standard library has no Unix-domain socket API, so this delegates to
-- `aquawm-ctl apply -` (via AQUAWM_CTL to override the binary). The compositor
-- exports AQUAWM_CONFIG_SOCKET to this process for every language alike.
-- Save this file to hot-reload immediately.

local CONFIG = [[
{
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
}
]]

local ctl = os.getenv("AQUAWM_CTL") or "aquawm-ctl"
local pipe = assert(io.popen(ctl .. " apply -", "w"))
pipe:write(CONFIG)
local ok, _, code = pipe:close()
if ok == true or ok == 0 then
  os.exit(0)
end
os.exit(code or 1)
