#!/usr/bin/env node
// AquaWM config program in JavaScript (Node.js built-ins only, direct socket).
// Edit and save this file for an immediate hot reload.

const net = require("node:net");
const os = require("node:os");
const path = require("node:path");

const CONFIG = {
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
};

function socketPath() {
  if (process.env.AQUAWM_CONFIG_SOCKET) return process.env.AQUAWM_CONFIG_SOCKET;
  if (process.env.XDG_RUNTIME_DIR) {
    return path.join(process.env.XDG_RUNTIME_DIR, "aquawm", "config.sock");
  }
  const uid = typeof process.getuid === "function" ? process.getuid() : os.userInfo().uid;
  return `/tmp/aquawm-${uid}/config.sock`;
}

const sock = net.createConnection(socketPath());
let buffered = "";
let done = false;

function finish(code) {
  if (done) return;
  done = true;
  sock.destroy();
  process.exit(code);
}

sock.setEncoding("utf8");
sock.on("connect", () => {
  const request = {
    jsonrpc: "2.0",
    id: 1,
    method: "apply_config",
    params: { schema_version: 1, revision: 1, config: CONFIG },
  };
  sock.write(JSON.stringify(request) + "\n");
});
sock.on("data", (chunk) => {
  buffered += chunk;
  let newline;
  while ((newline = buffered.indexOf("\n")) >= 0) {
    const line = buffered.slice(0, newline).trim();
    buffered = buffered.slice(newline + 1);
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.id !== 1) continue;
    if (message.error) {
      console.error(JSON.stringify(message.error));
      finish(1);
    } else {
      finish(0);
    }
  }
});
sock.on("error", (error) => {
  console.error(`config: ${error.message}`);
  finish(1);
});
sock.on("close", () => finish(1));
