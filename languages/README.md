# AquaWM config examples — every language

> [!WARNING]
> **AquaWM is experimental and its config protocol/schema will have breaking
> changes.** These examples track the current development tree, not a stable
> API. Field names, defaults, JSON-RPC methods/events, actions, CLI syntax, and
> snapshot formats may change without migration shims, so an example here may
> stop working after an update. Treat them as demonstrations, not a
> compatibility contract.

AquaWM has no embedded scripting language. Its configuration protocol is
intended to be language-agnostic: any language that can open a Unix socket or
invoke `aquawm-ctl` should be able to configure it. A config program is an
executable that either:

1. connects to `$AQUAWM_CONFIG_SOCKET` and speaks newline-delimited JSON-RPC
   2.0 (`apply_config`), or
2. calls `aquawm-ctl apply -` (which does the socket transport for it).

The examples are intended to express roughly equivalent configurations so you
can compare languages, but they can drift apart as the schema evolves. The
Rust example intentionally uses a different configuration (custom
keybindings/rules, `hu` keyboard, seven workspaces, monocle layout, pink
borders, heavier blur/animation settings, custom opacity) to show the schema
being used from another language. All examples currently leave the built-in
eye-candy pipeline enabled, including Dual Kawase backdrop blur
(`effects.blur.enabled` defaults to `true`). They are representative, not an
exhaustive list, and their behavior is only as stable as the protocol they
target.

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

## Automatic hot reload (best-effort)

While AquaWM is running, editing **any source file** in the config program's
directory tree triggers a reload attempt. This is a best-effort development
convenience, not a guarantee: failed builds/scripts keep the old config active,
and watcher/backoff rules may change as the project evolves.

- The directory is watched recursively with inotify and a very short 10 ms
  debounce coalesces editor save bursts. Directory watching and ignored-path
  rules are implementation details and may change.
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

At the time of writing, the C, C++, Rust, Zig, Go, Java, Python, JavaScript,
TypeScript, Perl, Lua, Bash and Fish examples had been checked end-to-end
against `aquawm-configd` in a development environment where their toolchains
were installed (initial apply, source edit, rebuild where needed, and live
re-apply). Those checks are point-in-time and may not all be automated in CI
or cover every runtime version. The Ruby and PHP examples use the same
stdlib-only Unix socket protocol but were not runtime-verified in that pass;
they need their interpreters installed and will need updating whenever the
schema or protocol changes.
