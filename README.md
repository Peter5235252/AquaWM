# AquaWM

> [!WARNING]
> **AquaWM is an experimental, fast-moving project under active development.**
> **There will be breaking changes.** Configuration fields and defaults,
> JSON-RPC methods/events/state snapshots, keybinding and action semantics,
> CLI flags, rendering/layout behavior, and internal APIs may change or be
> removed at any time without migration shims or deprecation periods. Existing
> config programs, scripts, and saved snapshots may stop working after an
> update. Pin a commit if you need stability, keep your config in version
> control, and test changes in a nested session first. AquaWM is not
> production-ready and comes with no stability or daily-driver guarantee.

AquaWM is an experimental tiling Wayland compositor written in **Rust** on
[Smithay](https://github.com/Smithay/smithay). It began as a port of the
original **C++** AquaWM codebase (which used **wlroots** and embedded Lua):
AquaWM replaces wlroots with Smithay and replaces embedded scripting with a
language-agnostic JSON-RPC configuration protocol. It is **not** a drop-in or
parity-complete replacement; features, defaults, and behavior still differ
from the original and continue to change. The tree currently includes a
built-in eye-candy pipeline: rounded corners, borders, shadows, animations,
opacity effects, and per-window **Dual Kawase backdrop blur** behind
transparent windows.

## Project status and compatibility

- **Stability: experimental and fast-moving.** Breaking changes are expected,
  not exceptional. There are no compatibility guarantees between commits or
  releases.
- **No stable API contract.** `schema_version` in config snapshots and
  `AQUAWM_PROTOCOL_VERSION` over the config socket identify the current
  development interfaces; they do not promise backward compatibility. Unknown
  config fields are rejected, so even additive schema changes can break
  existing config programs until they are updated.
- **Uneven verification.** Pure logic and the nested winit path get the most
  testing. The DRM/udev hardware path has been exercised mainly on one machine
  with one GPU and one monitor. Multi-monitor hotplug, multi-GPU, XWayland,
  input edge cases, protocol combinations, and varied GPU/driver setups are
  less tested or untested.
- **Documentation can lag the code.** This README and the examples describe
  the current tree as best they can, but behavior can change faster than the
  docs. Treat the source and `aquawm-ctl state` output as authoritative.
- **Practical advice:** pin a known-good commit, keep configs in version
  control, expect to edit configs after updates, avoid depending on exact
  defaults or event ordering, and report or fix docs that have drifted.

## Safety policy

This is a lint-enforced policy, not a formal proof of correctness or a security
audit. First-party crates forbid `unsafe`, but logic bugs, rendering bugs,
protocol mistakes, and issues in third-party code (including the vendored
Smithay tree and `unsafe` inside external crates) are still possible.

- Every first-party crate is compiled with `unsafe_code = "forbid"`.
- `./scripts/check-no-unsafe.sh` fails if `unsafe` appears in first-party
  sources.
- The single approved exception is `crates/aquawm-egl` (compiled as
  `aquawm_egl`), a low-level safe-API shim. It contains minimal documented
  `unsafe` blocks for:
  - calloop's `Poll::register` inside a `WaylandSource` that owns the
    Wayland `Display` and unregisters it through calloop's lifecycle;
  - Smithay's `EGLDisplay::new` / `GlesRenderer::new` on the DRM/udev path
    (single-threaded rendering invariant);
  - re-binding framebuffer 0 after offscreen render passes (`reset_framebuffer`);
  - copying captured output pixels into client `wl_shm` / linear `dmabuf`
    buffers for screencopy and image capture (bounds checked, borrow confined
    to the copy callback).
- The compositor is Rust/Smithay throughout: no C++ or wlroots code remains in
  this repository, and Lua is not embedded. A legacy
  `~/.config/tilewm/init.lua` path is only honored as an executable
  config-program pathname when the new config path does not exist; its contents
  are never interpreted by the compositor.

## Workspace

- `crates/aquawm-core` — config model + validation, tiling layouts, exact
  gap geometry, layer geometry, rules with substring/exact/glob matching and
  case-insensitivity, effects config (decorations, animations, blur), image
  decoding (`image`), warning-bar fonts (`fontdb` + `fontdue`), path and
  watch-relevance helpers. Pure logic covered by unit tests, though not every
  edge case is tested.
- `crates/aquawm-proto` — JSON-RPC 2.0 protocol types, events, NDJSON framing.
- `crates/aquawm-config` — config broker thread: Unix socket server, client
  threads, config program spawning, recursive source-file watching, 10 ms
  debounced hot reload, one-shot respawn / long-running restart logic with
  crash-loop backoff, blocking client helper, validation helper.
- `crates/aquawm-ctl` — `aquawm-ctl` CLI and headless `aquawm-configd` host.
- `crates/aquawm-egl` — approved low-level safe-API shim (Wayland source,
  EGL/GLES bootstrap, framebuffer reset, shm/dmabuf capture copy).
- `vendor/smithay` — a locally patched snapshot of Smithay 0.7 (third-party
  MIT code, including its own `unsafe` code) adding tablet-pad protocol
  objects (`zwp_tablet_pad_v2`, pad groups/rings/strips) and XDND
  drag-and-drop bridging (`X11Wm`/`XwmOfferData` plus the generic input DnD
  helpers). Local patches may be rebased or dropped as upstream evolves.
- `crates/aquawm` — the compositor binary. The list below describes what is
  implemented in this tree; it is not a claim that every feature and
  interaction is complete, stable, or equally well tested:
  - Smithay + calloop + pure-Rust `wayland-server`, winit/GLES nested backend,
    and udev/DRM/GBM/libseat/libinput hardware backend;
  - xdg-shell toplevels/tiling (master, dwindle, grid, monocle), workspaces
    with per-workspace layouts, floating, maximized, fullscreen (full output),
    sticky windows, exact odd/even gaps, MRU focus history and Alt-Tab-style
    MRU cycling, swap/master-resize actions, window rules, state protocol,
    actions, and explicit xdg-shell popup grabs (pointer + keyboard); tiling
    uses an explicit per-output order (stable across hidden windows and
    workspace moves), reduces gaps uniformly when the usable area is too small
    so every tile stays valid, supports layout changes without losing
    user-selected per-workspace layouts, opens floating-rule windows centered
    in a cascade, keeps only one fullscreen window per output, exits
    maximized/fullscreen before interactive move/resize, defers tiling-detach
    until a drag crosses the click threshold, hit-tests against the painted
    tile rect, and keeps floating windows reachable inside their output;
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
    cursor option), `wp_presentation`, `zwp_virtual_keyboard_v1`,
    `zwlr_virtual_pointer_v1`, `zwp_text_input_manager_v3` and
    `zwp_input_method_manager_v2` (IME popup surfaces supported),
    `zwlr_gamma_control_manager_v1` (applied to DRM CRTC gamma ramps), and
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
    cached per-window blurred backdrops (invalidated by a scene revision so
    idle redraws skip offscreen window/blur work),
    animated focus-border colors, soft rounded drop shadows (floating only or
    `all_windows`), configurable window and inactive opacity, and **Dual
    Kawase backdrop blur** with progressive half-resolution
    downsample/upsample passes. Blur is rendered per window from the scene
    underneath (background plus lower windows), masked to the window's rounded
    shape, so the surrounding desktop stays crisp and translucent/transparent
    windows reveal a true blurred backdrop. If blur shaders fail to compile
    the compositor degrades gracefully to an unblurred scene. Also includes
    the fallback-config warning bar and software cursor (client cursor images
    supported);
  - animations: eased window move interpolation, window open fade, window
    close fade from the last rendered frame, direction-aware workspace-switch
    slide/fade with previous-workspace frame ghosts, and focus-border color
    transitions; curves `linear`, `ease-out`, `ease-in-out` and `spring`;
  - outputs and lifecycle: multi-output support over multiple connectors on
    the active DRM device, with outputs laid out left-to-right in desktop
    space, per-output active workspaces and workspace layouts, independent
    tiling/floating/maximized/fullscreen arrangement, per-output scale,
    layer-shell maps, presentation feedback, capture, VRR (`vrr = 1` always,
    `2` fullscreen-only) and gamma; connector add/remove hotplug and mode/scale
    changes reflow and compact the horizontal topology (transferring views from
    a removed output to the remaining output's active workspace and repairing
    focus); DRM modes come from `config.outputs` (exact connector
    name then wildcard; omitted fields default to native mode: highest
    resolution and progressive highest refresh; unknown modes fall back to
    native); fractional scale propagation, session pause/activate handling,
    and clean SIGINT/SIGTERM shutdown with socket cleanup.
- `examples/` — config programs in Python (`config.py`) and POSIX shell
  (`config.sh`), a raw JSON snapshot (`config.json`), and a Rust example in
  `crates/aquawm-proto/examples/rust_config.rs`.
- `languages/` — runnable config program examples for C, C++, Rust, Zig, Go,
  Java, Python, JavaScript, TypeScript, Perl, Ruby, PHP, Lua, Bash and Fish,
  with a compiled-launcher/source layout and instant hot reload in every
  language. See [`languages/README.md`](languages/README.md).
- `sessions/` — login-manager wrapper (`aquawm-session`) and Wayland session
  desktop file (`aquawm.desktop`).

## Build and install

```sh
cargo build --release -p aquawm -p aquawm-ctl
```

Typical local install layout:

```sh
install -Dm755 target/release/aquawm      ~/.local/bin/aquawm
install -Dm755 target/release/aquawm-ctl  ~/.local/bin/aquawm-ctl
install -Dm755 sessions/aquawm-session    ~/.local/bin/aquawm-session
install -Dm644 sessions/aquawm.desktop    ~/.local/share/wayland-sessions/aquawm.desktop
```

For a system-wide install use `/usr/local/bin` and
`/usr/share/wayland-sessions` with the same files. The login wrapper
`aquawm-session` sets `XDG_CURRENT_DESKTOP=aquawm` and Wayland session
variables, clears inherited `WAYLAND_DISPLAY`/`DISPLAY`, and forces
`--backend udev` unless the caller explicitly supplies `--backend`.

## Configuration model (any language)

There is no embedded scripting language. A config program written in **any**
language connects to the compositor's Unix socket and speaks JSON-RPC 2.0
over newline-delimited JSON, or delegates transport to `aquawm-ctl apply -`.

- Default config path: `$XDG_CONFIG_HOME/aquawm/config` (normally
  `~/.config/aquawm/config`), executed directly if it is an executable file.
  A helpful `IMPORTANT_README.md` explaining language agnostic configuration
  lives beside it in the AquaWM config directory.
- `aquawm [--config-prog <executable>]`; use `--no-config` to skip
  auto-discovery. `--config-prog` accepts any executable in any language.
- Socket: `$AQUAWM_CONFIG_SOCKET`, else `$XDG_RUNTIME_DIR/aquawm/config.sock`,
  else `/tmp/aquawm-<uid>/config.sock` (file mode `0600`, directory `0700`).
  `--config-socket <path>` overrides the socket path.
- The compositor exports `AQUAWM_CONFIG_SOCKET`, `AQUAWM_PROTOCOL_VERSION` and
  `WAYLAND_DISPLAY` to the config program; once XWayland is ready it also
  exports `DISPLAY` (the config program is started after XWayland readiness,
  or immediately when XWayland is disabled/unavailable).
- One-shot programs may apply a snapshot and exit; long-running programs stay
  connected for events and re-apply on `reload_requested`.
- Config program source changes are watched recursively with
  `notify`/inotify and a 10 ms debounce: saving the program or any sibling
  source/helper/JSON file in its directory tree broadcasts
  `reload_requested`, respawns one-shot programs, and restarts running
  long-running programs so edits in any language apply immediately.
  Symlinked config programs are followed to watch their real source directory.
  Hidden/build/cache directories (`.git`, `.build`, `target`, `node_modules`,
  `__pycache__`, `build`, `dist`, …) and generated/temp artifacts are ignored
  to prevent compiler/editor reload loops. Successful one-shot exits are not
  throttled; failing scripts/builds use exponential backoff that is cleared
  by the next source save. Compiled-language examples rebuild into a hidden
  `.build/` directory only when their source changes.
- Methods: `apply_config`, `get_state`, `spawn`, `run_action`,
  `close_window`, `focus_window`, `move_window`, `set_window_floating`,
  `switch_workspace`, `quit`. `close_window` handles both Wayland and X11
  windows.
- Events: `window_opened`, `window_closed`, `window_title_changed`,
  `focus_changed`, `workspace_changed`, `layout_changed`, `xwayland_ready`,
  `output_added`, `output_removed`, `config_applied`, `config_error`,
  `reload_requested`, `binding_pressed`, `shutdown`.
- State snapshots include `outputs` (each with `name`, mode size,
  `refresh_mhz`, `vrr`, `active_workspace`, and `focused`), per-window details
  (`id`, `output` name, `app_id`, `title`, `class`, `xwayland`, `workspace`,
  `floating`, `fullscreen`, `maximized`, `sticky`, `focused`, geometry),
  active workspace/layout of the focused output, focused window, and
  `x11_display` once XWayland is ready.
- Workspaces are per-output: switching workspaces, layout changes and
  workspace keybindings act on the active output (the output under the
  pointer, or the output containing the focused window). Moving a floating
  window across outputs transfers it to that output.

### Snapshot schema and defaults

> **Compatibility warning:** the config schema and its defaults are still
> changing. Fields may be renamed, added, removed, or given different
> semantics, and `schema_version` does not guarantee compatibility with older
> config programs.

A snapshot is a JSON object sent in `apply_config.params.config` with
`schema_version: 1` and a numeric `revision`. Unknown fields are rejected;
numeric ranges are clamped and semantic errors (bad key names/modifiers/actions
or invalid rules) reject the whole snapshot atomically with `CONFIG_INVALID`
and per-field messages, leaving the previous config untouched. Omitted fields
use the defaults below.

| Field | Default | Notes |
| --- | --- | --- |
| `gaps` | `0` | Pixels around windows/output, clamped `0..=256`; exact for odd/even values. |
| `mfact` | `0.55` | Master column fraction, clamped `0.05..=0.95`. |
| `nmaster` | `1` | Master window count, minimum 1. |
| `workspaces` | `4` | `1..=9`; protocol state/commands are zero-based, legacy keybinding actions 1-based. |
| `layout` | `"master"` | `master`, `dwindle`, `grid`, `monocle`; per-workspace layouts are tracked. |
| `split_ratio` | `0.5` | Dwindle split fraction, clamped `0.1..=0.9`. |
| `wallpaper` | `/home/csemanpeter/Képek/Wallpapers/SnowyPines.jpg` | Empty string also uses the default. |
| `autogenerated_warn` | `true` | Shows the amber fallback-config strip while running on built-in defaults. |
| `terminal` | `"kitty"` | Used by `spawn-terminal`; falls back through available terminals. |
| `vrr` | `0` | `0` off, `1` always, `2` fullscreen-only. |
| `keyboard` | `{layout:"", variant:"", options:""}` | xkb layout/variant/options. |
| `input` | see input polish below | Keyboard repeat and libinput pointer/touchpad settings. |
| `outputs` | `[]` | Entries accept `name` (empty=wildcard), `width`, `height`, `refresh` (Hz), `scale`; zero width/height/refresh selects the native highest resolution/refresh mode. |
| `bindings` (alias `keys`) | built-in list | Omitted uses defaults; `[]` disables all bindings. |
| `rules` | `[]` | Top-to-bottom match rules; later matches win. |
| `decorations` | see below | Rounded corners, borders, shadows. |
| `animations` | see below | Window/workspace/border animations. |
| `effects` | see below | Blur and window opacity. |

Default keybindings: `Super+Return` spawn-terminal, `Super+j`/`Super+k`
focus-next/prev, `Super+Tab` focus-next, `Super+q` close, `Super+m` quit,
`Super+Shift+r` reload-config, `Super+t` toggle-floating, `Super+f`
toggle-fullscreen, `Super+1..4` workspace 1..4, `Super+Shift+1..4`
move-to-workspace 1..4, `Super+Left`/`Right` workspace prev/next,
`Super+Shift+h`/`l` swap prev/next. Other actions include `toggle-maximized`,
`toggle-sticky`, `layout <name>`, `grow-master`, `shrink-master`,
`focus-last`, `focus-next`/`focus-prev` (MRU Alt-Tab cycling, cleared on key
release), `workspace-next`/`workspace-prev`, and structured actions
`{"workspace": N}`, `{"notify": {"name": "..."}}`,
`{"spawn": {"argv": [...]}}`.

Window rules accept `floating`, `workspace`, `fullscreen`, `maximized`,
`sticky`, `opacity` and `border_color`. The `match` object accepts `app_id`,
`title`, `xwayland`, `ignore_case`, and `match_mode` (`substring` default,
`exact`, or `glob` with `*`/`?`).

**Eye candy is enabled by default**, including blur:

```json
{
  "decorations": {
    "corner_radius": 10,
    "border_width": 2,
    "active_border": "#4ea1ff",
    "inactive_border": "#3a3a44",
    "shadow": {
      "enabled": true,
      "size": 18,
      "opacity": 0.35,
      "color": "#000000",
      "all_windows": false
    }
  },
  "animations": {
    "enabled": true,
    "duration_ms": 180,
    "curve": "ease-out",
    "window_move": true,
    "window_fade": true,
    "window_close": true,
    "border_transition": true,
    "workspace_switch": true
  },
  "effects": {
    "blur": {"enabled": true, "radius": 12, "passes": 2},
    "window_opacity": 1.0,
    "inactive_opacity": 1.0
  }
}
```

### Input polish

`input` controls keyboard repeat and libinput devices (touchpads, mice,
tablets) on the hardware backend. Defaults:

```json
{
  "input": {
    "keyboard_repeat_delay": 600,
    "keyboard_repeat_rate": 25,
    "tap_to_click": true,
    "tap_drag": true,
    "natural_scroll": false,
    "disable_while_typing": true,
    "left_handed": false,
    "middle_emulation": true,
    "pointer_acceleration": "adaptive",
    "pointer_speed": 0.0,
    "scroll_method": "two-finger"
  }
}
```

- `keyboard_repeat_delay` clamps `100..=2000` ms and `keyboard_repeat_rate`
  clamps `1..=100` Hz; changes apply live to Wayland keyboard repeat.
- `pointer_acceleration` is `adaptive` or `flat`; `pointer_speed` clamps
  `-1.0..=1.0`.
- `scroll_method` is `no-scroll`, `two-finger`, `edge`, or `on-button-down`.
- `tap_to_click`, `tap_drag`, `natural_scroll`, `disable_while_typing`,
  `left_handed`, and `middle_emulation` are forwarded to every libinput device
  that supports them; unsupported settings are ignored per device. Config
  reloads re-apply them to already connected devices and new devices get them
  on hotplug. On winit/nested runs the keyboard repeat setting still applies.

`decorations.corner_radius` clamps `0..=64`, `border_width` `0..=16`, shadow
size `0..=64` and opacity `0.0..=1.0`. `animations.duration_ms` clamps
`0..=2000`; curves are `linear`, `ease-out`, `ease-in-out`, `spring`.
`effects.blur.radius` is in logical pixels (`0..=64`), `passes` `1..=4`
(progressive half-resolution Dual Kawase downsample/upsample passes).
`window_opacity`/`inactive_opacity` clamp `0.1..=1.0`; either can be lowered
to make windows translucent so the blurred backdrop shows through.

## Running

Nested under an existing Wayland/X11 session (default when
`WAYLAND_DISPLAY`/`DISPLAY` is set):

```sh
cargo run -p aquawm -- --config-prog ./examples/config.py
cargo run -p aquawm -- --config-prog ./languages/rust/config
```

Inside the nested window, launch apps with the printed
`WAYLAND_DISPLAY=wayland-N` (and `DISPLAY=:M` for X11 apps once XWayland is
ready). Or use `--command 'alacritty'` to spawn a command on the nested
display. Command-line options:

```
--config-prog <PATH>      Config program executable in any language
--config-args <ARG>       Extra argument passed to the config program
--config-socket <PATH>    Override the config protocol socket path
--no-config               Do not auto-discover ~/.config/aquawm/config
--command <CMD>           Spawn a command after startup (testing)
--no-xwayland             Do not start XWayland / X11 WM
--backend auto|winit|udev Backend selection (auto chooses udev without a display env)
```

Control the compositor with:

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
aquawm-ctl --socket <sock> events
aquawm-ctl --socket <sock> quit
```

`aquawm-ctl` resolves the socket from `--socket`, `$AQUAWM_CONFIG_SOCKET`,
`$XDG_RUNTIME_DIR/aquawm/config.sock`, or `/tmp/aquawm-<uid>/config.sock`.

Hardware (DRM/KMS, from a TTY; requires seatd/logind session):
`aquawm --backend udev` (auto selects udev when no nested display env is set).
Add `--no-xwayland` to skip starting XWayland/X11 support. The login wrapper
`sessions/aquawm-session` is the recommended way to start it from a login
manager.

### Dependencies (Arch/CachyOS)

`base-devel pkgconf libinput seatd systemd-libs libxkbcommon mesa libdrm`
plus runtime `xwayland` and a terminal (`kitty`/`alacritty`). No wlroots,
Lua, libjpeg/libpng, FreeType or Fontconfig development packages are needed.

NixOS: `nix develop`, `nix build`, or import `nixosModules.aquawm` and set
`programs.aquawm.enable = true;`.

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
./scripts/check-no-unsafe.sh
```

CI runs the unsafe guard, formatting, clippy, and `cargo test --workspace` on
Ubuntu. Automated tests cover a substantial portion of the pure
geometry/config/protocol logic and config-broker behavior, including exact
gaps, rules, actions, animation helpers, hot reload, and CLI flows. Passing
tests do not mean a feature is complete or stable.

Some additional runtime checks were done manually in a nested winit session
and are not all automated in CI. These have included Wayland protocol globals,
XWayland windows, rules, focus restoration, per-window actions, clipboard
bridging, blur screenshots, tiling geometry, and clean shutdown. They are
point-in-time checks on specific commits, not an exhaustive test matrix.
Hardware DRM/udev testing has been much narrower: mainly a single-machine,
single-GPU, single-monitor setup.

## Known gaps and limitations (non-exhaustive)

- AquaWM is not production-ready, has no security audit, and has no stable
  configuration/protocol/CLI contract. Expect breaking changes between commits.
- Multi-output is implemented for multiple connectors/CRTCs on the active DRM
  device with horizontal layout and udev connector hotplug. Multi-GPU output
  support (additional DRM devices with independent renderers) is not
  implemented yet; a newly hotplugged second GPU is logged and ignored. The
  winit nested backend exposes one virtual output.
- Hardware udev/DRM backend has been verified in a real login-manager/TTY
  session, but multi-monitor connector hotplug could only be compile/unit
  verified here because this machine currently has one connected monitor.
  Unknown configured modes fall back to the native (highest
  resolution/progressive refresh) driver-listed mode; custom modes are never
  synthesized.
- XWayland is spawned eagerly at startup (idle until an X11 client connects)
  unless `--no-xwayland` is passed; true lazy spawn on first X connection is
  not implemented. X11/Wayland interoperability, clipboard/DnD, IME, tablet,
  session-lock, capture, and newer protocol extensions have not been tested
  against every client, toolkit, or compositor expectation.
- The built-in default wallpaper path points at the author's local machine
  path; set `wallpaper` explicitly to use your own image. Other defaults and
  examples may similarly reflect one development setup.
- Performance has not been benchmarked across GPUs, drivers, high-refresh
  monitors, or multi-monitor workloads; blur and per-window caching behavior
  may change as the renderer evolves.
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
- Backdrop blur depends on GLES custom-shader support; on a renderer where
  shader compilation fails the compositor logs a warning and renders without
  blur instead of failing the frame.

## License

MIT — see [LICENSE](LICENSE).
