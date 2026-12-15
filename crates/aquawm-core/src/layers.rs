//! Pure exclusive-zone geometry for layer-shell surfaces.
//!
//! Mirrors wlroots' `wlr_layer_surface_v1_get_exclusive_edge` behaviour:
//! only a single edge or an edge spanning the full perpendicular reserves
//! space; corner-anchored, opposing-edge, and unanchored surfaces reserve
//! nothing.

use crate::geometry::Rect;
use serde::{Deserialize, Serialize};

/// Anchor bits (same values as WLR_EDGE_* and layer-shell anchors).
pub const ANCHOR_TOP: u32 = 1 << 0;
pub const ANCHOR_BOTTOM: u32 = 1 << 1;
pub const ANCHOR_LEFT: u32 = 1 << 2;
pub const ANCHOR_RIGHT: u32 = 1 << 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Margins {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// Shrink `usable` by `exclusive_zone` (+ the edge's margin) on the
/// anchored edge. `exclusive_zone <= 0` reserves nothing.
pub fn apply_exclusive_zone(
    mut usable: Rect,
    anchor: u32,
    exclusive_zone: i32,
    margins: Margins,
) -> Rect {
    if exclusive_zone <= 0 {
        return usable;
    }
    const TOP_FULL: u32 = ANCHOR_LEFT | ANCHOR_RIGHT | ANCHOR_TOP;
    const BOTTOM_FULL: u32 = ANCHOR_LEFT | ANCHOR_RIGHT | ANCHOR_BOTTOM;
    const LEFT_FULL: u32 = ANCHOR_TOP | ANCHOR_BOTTOM | ANCHOR_LEFT;
    const RIGHT_FULL: u32 = ANCHOR_TOP | ANCHOR_BOTTOM | ANCHOR_RIGHT;
    match anchor {
        ANCHOR_TOP | TOP_FULL => {
            usable.y += exclusive_zone + margins.top;
            usable.h -= exclusive_zone + margins.top;
        }
        ANCHOR_BOTTOM | BOTTOM_FULL => {
            usable.h -= exclusive_zone + margins.bottom;
        }
        ANCHOR_LEFT | LEFT_FULL => {
            usable.x += exclusive_zone + margins.left;
            usable.w -= exclusive_zone + margins.left;
        }
        ANCHOR_RIGHT | RIGHT_FULL => {
            usable.w -= exclusive_zone + margins.right;
        }
        _ => {}
    }
    if usable.w < 0 {
        usable.w = 0;
    }
    if usable.h < 0 {
        usable.h = 0;
    }
    usable
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Rect = Rect::new(0, 0, 1920, 1080);

    #[test]
    fn zero_and_overlay_zone_leave_area() {
        assert_eq!(
            apply_exclusive_zone(FULL, ANCHOR_TOP, 0, Margins::default()),
            FULL
        );
        assert_eq!(
            apply_exclusive_zone(FULL, ANCHOR_TOP, -1, Margins::default()),
            FULL
        );
    }

    #[test]
    fn top_bar() {
        let u = apply_exclusive_zone(
            FULL,
            ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT,
            30,
            Margins::default(),
        );
        assert_eq!(u, Rect::new(0, 30, 1920, 1050));
    }

    #[test]
    fn single_edges() {
        let u = apply_exclusive_zone(FULL, ANCHOR_BOTTOM, 40, Margins::default());
        assert_eq!(u, Rect::new(0, 0, 1920, 1040));

        let u = apply_exclusive_zone(
            FULL,
            ANCHOR_LEFT | ANCHOR_TOP | ANCHOR_BOTTOM,
            64,
            Margins::default(),
        );
        assert_eq!(u, Rect::new(64, 0, 1856, 1080));

        let u = apply_exclusive_zone(FULL, ANCHOR_RIGHT, 200, Margins::default());
        assert_eq!(u, Rect::new(0, 0, 1720, 1080));
    }

    #[test]
    fn stacked_bars_compose() {
        let u = apply_exclusive_zone(
            FULL,
            ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT,
            30,
            Margins::default(),
        );
        let u = apply_exclusive_zone(u, ANCHOR_BOTTOM, 40, Margins::default());
        assert_eq!(u, Rect::new(0, 30, 1920, 1010));
    }

    #[test]
    fn offset_output_respected() {
        let u = apply_exclusive_zone(
            Rect::new(1920, 0, 1920, 1080),
            ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT,
            30,
            Margins::default(),
        );
        assert_eq!(u, Rect::new(1920, 30, 1920, 1050));
    }

    #[test]
    fn non_owning_anchors_reserve_nothing() {
        assert_eq!(apply_exclusive_zone(FULL, 0, 100, Margins::default()), FULL);
        assert_eq!(
            apply_exclusive_zone(
                FULL,
                ANCHOR_TOP | ANCHOR_BOTTOM | ANCHOR_LEFT | ANCHOR_RIGHT,
                50,
                Margins::default()
            ),
            FULL
        );
        assert_eq!(
            apply_exclusive_zone(FULL, ANCHOR_TOP | ANCHOR_BOTTOM, 50, Margins::default()),
            FULL
        );
        assert_eq!(
            apply_exclusive_zone(FULL, ANCHOR_TOP | ANCHOR_LEFT, 50, Margins::default()),
            FULL
        );
    }

    #[test]
    fn margin_folds_into_reserve() {
        let u = apply_exclusive_zone(
            FULL,
            ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT,
            30,
            Margins {
                top: 4,
                ..Margins::default()
            },
        );
        assert_eq!(u, Rect::new(0, 34, 1920, 1046));
    }

    #[test]
    fn absurd_zone_never_inverts() {
        let u = apply_exclusive_zone(FULL, ANCHOR_TOP, 5000, Margins::default());
        assert_eq!(u, Rect::new(0, 5000, 1920, 0));
    }
}
