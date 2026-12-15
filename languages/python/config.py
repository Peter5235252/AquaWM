#!/usr/bin/env python3
"""AquaWM config program in Python (stdlib only, direct JSON-RPC socket).

Edit this file while AquaWM is running: the compositor watches the config
program's directory recursively and immediately respawns this program, which
re-applies the snapshot below.
"""

import json
import os
import socket
import sys

CONFIG = {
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
        "shadow": {
            "enabled": True,
            "size": 18,
            "opacity": 0.35,
            "all_windows": False,
        },
    },
    "animations": {
        "enabled": True,
        "duration_ms": 180,
        "curve": "ease-out",
        "window_close": True,
        "border_transition": True,
    },
    "effects": {"window_opacity": 1.0, "inactive_opacity": 1.0},
}


def socket_path():
    override = os.environ.get("AQUAWM_CONFIG_SOCKET")
    if override:
        return override
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if runtime:
        return os.path.join(runtime, "aquawm", "config.sock")
    return f"/tmp/aquawm-{os.getuid()}/config.sock"


def main():
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.connect(socket_path())
        stream = sock.makefile("rwb", buffering=0)
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "apply_config",
            "params": {"schema_version": 1, "revision": 1, "config": CONFIG},
        }
        stream.write((json.dumps(request, separators=(",", ":")) + "\n").encode())
        for raw in stream:
            line = raw.strip()
            if not line:
                continue
            message = json.loads(line)
            if message.get("id") != 1:
                continue
            if "error" in message:
                print(json.dumps(message["error"]), file=sys.stderr)
                return 1
            return 0
    print("config: connection closed without response", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
