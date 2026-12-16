//! Visual-effect configuration: decorations, animations, blur.
//!
//! Everything here is declarative and validated so the compositor can apply
//! it live and degrade gracefully when GPU shaders are unavailable.

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// RGBA color parsed from `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s
            .strip_prefix('#')
            .ok_or_else(|| format!("color must start with '#': {s}"))?;
        let parse = |range: std::ops::Range<usize>| -> Result<u8, String> {
            u8::from_str_radix(&hex[range], 16).map_err(|_| format!("invalid hex color: {s}"))
        };
        match hex.len() {
            6 => Ok(Color::rgb(parse(0..2)?, parse(2..4)?, parse(4..6)?)),
            8 => Ok(Color::rgba(
                parse(0..2)?,
                parse(2..4)?,
                parse(4..6)?,
                parse(6..8)?,
            )),
            _ => Err(format!("color must be #rrggbb or #rrggbbaa: {s}")),
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.a == 255 {
            write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            write!(
                f,
                "#{:02x}{:02x}{:02x}{:02x}",
                self.r, self.g, self.b, self.a
            )
        }
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColorVisitor;
        impl Visitor<'_> for ColorVisitor {
            type Value = Color;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a hex color like #4ea1ff or #00000080")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Color, E> {
                value.parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_str(ColorVisitor)
    }
}

impl Color {
    /// Linearly interpolate between two colors in sRGB space.
    pub fn lerp(from: Color, to: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color::rgba(
            mix(from.r, to.r),
            mix(from.g, to.g),
            mix(from.b, to.b),
            mix(from.a, to.a),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Shadow {
    pub enabled: bool,
    /// Blur extent in logical pixels.
    pub size: i32,
    /// 0.0 ..= 1.0
    pub opacity: f32,
    pub color: Color,
    /// Also draw drop shadows around tiled (and other non-floating) windows.
    pub all_windows: bool,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 18,
            opacity: 0.35,
            color: Color::rgb(0, 0, 0),
            all_windows: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Decorations {
    /// Rounded window corners in logical pixels (0 disables rounding).
    pub corner_radius: i32,
    /// Focus border thickness in logical pixels (0 disables borders).
    pub border_width: i32,
    pub active_border: Color,
    pub inactive_border: Color,
    pub shadow: Shadow,
}

impl Default for Decorations {
    fn default() -> Self {
        Self {
            corner_radius: 10,
            border_width: 2,
            active_border: Color::rgb(0x4e, 0xa1, 0xff),
            inactive_border: Color::rgb(0x3a, 0x3a, 0x44),
            shadow: Shadow::default(),
        }
    }
}

/// Easing curves for layout/workspace/open-close animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnimationCurve {
    Linear,
    #[default]
    EaseOut,
    EaseInOut,
    Spring,
}

impl AnimationCurve {
    /// Evaluate the normalized curve at progress `t` (clamped to `0..=1`).
    /// Curves other than `Linear` may slightly overshoot 1.0 (spring), so
    /// callers animating opacity should clamp the result.
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            AnimationCurve::Linear => t,
            AnimationCurve::EaseOut => 1.0 - (1.0 - t).powi(3),
            AnimationCurve::EaseInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            AnimationCurve::Spring => {
                if t >= 1.0 {
                    1.0
                } else {
                    1.0 - (-6.0 * t).exp() * (7.0 * t).cos()
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animations {
    pub enabled: bool,
    /// Base duration in milliseconds.
    pub duration_ms: i32,
    pub curve: AnimationCurve,
    pub window_move: bool,
    /// Smoothly animate window size changes during tiling/layout transitions.
    pub window_resize: bool,
    pub window_fade: bool,
    /// Fade a closed window's last rendered frame instead of popping it away.
    pub window_close: bool,
    /// Smoothly interpolate focus border colors.
    pub border_transition: bool,
    pub workspace_switch: bool,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 180,
            curve: AnimationCurve::EaseOut,
            window_move: true,
            window_resize: true,
            window_fade: true,
            window_close: true,
            border_transition: true,
            workspace_switch: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Blur {
    pub enabled: bool,
    /// Blur radius in logical pixels.
    pub radius: i32,
    /// Number of downsample/upsample passes (1..=4).
    pub passes: i32,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            enabled: true,
            radius: 12,
            passes: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Effects {
    pub blur: Blur,
    /// Global window opacity, 0.1 ..= 1.0.
    pub window_opacity: f32,
    /// Opacity multiplier for unfocused windows, 0.1 ..= 1.0 (1.0 disables).
    pub inactive_opacity: f32,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            blur: Blur::default(),
            window_opacity: 1.0,
            inactive_opacity: 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_roundtrip() {
        let c: Color = "#4ea1ff".parse().unwrap();
        assert_eq!(c, Color::rgb(0x4e, 0xa1, 0xff));
        assert_eq!(c.to_string(), "#4ea1ff");
        let c: Color = "#00000080".parse().unwrap();
        assert_eq!(c, Color::rgba(0, 0, 0, 0x80));
        assert_eq!(c.to_string(), "#00000080");
        assert!("#12345".parse::<Color>().is_err());
        assert!("4ea1ff".parse::<Color>().is_err());
        assert!("#zzzzzz".parse::<Color>().is_err());
    }

    #[test]
    fn defaults_are_tasteful_and_serializable() {
        let effects = Effects::default();
        assert!(effects.blur.enabled);
        assert!(effects.blur.radius > 0);
        assert!(effects.blur.passes >= 1);
        assert_eq!(effects.window_opacity, 1.0);
        assert_eq!(effects.inactive_opacity, 1.0);
        let deco = Decorations::default();
        assert_eq!(deco.corner_radius, 10);
        assert_eq!(deco.border_width, 2);
        assert!(!deco.shadow.all_windows);
        let json = serde_json::to_string(&deco).unwrap();
        let back: Decorations = serde_json::from_str(&json).unwrap();
        assert_eq!(back, deco);
        let anim = Animations::default();
        assert!(anim.window_close);
        assert!(anim.border_transition);
    }

    #[test]
    fn animation_curves_and_color_lerp() {
        for curve in [
            AnimationCurve::Linear,
            AnimationCurve::EaseOut,
            AnimationCurve::EaseInOut,
            AnimationCurve::Spring,
        ] {
            assert_eq!(curve.apply(0.0), 0.0);
            assert!((curve.apply(1.0) - 1.0).abs() < 1e-5);
            assert!(curve.apply(0.5).is_finite());
        }
        assert_eq!(AnimationCurve::Linear.apply(0.25), 0.25);
        assert!(AnimationCurve::EaseOut.apply(0.5) > 0.5);
        let a = Color::rgb(0, 100, 200);
        let b = Color::rgb(100, 200, 0);
        assert_eq!(Color::lerp(a, b, 0.0), a);
        assert_eq!(Color::lerp(a, b, 1.0), b);
        assert_eq!(Color::lerp(a, b, 0.5), Color::rgb(50, 150, 100));
        assert_eq!(Color::lerp(a, b, 2.0), b);
    }
}
