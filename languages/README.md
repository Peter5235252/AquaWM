# AquaWM config examples — every language

AquaWM has no embedded scripting language: it supports **any and all
programming languages** through the same language-agnostic protocol. A config
program is just an executable that either:

1. connects to `$AQUAWM_CONFIG_SOCKET` and speaks newline-delimited JSON-RPC
   2.0 (`apply_config`), or
2. calls `aquawm-ctl apply -` (which does the socket transport for it).

Most examples are functionally identical snapshots so you can pick your
favorite language; the Rust example intentionally uses a different
configuration (custom keybindings/rules, `hu` keyboard, seven workspaces,
monocle layout, pink borders, heavier blur/animation settings, custom opacity)
to show the full schema works from any language. All examples leave the
built-in eye-candy pipeline enabled, including Dual Kawase backdrop blur
(`effects.blur.enabled` defaults to `true`). They are representative, not an
exhaustive list — if your language can open a Unix socket or run `aquawm-ctl`,
it works.

## Examples

| Language | Entry point | Source | Runtime / toolchain | Transport |
| --- | --- | --- | --- | --- |
| C | `languages/c/config` | `languages/c/config.c` | `cc` (C11) | direct Unix socket |
| C++ | `languages/cpp/config` | `languages/cpp/config.cpp` | `c++` (C++17) | direct Unix socket |
| Rust | `languages/rust/config` | `languages/rust/config.rs` | `rustc` | direct Unix socket |
| Zig | `languages/zig/config` | `languages/zig/config.zig` | `zig` | direct Unix socket |
| Go | `languages/go/config` | `languages/go/config.go` | `go` | direct Unix socket |
| Java | `languages/java/config` | `languages/java/Config.java` | JDK 16+ (`javac`, `java`) | direct Unix socket |
| Python | `languages/python/config.py` | same file | `python3` | direct Unix socket |
| JavaScript | `languages/javascript/config.js` | same file | Node.js | direct Unix socket |
| TypeScript | `languages/typescript/config.ts` | same file | Node.js 23.6+ | direct Unix socket |
| Perl | `languages/perl/config.pl` | same file | Perl 5 core modules | direct Unix socket |
| Ruby | `languages/ruby/config.rb` | same file | Ruby stdlib | direct Unix socket |
| PHP | `languages/php/config.php` | same file | PHP core stream sockets | direct Unix socket |
| Lua | `languages/lua/config.lua` | same file | Lua 5.1+ | `aquawm-ctl` (stdlib has no sockets) |
| Bash | `languages/bash/config` | same file | Bash | `aquawm-ctl` |
| Fish | `languages/fish/config.fish` | same file | Fish | `aquawm-ctl` |

Compiled examples are executable launcher scripts named `config`; they compile
the sibling source file only when it is missing or newer, into a hidden
`.build/` directory (ignored by both git and AquaWM's watcher), and then `exec`
the resulting program. Interpreted examples carry a shebang and are directly
executable.

## Try one

From the repository root, nested under an existing Wayland session:

```sh
aquawm --config-prog ./languages/rust/config
aquawm --config-prog ./languages/python/config.py
aquawm --config-prog ./languages/lua/config.lua
```

To use one as your default config, install it as
`~/.config/aquawm/config` (executable):

```sh
# Interpreted single-file example:
install -m 755 languages/python/config.py ~/.config/aquawm/config

# Compiled launcher example (copy launcher + source together so the
# launcher can find its source):
install -d ~/.config/aquawm
install -m 755 languages/rust/config ~/.config/aquawm/config
install -m 644 languages/rust/config.rs ~/.config/aquawm/config.rs
```

`aquawm-ctl` must be on `PATH` for the Lua/Bash/Fish examples (or point
`AQUAWM_CTL` at its absolute path). Every example reads
`$AQUAWM_CONFIG_SOCKET` when present, falling back to
`$XDG_RUNTIME_DIR/aquawm/config.sock` and then `/tmp/aquawm-<uid>/config.sock`.

## Instant hot reload in any language

While AquaWM is running, editing **any source file** in the config program's
directory tree hot-reloads immediately:

- The directory is watched recursively with inotify and a very short 10 ms
  debounce coalesces editor save bursts.
- Editing the config program itself or a sibling source/helper file (`.py`,
  `.rs`, `.cpp`, `.c`, `.zig`, `.go`, `.java`, `.js`, `.ts`, `.lua`, `.pl`,
  `.rb`, `.php`, `.json`, …) triggers a reload.
- One-shot config programs are respawned; running long-running config programs
  are restarted, so changes in any language take effect without restarting the
  compositor.
- If the config program is a symlink (for example
  `~/.config/aquawm/config -> ~/src/aquawm-rs/languages/rust/config`), AquaWM
  follows the link and watches the target's real source directory.
- Successful one-shot programs exit by design and are never throttled. Failing
  scripts/builds use exponential backoff to avoid crash loops; saving a fix
  clears the backoff and retries immediately.
- Hidden directories/files (`.git`, `.build`, editor temp files), common build
  output directories (`target`, `node_modules`, `__pycache__`, `build`,
  `dist`, …), and generated artifacts (`.o`, `.class`, `.pyc`, logs, images,
  locks, temp files) are ignored so compilers/editors cannot trigger reload
  loops. Compiler diagnostics for C/C++/Rust/Zig/Go/Java appear on the
  compositor's stderr if a build fails; the old config stays active until the
  fixed source saves.

The C, C++, Rust, Zig, Go, Java, Python, JavaScript, TypeScript, Perl, Lua,
Bash and Fish examples were tested end-to-end against `aquawm-configd`:
initial apply, source edit, rebuild where needed, and live re-apply to the
compositor. The Ruby and PHP examples use the same stdlib-only Unix socket
protocol and reload identically once their runtime is installed.
