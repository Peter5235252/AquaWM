#!/usr/bin/env node
// AquaWM config program in TypeScript (Node.js built-ins only, direct socket).
// Node.js 23.6+ runs erasable TypeScript directly; edit and save this file for
// an immediate hot reload.

import net from "node:net";
import os from "node:os";
import path from "node:path";

type JsonObject = Record<string, unknown>;

const CONFIG: JsonObject = {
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

function socketPath(): string {
  const override = process.env.AQUAWM_CONFIG_SOCKET;
  if (override) return override;
  const runtime = process.env.XDG_RUNTIME_DIR;
  if (runtime) return path.join(runtime, "aquawm", "config.sock");
  const uid = typeof process.getuid === "function" ? process.getuid() : os.userInfo().uid;
  return `/tmp/aquawm-${uid}/config.sock`;
}

const sock: net.Socket = net.createConnection(socketPath());
let buffered = "";
let done = false;

function finish(code: number): never {
  if (!done) {
    done = true;
    sock.destroy();
    process.exit(code);
  }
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
sock.on("data", (chunk: string) => {
  buffered += chunk;
  let newline: number;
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
sock.on("error", (error: Error) => {
  console.error(`config: ${error.message}`);
  finish(1);
});
sock.on("close", () => finish(1));
