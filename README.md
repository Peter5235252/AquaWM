# AquaWM

AquaWM is a memory-safe tiling Wayland compositor written in **Rust** on
[Smithay](https://github.com/Smithay/smithay). It is a complete port of the
original **C++** AquaWM codebase built on **wlroots**, replacing wlroots with
Smithay and embedded Lua configuration with a language-agnostic JSON-RPC
configuration protocol, plus a built-in effects/decorations pipeline.

## Safety policy

- Every first-party crate is compiled with `unsafe_code = "forbid"`.
- `./scripts/check-no-unsafe.sh` fails if `unsafe` appears in first-party
  sources.
- The single approved exception is `crates/aquawm-egl` (compiled as
  `aquawm_egl`), a low-level safe-API shim. It contains minimal documented
  `unsafe` blocks for:
  - calloop's `Poll::register` inside a `WaylandSource` that owns the
    Wayland `Display` and unregisters it through calloop's lifecycle;
  - Smithay's `EGLDisplay::new` / `GlesRenderer::new` on the DRM/udev path
    (single-threaded rendering invariant).
- The compositor is now Rust/Smithay throughout: no C++ or wlroots remains, and Lua is not embedded.

## Workspace

- `crates/aquawm-core` — config model + validation, tiling layouts, layers
  rules, effects config, image decoding (`image`), warning-bar fonts
  (`fontdb` + `fontdue`), path/watch helpers. Pure logic, heavily unit-tested.
- `crates/aquawm-proto` — JSON-RPC 2.0 protocol types, events, NDJSON framing.
- `crates/aquawm-config` — config broker thread: Unix socket server, client
  threads, config program spawn/watch/debounce/restart with crash-loop
  backoff, blocking client helper, validation helper.
- `crates/aquawm-ctl` — `aquawm-ctl` CLI and headless `aquawm-configd` host.
- `crates/aquawm-egl` — approved low-level safe-API shim.
- `crates/aquawm` — the compositor binary:
  - Smithay + calloop + pure-Rust `wayland-server`, winit/GLES nested backend
    and udev/DRM/GBM/libseat/libinput hardware backend;
  - xdg-shell toplevels/tiling (master, dwindle, grid, monocle), workspaces,
    floating, focus cycle, rules, state protocol, actions;
  - layer-shell (`wlr-layer-shell`) with exclusive zones, layer popups,
    frame callbacks, and pointer/keyboard focus forwarding (exclusive and
    on-demand keyboard interactivity);
  - clipboard: data_device, primary selection, wlr-data-control and
    ext-data-control, with bidirectional XWayland clipboard/primary bridging;
  - XWayland with an X11 WM (`X11Wm`/`XwmHandler`) sharing the same tiling,
    float, fullscreen, workspace and rule flows; X11 keyboard focus, close,
    title/class notifications, override-redirect handling, and rule
    re-evaluation; `--no-xwayland` to disable X11 support;
  - rendering pipeline: cover-fit wallpaper, background/bottom/top/overlay
    layer-shell surfaces (including popups), rounded-corner windows (offscreen
    texture + signed-distance shader), animated focus-border colors, soft
    rounded drop shadows (floating only or `all_windows`), configurable window
    and inactive opacity, frosted-glass backdrop blur (multi-pass blur of the
    background/wallpaper and lower layers), fallback warning bar, software
    cursor (client cursor images supported);
  - animations: eased window move interpolation, window open fade, window
    close fade from the last rendered frame, workspace-switch slide/fade, and
    focus-border color transitions; curves `linear`, `ease-out`, `ease-in-out`
    and `spring`;
  - outputs and lifecycle: DRM fixed modes from `config.outputs` (listed modes
    preferred, exact connector name then wildcard, omitted fields fall back to
    preferred; unknown modes fall back to preferred), VRR toggling (`vrr = 1`
    always, `2` fullscreen-only), session pause/activate handling, and clean
    SIGINT/SIGTERM shutdown with socket cleanup.
- `examples/` — config programs in Python (`config.py`, `config.sh`), a raw
  JSON snapshot (`config.json`), and a Rust example in
  `crates/aquawm-proto/examples/rust_config.rs`.

## Configuration model (any language)

There is no embedded scripting language. A config program written in any
language connects to the compositor's Unix socket and speaks JSON-RPC 2.0
over newline-delimited JSON.

- Socket: `$AQUAWM_CONFIG_SOCKET`, else `$XDG_RUNTIME_DIR/aquawm/config.sock`,
  else `/tmp/aquawm-<uid>/config.sock` (file mode `0600`, dir `0700`).
- `aquawm [--config-prog <executable>]`; without `--config-prog` it uses
  `~/.config/aquawm/config` if executable.
- The compositor sets `AQUAWM_CONFIG_SOCKET`, `AQUAWM_PROTOCOL_VERSION` and
  `WAYLAND_DISPLAY` for the config program; once XWayland is ready it also
  sets `DISPLAY` (the config program is started after XWayland readiness, or
  immediately when XWayland is disabled/unavailable).
- One-shot programs may apply a snapshot and exit; long-running programs stay
  connected for events and re-apply on `reload_requested`.
- Config program edits are watched with `notify`/inotify (150 ms debounce):
  saves broadcast `reload_requested` and respawn an exited one-shot program;
  quick crash loops are throttled with exponential backoff.
- Methods: `apply_config`, `get_state`, `spawn`, `run_action`,
  `close_window`, `focus_window`, `move_window`, `set_window_floating`,
  `switch_workspace`, `quit`.
- Events: `window_opened`, `window_closed`, `window_title_changed`,
  `focus_changed`, `workspace_changed`, `layout_changed`, `xwayland_ready`,
  `output_added`, `output_removed`, `config_applied`, `config_error`,
  `reload_requested`, `binding_pressed`, `shutdown`.
- State snapshots include `x11_display` once XWayland is ready.
- Snapshot validation is atomic: invalid snapshots return `CONFIG_INVALID`
  with per-field messages and leave the previous config untouched.
- Workspace indices in protocol state/commands are zero-based; legacy
  keybinding actions `workspace`/`move-to-workspace` remain 1-based.

## Running

Nested under an existing Wayland/X11 session (default when
`WAYLAND_DISPLAY`/`DISPLAY` is set):

```sh
cargo run -p aquawm -- --config-prog ./examples/config.py
```

Inside the nested window, launch apps with the printed
`WAYLAND_DISPLAY=wayland-N` (and `DISPLAY=:M` for X11 apps once XWayland is
ready). Or use `--command 'alacritty'` to spawn a command on the nested
display. The config socket is printed at startup; control it with:

```sh
aquawm-ctl --socket <sock> state
aquawm-ctl --socket <sock> apply examples/config.json
aquawm-ctl --socket <sock> action cycle-layout
aquawm-ctl --socket <sock> quit
```

Hardware (DRM/KMS, from a TTY; requires seatd/logind session):
`aquawm --backend udev` (auto selects udev when no nested display env is set).
Backend selection: `--backend auto|winit|udev`. Add `--no-xwayland` to skip
starting XWayland/X11 support.

### Dependencies (Arch/CachyOS)

`base-devel pkgconf libinput seatd systemd-libs libxkbcommon mesa libdrm`
plus runtime `xwayland` and a terminal (`kitty`/`alacritty`). No wlroots,
Lua, libjpeg/libpng, FreeType or Fontconfig development packages are needed.

NixOS: `nix develop`, `nix build`, or import `nixosModules.aquawm` and set
`programs.aquawm.enable = true;`.

## Known gaps / parity notes

- Tiling still assumes a single output (as in the original). Hardware backend
  handles one GPU/output and does not yet hotplug outputs dynamically.
- Hardware udev/DRM backend has not been runtime-verified on a TTY/KMS
  session from inside a running desktop session; it needs a manual bare-metal
  test. It handles one GPU/output at a time, ignores hotplugged outputs, and
  falls back to the preferred driver-listed mode when a configured mode is
  not offered by the driver (it never synthesizes custom modes).
- XWayland is spawned eagerly at startup (idle until an X11 client connects)
  unless `--no-xwayland` is passed; true lazy spawn on first X connection is
  not implemented.
- Explicit xdg-shell popup grabs (pointer/keyboard grab on popups) are not
  implemented; layer-shell keyboard interactivity and pointer focus are.
- Window rules are evaluated at first commit and re-evaluated when
  app_id/class/title or config rules change, only adjusting geometry when the
  matching rule outcome changes.

## License

MIT — see [LICENSE](LICENSE).

## Testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
./scripts/check-no-unsafe.sh
```

The test suite covers core geometry/config/protocol logic, animation curves
and colors, config broker spawning/watching/throttling, deferred config
program startup, CLI end-to-end flows, a Python config program, and error
handling. Nested runtime checks also cover XWayland windows, title/class rule
re-evaluation, bidirectional X11 clipboard bridging, and signal shutdown.
