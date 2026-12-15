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

- `crates/aquawm-core` — config model + validation, tiling layouts, exact
  gap geometry, layer geometry, rules with substring/exact/glob matching and
  case-insensitivity, effects config, image decoding (`image`), warning-bar
  fonts (`fontdb` + `fontdue`), path/watch helpers. Pure logic, heavily
  unit-tested.
- `crates/aquawm-proto` — JSON-RPC 2.0 protocol types, events, NDJSON framing.
- `crates/aquawm-config` — config broker thread: Unix socket server, client
  threads, config program spawn/watch/debounce/restart with crash-loop
  backoff, blocking client helper, validation helper.
- `crates/aquawm-ctl` — `aquawm-ctl` CLI and headless `aquawm-configd` host.
- `crates/aquawm-egl` — approved low-level safe-API shim (Wayland source/EGL bootstrap/framebuffer reset/shm+dmabuf copy).
- `vendor/smithay` — locally patched Smithay 0.7 (third-party MIT code) adding tablet-pad protocol objects (`zwp_tablet_pad_v2`, pad groups/rings/strips) and XDND drag-and-drop bridging (`X11Wm`/`XwmOfferData` plus the generic input DnD helpers).
- `crates/aquawm` — the compositor binary:
  - Smithay + calloop + pure-Rust `wayland-server`, winit/GLES nested backend
    and udev/DRM/GBM/libseat/libinput hardware backend;
  - xdg-shell toplevels/tiling (master, dwindle, grid, monocle), workspaces
    with per-workspace layouts, floating, maximized, fullscreen (full output),
    sticky windows, exact odd/even gaps, MRU focus history and Alt-Tab-style
    MRU cycling, swap/master-resize actions, window rules, state protocol,
    actions, and explicit xdg-shell popup grabs (pointer + keyboard);
  - layer-shell (`wlr-layer-shell`) with exclusive zones, layer popups,
    frame callbacks, and pointer/keyboard focus forwarding (exclusive and
    on-demand keyboard interactivity);
  - protocol support: linux-dmabuf-v1 (v3 global advertising renderer
    formats), viewporter, fractional-scale, xdg-decoration, xdg-activation,
    wp_cursor_shape, pointer-constraints + relative-pointer, idle-inhibit,
    keyboard-shortcuts-inhibit, ext-session-lock, ext-foreign-toplevel-list,
    wlr-data-control, ext-data-control, primary-selection and data_device,
    client drag-and-drop with icon rendering, `wlr-screencopy-v1` and
    `ext-image-copy-capture-v1` (wl_shm and linux-dmabuf output capture with
    cursor option),
    `wp_presentation`, `zwp_virtual_keyboard_v1`,
    `zwlr_virtual_pointer_v1`, `zwp_text_input_manager_v3` and
    `zwp_input_method_manager_v2` (IME popup surfaces supported),
    `zwlr_gamma_control_manager_v1` (applied to DRM CRTC gamma ramps) and
    `zwp_tablet_manager_v2` / `zwp_tablet_tool_v2` / `zwp_tablet_pad_v2`
    tablet tool and pad input (buttons/groups/rings/strips);
  - input: keyboard, pointer (absolute + relative motion), touch, scroll,
    touchpad gestures passed through grabs, client cursor images, pointer
    locks, keyboard shortcuts inhibitors, and session-lock input blocking;
  - clipboard: data_device, primary selection, wlr-data-control and
    ext-data-control, with bidirectional XWayland clipboard/primary bridging;
    drag-and-drop bridges X11 XDND and Wayland data_device in both directions
    (including file/text mime transfer);
  - XWayland with an X11 WM (`X11Wm`/`XwmHandler`) sharing the same tiling,
    float, fullscreen, maximize, workspace and rule flows; X11 keyboard focus,
    close, title/class notifications, override-redirect handling, and rule
    re-evaluation; `--no-xwayland` to disable X11 support;
  - rendering pipeline: cover-fit wallpaper, background/bottom/top/overlay
    layer-shell surfaces (including popups), rounded-corner windows (offscreen
    texture + signed-distance shader, cached/reused per-window textures),
    animated focus-border colors, soft rounded drop shadows (floating only or
    `all_windows`), configurable window and inactive opacity, **Dual Kawase
    blur** with progressive half-resolution downsample/upsample passes, true
    backdrop blur behind translucent windows (opaque windows composited into
    the blurred backdrop), fallback warning bar, software cursor (client
    cursor images supported);
  - animations: eased window move interpolation, window open fade, window
    close fade from the last rendered frame, direction-aware workspace-switch
    slide/fade with previous-workspace frame ghosts, and focus-border color
    transitions; curves `linear`, `ease-out`, `ease-in-out` and `spring`;
  - outputs and lifecycle: DRM modes from `config.outputs` (exact connector
    name then wildcard, omitted fields default to the monitor's native mode:
    highest supported resolution and highest refresh rate; unknown modes fall
    back to native), per-output scale factor
    (`outputs[].scale`, 0.5..=4.0 including fractional values) with layout in
    logical coordinates and physical-pixel render targets/offscreen effects,
    window textures, cursors and screen capture, fractional-scale propagation
    to clients, VRR toggling (`vrr = 1` always, `2` fullscreen-only), session
    pause/activate handling, and clean SIGINT/SIGTERM shutdown with socket
    cleanup.
- `examples/` — config programs in Python (`config.py`, `config.sh`), a raw
  JSON snapshot (`config.json`), and a Rust example in
  `crates/aquawm-proto/examples/rust_config.rs`.
- `languages/` — runnable config program examples for C, C++, Rust, Zig, Go,
  Java, Python, JavaScript, TypeScript, Perl, Ruby, PHP, Lua, Bash and Fish,
  with a launcher/source layout and instant hot reload in every language. See
  [`languages/README.md`](languages/README.md).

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
- Config program edits are watched recursively with `notify`/inotify
  (10 ms debounce): saving the program or any sibling source/helper file in
  its directory tree broadcasts `reload_requested`, respawns one-shot
  programs, and restarts running long-running programs so edits in any
  language apply instantly. Hidden/build/cache directories and generated
  artifacts are ignored to avoid compiler/editor reload loops; successful
  one-shot exits are not throttled, while failing scripts/builds use
  exponential backoff that is cleared immediately by the next source save.
  Compiled-language examples rebuild into a hidden `.build/` directory only
  when their source changes.
- Methods: `apply_config`, `get_state`, `spawn`, `run_action`,
  `close_window`, `focus_window`, `move_window`, `set_window_floating`,
  `switch_workspace`, `quit`. `close_window` handles both Wayland and X11
  windows.
- Events: `window_opened`, `window_closed`, `window_title_changed`,
  `focus_changed`, `workspace_changed`, `layout_changed`, `xwayland_ready`,
  `output_added`, `output_removed`, `config_applied`, `config_error`,
  `reload_requested`, `binding_pressed`, `shutdown`.
- State snapshots include `x11_display` once XWayland is ready, plus
  `maximized`/`sticky` per window and the active workspace's layout.
- Output entries accept `name`, `width`, `height`, `refresh` and `scale`
  (empty name is a wildcard; exact connector name wins over wildcard).
- Default wallpaper is `/home/csemanpeter/Képek/Wallpapers/SnowyPines.jpg`;
  override it with the top-level `wallpaper` config field.
- Rules accept `floating`, `workspace`, `fullscreen`, `maximized`, `sticky`,
  `opacity`, and `border_color`; `match` fields support `ignore_case` and
  `match_mode` (`substring`, `exact`, `glob` with `*`/`?`).
- Built-in keybinding actions include `focus-next`/`focus-prev` (MRU
  Alt-Tab cycling, cleared on key release), `focus-last`,
  `toggle-fullscreen`, `toggle-maximized`, `toggle-sticky`,
  `layout <name>`, `grow-master`/`shrink-master`, `swap-next`/`swap-prev`,
  and `workspace-next`/`workspace-prev`.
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
aquawm-ctl --socket <sock> action layout grid
aquawm-ctl --socket <sock> action toggle-fullscreen
aquawm-ctl --socket <sock> close <id>
aquawm-ctl --socket <sock> focus <id>
aquawm-ctl --socket <sock> move <id> <workspace>
aquawm-ctl --socket <sock> float <id>
aquawm-ctl --socket <sock> switch-workspace <workspace>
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
  falls back to the native (highest resolution/refresh) driver-listed mode
  when a configured mode is not offered by the driver (it never synthesizes
  custom modes).
- XWayland is spawned eagerly at startup (idle until an X11 client connects)
  unless `--no-xwayland` is passed; true lazy spawn on first X connection is
  not implemented.
- linux-dmabuf exposes a v3 format global without v4 per-surface feedback;
  screen capture dmabuf buffers require linear single-plane ABGR/XBGR buffers.
- Gamma control is applied on DRM hardware and accepted as a no-op on winit.
  Tablet pad buttons/groups/rings/strips are supported via a patched local
  Smithay copy and a secondary libinput pad source; hardware LED feedback is
  accepted as a no-op. Presentation feedback is emitted for
  toplevel/layer/lock surfaces on each composed frame.
- Window rules are evaluated at first commit and re-evaluated when
  app_id/class/title or config rules change. Removing a workspace rule leaves
  the window on its current workspace instead of restoring the previous one.

## License

MIT — see [LICENSE](LICENSE).

## Testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
./scripts/check-no-unsafe.sh
```

The test suite covers core geometry/config/protocol logic including exact
odd/even gaps, richer rules and match modes, new actions, animation curves
and colors, config broker spawning/watching/throttling, recursive source-file
hot reload and long-running program restart, deferred config program startup,
CLI end-to-end flows, language config programs, and error handling. Nested runtime checks also cover Wayland protocol globals,
XWayland windows, rich rule outcomes, MRU focus restoration on close,
per-window actions, bidirectional X11 clipboard bridging, and signal
shutdown.
