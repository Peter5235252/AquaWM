//! Config auto-reload decision (inotify side): pure logic so it stays
//! unit-testable without a compositor.
//!
//! Editors save differently (in-place rewrite vs atomic rename), so the
//! compositor watches the config program's directory tree and ignores only
//! transient editor/build artifacts. This lets source edits in any language
//! (beside a wrapper or directly in an interpreted config program) trigger a
//! reload.

use std::ffi::OsStr;
use std::path::{Component, Path};

/// Linux inotify event masks used by the reload filter.
pub const IN_CLOSE_WRITE: u32 = 0x0000_0008;
pub const IN_MOVED_TO: u32 = 0x0000_0080;
pub const IN_CREATE: u32 = 0x0000_0100;
pub const IN_MODIFY: u32 = 0x0000_0002;
pub const IN_ATTRIB: u32 = 0x0000_0004;
pub const IN_OPEN: u32 = 0x0000_0020;
pub const IN_DELETE: u32 = 0x0000_0200;
pub const IN_ISDIR: u32 = 0x4000_0000;

/// True when an inotify event mask for `name` should trigger a debounced
/// config reload: our watched file was closed after writing, created, or
/// moved into place. Attribute-only touches and deletes do not reload.
pub fn should_reload(mask: u32, name: &str, watched_basename: &str) -> bool {
    if name != watched_basename {
        return false;
    }
    let save_events = IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE;
    (mask & save_events) != 0
}

const IGNORED_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    "__pycache__",
    ".cache",
    ".venv",
    "venv",
    "build",
    "dist",
    "out",
];

const IGNORED_EXTENSIONS: &[&str] = &[
    "txt", "log", "out", "lock", "sock", "pid", "tmp", "temp", "swp", "swx", "swo", "bak", "orig",
    "rej", "o", "a", "so", "dylib", "dll", "class", "jar", "pyc", "pyo", "wasm", "png", "jpg",
    "jpeg", "gif", "webp", "bmp", "ico", "pdf", "mp3", "mp4", "db", "sqlite", "cache",
];

/// True when a file-system event path should trigger a reload. The config
/// program itself always matters; sibling source files in any language matter
/// unless they are hidden/temp files, generated output, or under build/cache
/// directories relative to `watch_root`.
pub fn path_is_relevant(path: &Path, watch_root: &Path, program_basename: Option<&OsStr>) -> bool {
    let Some(file_name) = path.file_name() else {
        return false;
    };
    let relative = path.strip_prefix(watch_root).unwrap_or(path);
    for component in relative.components() {
        if let Component::Normal(dir) = component
            && dir
                .to_str()
                .is_some_and(|d| d.starts_with('.') || IGNORED_DIRS.contains(&d))
        {
            return false;
        }
    }
    if program_basename.is_some_and(|basename| basename == file_name) {
        return true;
    }
    let Some(name) = file_name.to_str() else {
        return true;
    };
    if name.starts_with('.') || name.ends_with('~') {
        return false;
    }
    if let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str())
        && IGNORED_EXTENSIONS
            .iter()
            .any(|ignored| ext.eq_ignore_ascii_case(ignored))
    {
        return false;
    }
    true
}

/// Debounce delay: coalesce a save burst into one reload. Kept very short so
/// editing any config source file hot-reloads effectively instantly.
pub const CONFIG_RELOAD_DEBOUNCE_MS: u64 = 10;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn save_events_reload() {
        assert!(should_reload(IN_CLOSE_WRITE, "config", "config"));
        assert!(should_reload(IN_MOVED_TO, "config", "config"));
        assert!(should_reload(IN_CREATE, "config", "config"));
        assert!(should_reload(IN_CLOSE_WRITE | IN_ISDIR, "config", "config"));
    }

    #[test]
    fn noise_does_not_reload() {
        assert!(!should_reload(IN_MODIFY, "config", "config"));
        assert!(!should_reload(IN_ATTRIB, "config", "config"));
        assert!(!should_reload(IN_DELETE, "config", "config"));
        assert!(!should_reload(IN_OPEN, "config", "config"));
        assert!(!should_reload(0, "config", "config"));
    }

    #[test]
    fn other_files_never_reload() {
        assert!(!should_reload(IN_CLOSE_WRITE, ".config.swp", "config"));
        assert!(!should_reload(IN_CLOSE_WRITE, "wallpaper.jpg", "config"));
        assert!(!should_reload(IN_CLOSE_WRITE, "other.py", "config"));
        assert!(!should_reload(IN_MOVED_TO, "config~", "config"));
    }

    #[test]
    fn debounce_delay_is_near_instant() {
        assert!((1..=100).contains(&CONFIG_RELOAD_DEBOUNCE_MS));
    }

    #[test]
    fn source_files_trigger_but_noise_is_ignored() {
        let root = Path::new("/home/user/.config/aquawm");
        let exe = Some(OsStr::new("config"));
        for name in [
            "config",
            "config.py",
            "config.rs",
            "config.cpp",
            "config.lua",
            "modules/helpers.rs",
            "src/main.go",
            "config.json",
        ] {
            assert!(
                path_is_relevant(&root.join(name), root, exe),
                "{name} should trigger reload"
            );
        }
        for name in [
            ".config.swp",
            "config~",
            "config.pyc",
            "config.rs.bak",
            "notes.txt",
            "target/debug/config",
            ".build/config-bin",
            ".cache/config-tool",
            "node_modules/pkg/index.js",
            "__pycache__/config.cpython-314.pyc",
        ] {
            assert!(
                !path_is_relevant(&root.join(name), root, exe),
                "{name} should be ignored"
            );
        }
        // The executable itself always wins over extension filters.
        assert!(path_is_relevant(
            &root.join("config.txt"),
            root,
            Some(OsStr::new("config.txt"))
        ));
    }
}
