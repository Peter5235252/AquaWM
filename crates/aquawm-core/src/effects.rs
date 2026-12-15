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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Shadow {
    pub enabled: bool,
    /// Blur extent in logical pixels.
    pub size: i32,
    /// 0.0 ..= 1.0
    pub opacity: f32,
    pub color: Color,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 18,
            opacity: 0.35,
            color: Color::rgb(0, 0, 0),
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animations {
    pub enabled: bool,
    /// Base duration in milliseconds.
    pub duration_ms: i32,
    pub curve: AnimationCurve,
    pub window_move: bool,
    pub window_fade: bool,
    pub workspace_switch: bool,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 180,
            curve: AnimationCurve::EaseOut,
            window_move: true,
            window_fade: true,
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
            enabled: false,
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
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            blur: Blur::default(),
            window_opacity: 1.0,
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
        assert!(!effects.blur.enabled);
        assert_eq!(effects.window_opacity, 1.0);
        let deco = Decorations::default();
        assert_eq!(deco.corner_radius, 10);
        assert_eq!(deco.border_width, 2);
        let json = serde_json::to_string(&deco).unwrap();
        let back: Decorations = serde_json::from_str(&json).unwrap();
        assert_eq!(back, deco);
    }
}
