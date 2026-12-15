//! Window rules: declarative matchers evaluated top to bottom at map time.
//!
//! A rule matches when every present match field matches (absent fields are
//! wildcards); all matching rules apply in snapshot order, later ones win.
//! Substring matching is the default; exact and glob modes plus optional
//! case-insensitivity are available per matcher.

use crate::effects::Color;
use serde::{Deserialize, Serialize};

/// How `app_id` / `title` patterns are matched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MatchMode {
    #[default]
    Substring,
    Exact,
    Glob,
}

impl MatchMode {
    pub fn matches(self, haystack: &str, pattern: &str, ignore_case: bool) -> bool {
        if pattern.is_empty() {
            return true;
        }
        match self {
            MatchMode::Substring => {
                if ignore_case {
                    haystack.to_lowercase().contains(&pattern.to_lowercase())
                } else {
                    haystack.contains(pattern)
                }
            }
            MatchMode::Exact => {
                if ignore_case {
                    haystack.to_lowercase() == pattern.to_lowercase()
                } else {
                    haystack == pattern
                }
            }
            MatchMode::Glob => {
                if ignore_case {
                    let h: Vec<char> = haystack.chars().flat_map(|c| c.to_lowercase()).collect();
                    let p: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
                    glob_match(&p, &h)
                } else {
                    let h: Vec<char> = haystack.chars().collect();
                    let p: Vec<char> = pattern.chars().collect();
                    glob_match(&p, &h)
                }
            }
        }
    }
}

/// Iterative `*`/`?` glob matcher (linear-ish with star backtracking).
fn glob_match(pattern: &[char], text: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_text = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            star_text = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            star_text += 1;
            ti = star_text;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleMatch {
    /// Empty = wildcard (xdg app_id / X11 class).
    pub app_id: String,
    /// Empty = wildcard.
    pub title: String,
    /// `None` = either protocol.
    pub xwayland: Option<bool>,
    /// Match `app_id`/`title` case-insensitively.
    pub ignore_case: bool,
    /// Substring (default), exact, or `*`/`?` glob.
    pub match_mode: MatchMode,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rule {
    #[serde(rename = "match")]
    pub matches: RuleMatch,
    /// `None` = leave alone.
    pub floating: Option<bool>,
    /// 0 = leave alone, otherwise 1-based workspace number.
    pub workspace: i32,
    pub fullscreen: Option<bool>,
    pub maximized: Option<bool>,
    /// Keep visible on every workspace.
    pub sticky: Option<bool>,
    /// Per-window opacity multiplier (clamped 0.1..=1.0).
    pub opacity: Option<f32>,
    /// Override focus border color for this window.
    pub border_color: Option<Color>,
}

pub fn rule_matches(rule: &Rule, app_id: &str, title: &str, is_xwayland: bool) -> bool {
    let m = &rule.matches;
    if !m.match_mode.matches(app_id, &m.app_id, m.ignore_case) {
        return false;
    }
    if !m.match_mode.matches(title, &m.title, m.ignore_case) {
        return false;
    }
    if let Some(expected) = m.xwayland
        && expected != is_xwayland
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(
        app_id: &str,
        title: &str,
        xwayland: Option<bool>,
        floating: Option<bool>,
        workspace: i32,
    ) -> Rule {
        Rule {
            matches: RuleMatch {
                app_id: app_id.into(),
                title: title.into(),
                xwayland,
                ..RuleMatch::default()
            },
            floating,
            workspace,
            ..Rule::default()
        }
    }

    #[test]
    fn empty_rule_matches_everything() {
        let r = make("", "", None, Some(true), 0);
        assert!(rule_matches(&r, "foot", "term", false));
        assert!(rule_matches(&r, "xterm", "", true));
    }

    #[test]
    fn app_id_substring_case_sensitive() {
        let r = make("fire", "", None, Some(true), 0);
        assert!(rule_matches(&r, "firefox", "", false));
        let r = make("Fire", "", None, Some(true), 0);
        assert!(!rule_matches(&r, "firefox", "", false));
        let r = make("chrom", "", None, Some(true), 0);
        assert!(!rule_matches(&r, "firefox", "", false));
    }

    #[test]
    fn title_substring() {
        let r = make("", "Picture-in-Picture", None, Some(true), 0);
        assert!(rule_matches(
            &r,
            "firefox",
            "Some Video - Picture-in-Picture",
            false
        ));
        assert!(!rule_matches(&r, "firefox", "", false));
        let r = make("", "", None, Some(true), 0);
        assert!(rule_matches(&r, "firefox", "", false));
    }

    #[test]
    fn protocol_gate() {
        let wx = make("", "", Some(true), Some(true), 0);
        assert!(rule_matches(&wx, "xterm", "", true));
        assert!(!rule_matches(&wx, "foot", "", false));
        let xdg = make("", "", Some(false), Some(true), 0);
        assert!(!rule_matches(&xdg, "xterm", "", true));
        assert!(rule_matches(&xdg, "foot", "", false));
    }

    #[test]
    fn combined_fields_and_together() {
        let r = make("firefox", "Picture", Some(false), Some(true), 0);
        assert!(rule_matches(
            &r,
            "firefox",
            "Vid - Picture-in-Picture",
            false
        ));
        let r = make("firefox", "Picture", Some(true), Some(true), 0);
        assert!(!rule_matches(
            &r,
            "firefox",
            "Vid - Picture-in-Picture",
            false
        ));
    }

    #[test]
    fn match_modes_and_case_insensitivity() {
        let mut r = make("FireFox", "", None, Some(true), 0);
        r.matches.ignore_case = true;
        assert!(rule_matches(&r, "firefox", "", false));

        let mut r = make("firefox", "", None, Some(true), 0);
        r.matches.match_mode = MatchMode::Exact;
        assert!(rule_matches(&r, "firefox", "", false));
        assert!(!rule_matches(&r, "firefox-esr", "", false));

        let mut r = make("fire*", "", None, Some(true), 0);
        r.matches.match_mode = MatchMode::Glob;
        assert!(rule_matches(&r, "firefox", "", false));
        assert!(!rule_matches(&r, "thunderbird", "", false));
        let r = make("org.*.App", "", None, Some(true), 0);
        let mut r = r;
        r.matches.match_mode = MatchMode::Glob;
        assert!(rule_matches(&r, "org.mozilla.App", "", false));
        let mut r = make("a?c", "", None, Some(true), 0);
        r.matches.match_mode = MatchMode::Exact;
        r.matches.match_mode = MatchMode::Glob;
        assert!(rule_matches(&r, "abc", "", false));
        assert!(!rule_matches(&r, "ac", "", false));
    }

    #[test]
    fn defaults() {
        let r = Rule::default();
        assert!(r.matches.app_id.is_empty() && r.matches.title.is_empty());
        assert!(r.matches.xwayland.is_none());
        assert!(!r.matches.ignore_case);
        assert_eq!(r.matches.match_mode, MatchMode::Substring);
        assert!(r.floating.is_none());
        assert_eq!(r.workspace, 0);
        assert!(r.opacity.is_none() && r.border_color.is_none());
    }
}
