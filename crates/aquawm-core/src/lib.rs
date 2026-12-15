//! Pure, dependency-light logic shared by the AquaWM compositor and tools.
//!
//! This crate has no Wayland, graphics, or process dependencies and is
//! compiled with the workspace `unsafe_code = "forbid"` lint.

pub mod config;
pub mod configwatch;
pub mod effects;
pub mod font;
pub mod geometry;
pub mod image;
pub mod layers;
pub mod rules;
pub mod tiling;
pub mod warnbar;

pub use config::{
    Action, Config, InputConfig, Keybind, PointerAcceleration, ScrollMethod, default_config,
    parse_mods, validate,
};
pub use geometry::Rect;
pub use tiling::Layout;
