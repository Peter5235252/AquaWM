//! Config auto-reload decision (inotify side): pure logic so it stays
//! unit-testable without a compositor.
//!
//! Editors save differently (in-place rewrite vs atomic rename), so the
//! compositor watches the config program's directory and filters by
//! basename. A save bursts several events; only completion-ish ones for our
//! file arm the debounce timer.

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

/// Debounce delay: coalesce a save burst into one reload.
pub const CONFIG_RELOAD_DEBOUNCE_MS: u64 = 150;

#[cfg(test)]
mod tests {
    use super::*;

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
    fn debounce_delay_is_sane() {
        assert!((50..=1000).contains(&CONFIG_RELOAD_DEBOUNCE_MS));
    }
}
