//! Declarative configuration model, defaults, validation, and path helpers.
//!
//! The compositor has no built-in scripting language: any program in any
//! language sends a JSON snapshot matching [`Config`] over the config
//! protocol. This module owns the schema and all semantic validation.

use crate::effects::{Animations, Decorations, Effects};
use crate::rules::Rule;
use crate::tiling::Layout;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Modifier bits for parsed keybinding modifiers.
pub const MOD_SHIFT: u32 = 1 << 0;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_SUPER: u32 = 1 << 3;

/// Fixed output mode from config: matched by connector name.
/// Zero width/height keeps the native (highest supported) resolution; zero
/// refresh keeps the highest supported refresh rate at that resolution.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputMode {
    /// Empty matches any output (first match wins).
    pub name: String,
    pub width: i32,
    pub height: i32,
    /// Refresh rate in Hz.
    pub refresh: f32,
    /// Logical-to-physical scale factor (0.5..=4.0). Zero/omitted = 1.0.
    pub scale: f32,
}

/// xkb rule names applied to every keyboard.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyboardConfig {
    pub layout: String,
    pub variant: String,
    pub options: String,
}

/// Pointer acceleration profile forwarded to libinput.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PointerAcceleration {
    #[default]
    Adaptive,
    Flat,
}

/// Touchpad scroll method forwarded to libinput.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollMethod {
    NoScroll,
    #[default]
    TwoFinger,
    Edge,
    OnButtonDown,
}

/// Input polishing options: libinput device settings and keyboard repeat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    /// Keyboard repeat delay in milliseconds (100..=2000).
    pub keyboard_repeat_delay: i32,
    /// Keyboard repeat rate in Hz (1..=100).
    pub keyboard_repeat_rate: i32,
    pub tap_to_click: bool,
    pub tap_drag: bool,
    pub natural_scroll: bool,
    pub disable_while_typing: bool,
    pub left_handed: bool,
    pub middle_emulation: bool,
    pub pointer_acceleration: PointerAcceleration,
    /// Pointer acceleration speed adjustment (-1.0..=1.0).
    pub pointer_speed: f32,
    pub scroll_method: ScrollMethod,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            keyboard_repeat_delay: 600,
            keyboard_repeat_rate: 25,
            tap_to_click: true,
            tap_drag: true,
            natural_scroll: false,
            disable_while_typing: true,
            left_handed: false,
            middle_emulation: true,
            pointer_acceleration: PointerAcceleration::Adaptive,
            pointer_speed: 0.0,
            scroll_method: ScrollMethod::TwoFinger,
        }
    }
}

/// What a keybinding does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    SpawnTerminal,
    Close,
    Quit,
    FocusNext,
    FocusPrev,
    FocusLast,
    ToggleFloating,
    ToggleFullscreen,
    ToggleMaximized,
    ToggleSticky,
    CycleLayout,
    Layout(Layout),
    GrowMaster,
    ShrinkMaster,
    SwapNext,
    SwapPrev,
    ReloadConfig,
    Workspace(u8),
    MoveToWorkspace(u8),
    WorkspaceNext,
    WorkspacePrev,
    Spawn { argv: Vec<String> },
    Notify { name: String },
}

impl Action {
    /// True for the built-in action names shared with the legacy config.
    pub fn known_builtin_name(name: &str) -> bool {
        matches!(
            name,
            "spawn-terminal"
                | "close"
                | "quit"
                | "focus-next"
                | "focus-prev"
                | "focus-last"
                | "toggle-floating"
                | "toggle-fullscreen"
                | "toggle-maximized"
                | "toggle-sticky"
                | "workspace"
                | "move-to-workspace"
                | "workspace-next"
                | "workspace-prev"
                | "swap-next"
                | "swap-prev"
                | "grow-master"
                | "shrink-master"
                | "layout"
                | "reload-config"
                | "cycle-layout"
        )
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Action::Workspace(n) | Action::MoveToWorkspace(n) => {
                if !(1..=9).contains(n) {
                    return Err(format!("workspace out of range 1..9: {n}"));
                }
            }
            Action::Spawn { argv } => {
                if argv.is_empty() || argv[0].is_empty() {
                    return Err("spawn requires a non-empty argv list".into());
                }
            }
            Action::Notify { name } if name.is_empty() => {
                return Err("notify requires a non-empty name".into());
            }
            _ => {}
        }
        Ok(())
    }
}

/// A keybinding: modifier spec string (`"Super+Shift"`), xkb keysym name
/// (`"Return"`, `"q"`, `"1"`, ...), and an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keybind {
    pub mods: String,
    pub key: String,
    pub action: Action,
}

/// Full compositor configuration snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Pixels around each window and the screen edge (0..=256).
    pub gaps: i32,
    /// Master column width fraction (0.05..=0.95).
    pub mfact: f32,
    /// Windows in the master column (>= 1).
    pub nmaster: i32,
    /// Number of workspaces (1..=9).
    pub workspaces: i32,
    /// Background image path (empty = default path).
    pub wallpaper: String,
    /// Show the fallback-config warning bar while on built-in defaults.
    pub autogenerated_warn: bool,
    pub layout: Layout,
    /// Dwindle split fraction (0.10..=0.90).
    pub split_ratio: f32,
    /// Terminal spawned by `spawn-terminal`.
    pub terminal: String,
    /// Adaptive sync: 0 off, 1 always, 2 fullscreen-only.
    pub vrr: i32,
    pub keyboard: KeyboardConfig,
    pub input: InputConfig,
    /// Fixed modes by connector name (replaces the list wholesale).
    pub outputs: Vec<OutputMode>,
    /// Keybindings; omitted = built-in defaults, `[]` = no bindings.
    #[serde(alias = "keys")]
    pub bindings: Vec<Keybind>,
    /// Window rules evaluated in order at map time; later matches win.
    pub rules: Vec<Rule>,
    pub decorations: Decorations,
    pub animations: Animations,
    pub effects: Effects,
}

fn default_bindings() -> Vec<Keybind> {
    let mut keys = Vec::new();
    let mut add = |mods: &str, key: &str, action: Action| {
        keys.push(Keybind {
            mods: mods.to_string(),
            key: key.to_string(),
            action,
        });
    };
    add("Super", "Return", Action::SpawnTerminal);
    add("Super", "j", Action::FocusNext);
    add("Super", "k", Action::FocusPrev);
    add("Super", "t", Action::ToggleFloating);
    add("Super", "f", Action::ToggleFullscreen);
    add("Super", "Tab", Action::FocusNext);
    add("Super", "q", Action::Close);
    add("Super", "m", Action::Quit);
    add("Super+Shift", "r", Action::ReloadConfig);
    for i in 1..=4u8 {
        let key = i.to_string();
        add("Super", &key, Action::Workspace(i));
        add("Super+Shift", &key, Action::MoveToWorkspace(i));
    }
    add("Super", "Left", Action::WorkspacePrev);
    add("Super", "Right", Action::WorkspaceNext);
    add("Super+Shift", "h", Action::SwapPrev);
    add("Super+Shift", "l", Action::SwapNext);
    keys
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gaps: 0,
            mfact: 0.55,
            nmaster: 1,
            workspaces: 4,
            wallpaper: default_wallpaper_path().to_string_lossy().into_owned(),
            autogenerated_warn: true,
            layout: Layout::Master,
            split_ratio: 0.5,
            terminal: "kitty".to_string(),
            vrr: 0,
            keyboard: KeyboardConfig::default(),
            input: InputConfig::default(),
            outputs: Vec::new(),
            bindings: default_bindings(),
            rules: Vec::new(),
            decorations: Decorations::default(),
            animations: Animations::default(),
            effects: Effects::default(),
        }
    }
}

/// Built-in defaults used when no config snapshot has been applied.
pub fn default_config() -> Config {
    Config::default()
}

/// Parse `"Alt+Shift"` style specs (separators `+ - |`, case-insensitive).
/// Tokens: shift, ctrl/control, alt, super/logo/win/mod4.
pub fn parse_mods(spec: &str) -> Result<u32, String> {
    let mut mods = 0u32;
    for part in spec.split(['+', '-', '|']) {
        let tok = part.trim();
        if tok.is_empty() {
            continue;
        }
        if tok.eq_ignore_ascii_case("shift") {
            mods |= MOD_SHIFT;
        } else if tok.eq_ignore_ascii_case("ctrl") || tok.eq_ignore_ascii_case("control") {
            mods |= MOD_CTRL;
        } else if tok.eq_ignore_ascii_case("alt") {
            mods |= MOD_ALT;
        } else if tok.eq_ignore_ascii_case("super")
            || tok.eq_ignore_ascii_case("logo")
            || tok.eq_ignore_ascii_case("win")
            || tok.eq_ignore_ascii_case("mod4")
        {
            mods |= MOD_SUPER;
        } else {
            return Err(format!("bad modifier spec: {}", spec));
        }
    }
    Ok(mods)
}

/// Backwards-compatible boolean helper.
pub fn parse_mods_ok(spec: &str) -> Option<u32> {
    parse_mods(spec).ok()
}

fn validate_key_name(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("key must not be empty".into());
    }
    let sym = xkbcommon::xkb::keysym_from_name(key, xkbcommon::xkb::KEYSYM_CASE_INSENSITIVE);
    if sym == xkbcommon::xkb::Keysym::NoSymbol {
        return Err(format!("unknown key name '{key}'"));
    }
    Ok(())
}

fn clamp_finite(value: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if !value.is_finite() {
        return fallback;
    }
    value.clamp(lo, hi)
}

impl Config {
    /// Scale factor for a connector: exact name match wins, then the first
    /// wildcard (empty name) entry, otherwise 1.0.
    pub fn output_scale(&self, connector: &str) -> f32 {
        let normalize = |value: f32| {
            if !value.is_finite() || value <= 0.0 {
                1.0
            } else {
                value.clamp(0.5, 4.0)
            }
        };
        if let Some(out) = self.outputs.iter().find(|o| o.name == connector) {
            return normalize(out.scale);
        }
        if let Some(out) = self.outputs.iter().find(|o| o.name.is_empty()) {
            return normalize(out.scale);
        }
        1.0
    }

    /// Validate and clamp a snapshot. Semantic errors (bad keybinding
    /// modifiers/keys/actions, bad rule workspace) reject the whole snapshot
    /// with a list of messages; numeric ranges are clamped like the original
    /// compositor did.
    pub fn validate(mut self) -> Result<Config, Vec<String>> {
        let mut errors = Vec::new();

        self.gaps = self.gaps.clamp(0, 256);
        self.mfact = clamp_finite(self.mfact, 0.05, 0.95, 0.55);
        self.nmaster = self.nmaster.max(1);
        self.workspaces = self.workspaces.clamp(1, 9);
        self.split_ratio = clamp_finite(self.split_ratio, 0.1, 0.9, 0.5);
        self.vrr = self.vrr.clamp(0, 2);
        self.input.keyboard_repeat_delay = self.input.keyboard_repeat_delay.clamp(100, 2000);
        self.input.keyboard_repeat_rate = self.input.keyboard_repeat_rate.clamp(1, 100);
        self.input.pointer_speed = clamp_finite(self.input.pointer_speed, -1.0, 1.0, 0.0);
        if self.terminal.is_empty() {
            self.terminal = "kitty".to_string();
        }
        for out in &mut self.outputs {
            out.width = out.width.max(0);
            out.height = out.height.max(0);
            if !out.refresh.is_finite() || out.refresh < 0.0 {
                out.refresh = 0.0;
            }
            out.scale = if !out.scale.is_finite() || out.scale <= 0.0 {
                1.0
            } else {
                out.scale.clamp(0.5, 4.0)
            };
        }
        for (i, key) in self.bindings.iter().enumerate() {
            if let Err(e) = parse_mods(&key.mods) {
                errors.push(format!("bindings[{i}].mods: {e}"));
            }
            if let Err(e) = validate_key_name(&key.key) {
                errors.push(format!("bindings[{i}].key: {e}"));
            }
            if let Err(e) = key.action.validate() {
                errors.push(format!("bindings[{i}].action: {e}"));
            }
        }
        for (i, rule) in self.rules.iter_mut().enumerate() {
            if !(0..=9).contains(&rule.workspace) {
                errors.push(format!("rules[{i}].workspace: must be 0..=9"));
            }
            if let Some(opacity) = rule.opacity {
                rule.opacity = Some(if opacity.is_finite() {
                    opacity.clamp(0.1, 1.0)
                } else {
                    1.0
                });
            }
            if rule.floating.is_none()
                && rule.workspace == 0
                && rule.fullscreen.is_none()
                && rule.maximized.is_none()
                && rule.sticky.is_none()
                && rule.opacity.is_none()
                && rule.border_color.is_none()
            {
                errors.push(format!(
                    "rules[{i}]: nothing to apply (need float, workspace, fullscreen, maximized, sticky, opacity or border_color)"
                ));
            }
        }

        self.decorations.corner_radius = self.decorations.corner_radius.clamp(0, 64);
        self.decorations.border_width = self.decorations.border_width.clamp(0, 16);
        self.decorations.shadow.size = self.decorations.shadow.size.clamp(0, 64);
        self.decorations.shadow.opacity =
            clamp_finite(self.decorations.shadow.opacity, 0.0, 1.0, 0.35);
        self.animations.duration_ms = self.animations.duration_ms.clamp(0, 2000);
        self.effects.blur.radius = self.effects.blur.radius.clamp(0, 64);
        self.effects.blur.passes = self.effects.blur.passes.clamp(1, 4);
        self.effects.window_opacity = clamp_finite(self.effects.window_opacity, 0.1, 1.0, 1.0);
        self.effects.inactive_opacity = clamp_finite(self.effects.inactive_opacity, 0.1, 1.0, 1.0);

        if errors.is_empty() {
            Ok(self)
        } else {
            Err(errors)
        }
    }
}

/// Validate a configuration snapshot.
pub fn validate(config: Config) -> Result<Config, Vec<String>> {
    config.validate()
}

// ---------------------------------------------------------------------------
// Paths (pure helpers take environment values explicitly, so tests never
// need to mutate the process environment)
// ---------------------------------------------------------------------------

fn config_base_dir_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> PathBuf {
    if let Some(xdg) = xdg {
        let p = Path::new(xdg);
        if p.is_absolute() {
            return p.to_path_buf();
        }
    }
    let home = home
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".config")
}

/// XDG Base Directory config base: absolute `$XDG_CONFIG_HOME`, otherwise
/// `$HOME/.config`.
pub fn config_base_dir() -> PathBuf {
    config_base_dir_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn default_config_path_in(base: &Path) -> PathBuf {
    base.join("aquawm").join("config")
}
/// Built-in default wallpaper shown when no wallpaper is configured.
pub const DEFAULT_WALLPAPER_PATH: &str = "/home/csemanpeter/Képek/Wallpapers/SnowyPines.jpg";

fn legacy_config_path_in(base: &Path) -> PathBuf {
    base.join("tilewm").join("init.lua")
}

/// Default config program path: `$XDG_CONFIG_HOME/aquawm/config`.
pub fn default_config_path() -> PathBuf {
    default_config_path_in(&config_base_dir())
}

/// Default wallpaper path (built-in SnowyPines image).
pub fn default_wallpaper_path() -> PathBuf {
    PathBuf::from(DEFAULT_WALLPAPER_PATH)
}

/// Pre-rename config location honored once when the new one is absent.
pub fn legacy_config_path() -> PathBuf {
    legacy_config_path_in(&config_base_dir())
}

fn resolve_config_path_in(base: &Path, explicit: &Path) -> PathBuf {
    if !explicit.as_os_str().is_empty() {
        return explicit.to_path_buf();
    }
    let preferred = default_config_path_in(base);
    if preferred.exists() {
        return preferred;
    }
    let legacy = legacy_config_path_in(base);
    if legacy.exists() {
        return legacy;
    }
    preferred
}

/// Explicit path wins; otherwise the default, otherwise the legacy path.
pub fn resolve_config_path(explicit: &Path) -> PathBuf {
    resolve_config_path_in(&config_base_dir(), explicit)
}

fn resolve_wallpaper_path_in(_base: &Path, configured: &str) -> PathBuf {
    if configured.is_empty() {
        return default_wallpaper_path();
    }
    PathBuf::from(configured)
}

/// Resolve the wallpaper image; an explicit non-default path is honored even
/// when missing so typos fail loudly downstream.
pub fn resolve_wallpaper_path(configured: &str) -> PathBuf {
    resolve_wallpaper_path_in(&config_base_dir(), configured)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Rule, RuleMatch};
    use std::fs;

    fn temp_sandbox(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aquawm-rs-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_mirror_original_behavior() {
        let c = default_config();
        assert_eq!(c.gaps, 0);
        assert!((0.54..0.56).contains(&c.mfact));
        assert_eq!(c.nmaster, 1);
        assert_eq!(c.workspaces, 4);
        assert_eq!(c.wallpaper, DEFAULT_WALLPAPER_PATH);
        assert_eq!(c.layout, Layout::Master);
        assert_eq!(c.terminal, "kitty");
        assert!((0.49..0.51).contains(&c.split_ratio));
        assert!(c.autogenerated_warn);
        assert!(c.bindings.iter().any(|k| k.action == Action::Quit));
        assert!(
            c.bindings
                .iter()
                .any(|k| matches!(k.action, Action::Workspace(_)))
        );
    }

    #[test]
    fn legacy_path_resolution() {
        let sandbox = temp_sandbox("paths");
        let base = sandbox.join(".config");
        fs::create_dir_all(base.join("tilewm")).unwrap();
        fs::write(base.join("tilewm/init.lua"), "config = { gaps = 5 }\n").unwrap();

        assert_eq!(
            resolve_config_path_in(&base, Path::new("")),
            base.join("tilewm/init.lua")
        );
        assert_eq!(
            resolve_wallpaper_path_in(&base, ""),
            PathBuf::from(DEFAULT_WALLPAPER_PATH)
        );

        fs::create_dir_all(base.join("aquawm")).unwrap();
        fs::write(base.join("aquawm/config"), "#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_config_path_in(&base, Path::new("")),
            base.join("aquawm/config")
        );
        assert_eq!(
            resolve_config_path_in(&base, Path::new("/tmp/x")),
            PathBuf::from("/tmp/x")
        );
        assert_eq!(
            resolve_wallpaper_path_in(&base, DEFAULT_WALLPAPER_PATH),
            PathBuf::from(DEFAULT_WALLPAPER_PATH)
        );
        assert_eq!(
            resolve_wallpaper_path_in(&base, "/tmp/custom.jpg"),
            PathBuf::from("/tmp/custom.jpg")
        );
        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn xdg_base_resolution() {
        let base =
            config_base_dir_from(Some(OsStr::new("/custom/xdg")), Some(OsStr::new("/home/u")));
        assert_eq!(base, PathBuf::from("/custom/xdg"));
        let base = config_base_dir_from(
            Some(OsStr::new("relative/path")),
            Some(OsStr::new("/home/u")),
        );
        assert_eq!(base, PathBuf::from("/home/u/.config"));
        let base = config_base_dir_from(None, None);
        assert_eq!(base, PathBuf::from("/tmp/.config"));
        assert_eq!(
            default_config_path_in(&base),
            PathBuf::from("/tmp/.config/aquawm/config")
        );
        assert_eq!(
            default_wallpaper_path(),
            PathBuf::from(DEFAULT_WALLPAPER_PATH)
        );
    }

    #[test]
    fn modifier_parsing() {
        assert_eq!(parse_mods("Alt+Shift").unwrap(), MOD_ALT | MOD_SHIFT);
        assert_eq!(parse_mods("ctrl+alt").unwrap(), MOD_CTRL | MOD_ALT);
        assert_eq!(parse_mods("Super").unwrap(), MOD_SUPER);
        assert_eq!(parse_mods("logo|win-mod4").unwrap(), MOD_SUPER);
        assert!(parse_mods("Alt+Frobnicator").is_err());
    }

    #[test]
    fn known_builtin_actions() {
        assert!(Action::known_builtin_name("reload-config"));
        assert!(!Action::known_builtin_name("make-coffee"));
    }

    #[test]
    fn validation_clamps_numbers() {
        let json = r#"{
            "gaps": 9999,
            "mfact": 5.0,
            "nmaster": 0,
            "workspaces": 42,
            "split_ratio": 0.0,
            "vrr": 9,
            "terminal": "",
            "outputs": [{"name": "DP-1", "width": -5, "height": 1440, "refresh": -1, "scale": 99}],
            "bindings": [],
            "decorations": {"corner_radius": 500, "border_width": 99},
            "animations": {"duration_ms": 99999},
            "input": {
                "keyboard_repeat_delay": 5,
                "keyboard_repeat_rate": 999,
                "pointer_speed": 9.0
            },
            "effects": {
                "blur": {"radius": 999, "passes": 99},
                "window_opacity": 3.0,
                "inactive_opacity": 0.0
            }
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let cfg = cfg.validate().unwrap();
        assert_eq!(cfg.gaps, 256);
        assert_eq!(cfg.mfact, 0.95);
        assert_eq!(cfg.nmaster, 1);
        assert_eq!(cfg.workspaces, 9);
        assert_eq!(cfg.split_ratio, 0.1);
        assert_eq!(cfg.vrr, 2);
        assert_eq!(cfg.terminal, "kitty");
        assert_eq!(cfg.outputs.len(), 1);
        assert_eq!(cfg.outputs[0].width, 0);
        assert_eq!(cfg.outputs[0].refresh, 0.0);
        assert_eq!(cfg.outputs[0].scale, 4.0);
        assert!(cfg.bindings.is_empty());
        assert_eq!(cfg.decorations.corner_radius, 64);
        assert_eq!(cfg.decorations.border_width, 16);
        assert_eq!(cfg.animations.duration_ms, 2000);
        assert_eq!(cfg.input.keyboard_repeat_delay, 100);
        assert_eq!(cfg.input.keyboard_repeat_rate, 100);
        assert_eq!(cfg.input.pointer_speed, 1.0);
        assert_eq!(cfg.effects.blur.radius, 64);
        assert_eq!(cfg.effects.blur.passes, 4);
        assert_eq!(cfg.effects.window_opacity, 1.0);
        assert_eq!(cfg.effects.inactive_opacity, 0.1);
    }

    #[test]
    fn validation_accepts_valid_snapshot_and_rules() {
        let json = r##"{
            "gaps": 12,
            "mfact": 0.7,
            "nmaster": 2,
            "workspaces": 2,
            "wallpaper": "/tmp/wall.jpg",
            "bindings": [
                {"mods": "Alt", "key": "x", "action": "close"},
                {"mods": "Super", "key": "1", "action": {"workspace": 2}},
                {"mods": "Super", "key": "b", "action": {"notify": {"name": "toggle-bar"}}},
                {"mods": "Super", "key": "f", "action": {"spawn": {"argv": ["firefox"]}}}
            ],
            "rules": [
                {"match": {"app_id": "firefox"}, "workspace": 2},
                {"match": {"xwayland": true}, "floating": true},
                {"match": {"app_id": "mpv", "match_mode": "exact", "ignore_case": true}, "opacity": 0.85, "border_color": "#ff8800"},
                {"match": {"title": "*Picture*", "match_mode": "glob"}, "floating": true, "sticky": true}
            ]
        }"##;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let cfg = cfg.validate().unwrap();
        assert_eq!(cfg.gaps, 12);
        assert_eq!(cfg.mfact, 0.7);
        assert_eq!(cfg.nmaster, 2);
        assert_eq!(cfg.workspaces, 2);
        assert_eq!(cfg.wallpaper, "/tmp/wall.jpg");
        assert_eq!(cfg.bindings.len(), 4);
        assert_eq!(cfg.bindings[0].action, Action::Close);
        assert_eq!(cfg.bindings[1].action, Action::Workspace(2));
        assert_eq!(
            cfg.bindings[2].action,
            Action::Notify {
                name: "toggle-bar".into()
            }
        );
        assert_eq!(
            cfg.bindings[3].action,
            Action::Spawn {
                argv: vec!["firefox".into()]
            }
        );
        assert_eq!(cfg.rules.len(), 4);
        assert_eq!(cfg.rules[0].matches.app_id, "firefox");
        assert_eq!(cfg.rules[0].floating, None);
        assert_eq!(cfg.rules[0].workspace, 2);
        assert_eq!(cfg.rules[1].matches.xwayland, Some(true));
        assert_eq!(cfg.rules[1].floating, Some(true));
        assert_eq!(cfg.rules[2].opacity, Some(0.85));
        assert!(cfg.rules[2].border_color.is_some());
        assert_eq!(
            cfg.rules[3].matches.match_mode,
            crate::rules::MatchMode::Glob
        );
        assert_eq!(cfg.rules[3].sticky, Some(true));
    }

    #[test]
    fn new_actions_and_rule_clamping() {
        let cfg: Config = serde_json::from_str(
            r##"{
                "bindings": [
                    {"mods": "Super", "key": "f", "action": "toggle-fullscreen"},
                    {"mods": "Super", "key": "Tab", "action": "focus-next"},
                    {"mods": "Super", "key": "g", "action": {"layout": "grid"}},
                    {"mods": "Super", "key": "s", "action": "swap-next"}
                ],
                "rules": [
                    {"match": {"app_id": "mpv"}, "opacity": 9.0, "fullscreen": true, "sticky": true}
                ]
            }"##,
        )
        .unwrap();
        let cfg = cfg.validate().unwrap();
        assert_eq!(cfg.bindings[0].action, Action::ToggleFullscreen);
        assert_eq!(cfg.bindings[1].action, Action::FocusNext);
        assert_eq!(cfg.bindings[2].action, Action::Layout(Layout::Grid));
        assert_eq!(cfg.bindings[3].action, Action::SwapNext);
        assert_eq!(cfg.rules[0].opacity, Some(1.0));
        assert_eq!(cfg.rules[0].fullscreen, Some(true));
        assert_eq!(cfg.rules[0].sticky, Some(true));
        assert!(
            Action::known_builtin_name("toggle-fullscreen")
                && Action::known_builtin_name("swap-next")
                && Action::known_builtin_name("layout")
        );
    }

    #[test]
    fn output_scale_exact_wildcard_and_default() {
        let cfg: Config = serde_json::from_str(
            r#"{"outputs":[{"name":"","scale":1.5},{"name":"DP-1","scale":2.0}]}"#,
        )
        .unwrap();
        let cfg = cfg.validate().unwrap();
        assert_eq!(cfg.output_scale("DP-1"), 2.0);
        assert_eq!(cfg.output_scale("HDMI-A-1"), 1.5);
        let empty = Config::default();
        assert_eq!(empty.output_scale("DP-1"), 1.0);
    }

    #[test]
    fn missing_sections_use_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"gaps": 3}"#).unwrap();
        assert_eq!(cfg.gaps, 3);
        assert_eq!(cfg.workspaces, 4);
        assert_eq!(cfg.bindings.len(), default_config().bindings.len());
        assert_eq!(cfg.keyboard, KeyboardConfig::default());
        assert!(cfg.outputs.is_empty());
        assert_eq!(cfg.decorations, Decorations::default());
    }

    #[test]
    fn invalid_snapshot_is_rejected() {
        let bad_key: Config = serde_json::from_str(
            r#"{"bindings":[{"mods":"Alt","key":"not-a-real-key-xyz","action":"close"}]}"#,
        )
        .unwrap();
        let errs = bad_key.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("unknown key name")));

        let bad_mods: Config = serde_json::from_str(
            r#"{"bindings":[{"mods":"Alt+Frobnicator","key":"x","action":"close"}]}"#,
        )
        .unwrap();
        assert!(bad_mods.validate().is_err());

        let bad_ws: Config = serde_json::from_str(
            r#"{"bindings":[{"mods":"Alt","key":"x","action":{"workspace":99}}]}"#,
        )
        .unwrap();
        assert!(bad_ws.validate().is_err());

        let empty_spawn: Config = serde_json::from_str(
            r#"{"bindings":[{"mods":"Alt","key":"x","action":{"spawn":{"argv":[]}}}]}"#,
        )
        .unwrap();
        assert!(empty_spawn.validate().is_err());

        let bad_rule: Config =
            serde_json::from_str(r#"{"rules":[{"match":{"app_id":"x"},"workspace":0}]}"#).unwrap();
        assert!(bad_rule.validate().is_err());

        assert!(serde_json::from_str::<Config>(r#"{"unknown_field": 1}"#).is_err());
        assert!(serde_json::from_str::<Config>(r#"{"layout":"nope"}"#).is_err());
        let rule = Rule {
            matches: RuleMatch::default(),
            floating: Some(true),
            workspace: 0,
            ..Rule::default()
        };
        assert!(serde_json::to_string(&rule).unwrap().contains("match"));
    }
    #[test]
    fn input_defaults_and_parsing() {
        let c = default_config();
        assert_eq!(c.input.keyboard_repeat_delay, 600);
        assert_eq!(c.input.keyboard_repeat_rate, 25);
        assert!(c.input.tap_to_click);
        assert!(c.input.disable_while_typing);
        assert!(c.input.middle_emulation);
        assert_eq!(c.input.pointer_acceleration, PointerAcceleration::Adaptive);
        assert_eq!(c.input.scroll_method, ScrollMethod::TwoFinger);

        let cfg: Config = serde_json::from_str(
            r#"{
                "input": {
                    "keyboard_repeat_delay": 350,
                    "keyboard_repeat_rate": 40,
                    "tap_to_click": false,
                    "natural_scroll": true,
                    "pointer_acceleration": "flat",
                    "pointer_speed": -0.25,
                    "scroll_method": "edge"
                }
            }"#,
        )
        .unwrap();
        let cfg = cfg.validate().unwrap();
        assert_eq!(cfg.input.keyboard_repeat_delay, 350);
        assert_eq!(cfg.input.keyboard_repeat_rate, 40);
        assert!(!cfg.input.tap_to_click);
        assert!(cfg.input.natural_scroll);
        assert_eq!(cfg.input.pointer_acceleration, PointerAcceleration::Flat);
        assert_eq!(cfg.input.pointer_speed, -0.25);
        assert_eq!(cfg.input.scroll_method, ScrollMethod::Edge);
    }
}
