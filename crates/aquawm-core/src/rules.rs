//! Window rules: declarative matchers evaluated top to bottom at map time.
//!
//! A rule matches when every present match field matches (absent fields are
//! wildcards); all matching rules apply in snapshot order, later ones win.
//! Matching is substring-based and case-sensitive.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleMatch {
    /// Empty = wildcard (xdg app_id / X11 class).
    pub app_id: String,
    /// Empty = wildcard.
    pub title: String,
    /// `None` = either protocol.
    pub xwayland: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rule {
    #[serde(rename = "match")]
    pub matches: RuleMatch,
    /// `None` = leave alone.
    pub floating: Option<bool>,
    /// 0 = leave alone, otherwise 1-based workspace number.
    pub workspace: i32,
}

pub fn rule_matches(rule: &Rule, app_id: &str, title: &str, is_xwayland: bool) -> bool {
    let m = &rule.matches;
    if !m.app_id.is_empty() && !app_id.contains(&m.app_id) {
        return false;
    }
    if !m.title.is_empty() && !title.contains(&m.title) {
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
            },
            floating,
            workspace,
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
    fn defaults() {
        let r = Rule::default();
        assert!(r.matches.app_id.is_empty() && r.matches.title.is_empty());
        assert!(r.matches.xwayland.is_none());
        assert!(r.floating.is_none());
        assert_eq!(r.workspace, 0);
    }
}
