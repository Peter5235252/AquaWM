#!/usr/bin/env ruby
# AquaWM config program in Ruby (stdlib only, direct Unix socket).
# Edit and save this file to hot-reload immediately.

require "json"
require "socket"

CONFIG = {
  gaps: 8,
  mfact: 0.6,
  nmaster: 1,
  workspaces: 4,
  layout: "dwindle",
  split_ratio: 0.5,
  terminal: "kitty",
  decorations: {
    corner_radius: 10,
    border_width: 2,
    active_border: "#4ea1ff",
    inactive_border: "#3a3a44",
    shadow: {
      enabled: true,
      size: 18,
      opacity: 0.35,
      all_windows: false,
    },
  },
  animations: {
    enabled: true,
    duration_ms: 180,
    curve: "ease-out",
    window_close: true,
    border_transition: true,
  },
  effects: { window_opacity: 1.0, inactive_opacity: 1.0 },
}.freeze

def socket_path
  override = ENV["AQUAWM_CONFIG_SOCKET"]
  return override if override && !override.empty?
  runtime = ENV["XDG_RUNTIME_DIR"]
  return File.join(runtime, "aquawm", "config.sock") if runtime && !runtime.empty?
  "/tmp/aquawm-#{Process.uid}/config.sock"
end

begin
  UNIXSocket.open(socket_path) do |sock|
    request = {
      jsonrpc: "2.0",
      id: 1,
      method: "apply_config",
      params: { schema_version: 1, revision: 1, config: CONFIG },
    }
    sock.puts(JSON.generate(request))
    while (line = sock.gets)
      next if line.strip.empty?
      message = JSON.parse(line)
      next unless message["id"] == 1
      if message["error"]
        warn JSON.generate(message["error"])
        exit 1
      end
      exit 0
    end
  end
rescue SystemCallError => e
  warn "config: #{e.message}"
  exit 1
end

warn "config: connection closed without response"
exit 1
