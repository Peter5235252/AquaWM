//! Pure tiling geometry for AquaWM.
//!
//! Ported 1:1 from the original `tiling.hpp`:
//! * master-stack: first `nmaster` windows share the left column,
//! * dwindle: every window splits the remaining area along its long axis,
//! * grid: equal cells, partial last row stretched across the width,
//! * monocle: every window takes the whole area.

use crate::geometry::Rect;
use serde::{Deserialize, Serialize};

/// Tiling layouts, in cycle order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    #[default]
    Master,
    Dwindle,
    Grid,
    Monocle,
}

impl Layout {
    pub const ALL: [Layout; 4] = [
        Layout::Master,
        Layout::Dwindle,
        Layout::Grid,
        Layout::Monocle,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Layout::Master => "master",
            Layout::Dwindle => "dwindle",
            Layout::Grid => "grid",
            Layout::Monocle => "monocle",
        }
    }

    pub fn from_name(name: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|layout| layout.name() == name)
    }

    /// Next layout in cycle order (used by `cycle-layout`).
    pub const fn next(self) -> Layout {
        match self {
            Layout::Master => Layout::Dwindle,
            Layout::Dwindle => Layout::Grid,
            Layout::Grid => Layout::Monocle,
            Layout::Monocle => Layout::Master,
        }
    }
}

/// Master-stack layout: `nmaster` windows stacked in the left column,
/// remaining windows stacked in the right column.
pub fn master_stack(count: i32, area: Rect, nmaster: i32, mfact: f32) -> Vec<Rect> {
    let mut out = Vec::new();
    if count <= 0 || area.w <= 0 || area.h <= 0 {
        return out;
    }
    let nmaster = nmaster.max(1);
    let mfact = mfact.clamp(0.05, 0.95);

    let nmaster_clamped = count.min(nmaster);
    let nstack = count - nmaster_clamped;

    let mut master_w = area.w;
    let mut stack_x = area.x;
    if nstack > 0 && area.w > 1 {
        master_w = ((area.w as f32 * mfact) as i32).clamp(1, area.w - 1);
        stack_x = area.x + master_w;
    }
    let stack_w = area.w - master_w;

    out.reserve(count as usize);

    // Master column: split vertically, handing remainder pixels to the
    // first windows so nothing is lost.
    for i in 0..nmaster_clamped {
        let h = area.h / nmaster_clamped;
        let rem = area.h % nmaster_clamped;
        let extra = if i < rem { 1 } else { 0 };
        let offset = if i < rem { i } else { rem };
        out.push(Rect::new(
            area.x,
            area.y + i * h + offset,
            master_w,
            h + extra,
        ));
    }

    // Stack column: same vertical split for the remaining windows.
    for i in 0..nstack {
        let h = area.h / nstack;
        let rem = area.h % nstack;
        let extra = if i < rem { 1 } else { 0 };
        let offset = if i < rem { i } else { rem };
        out.push(Rect::new(
            stack_x,
            area.y + i * h + offset,
            stack_w,
            h + extra,
        ));
    }

    out
}

/// Insets a layout box inside `work` so the outer and inner gaps both equal
/// `gaps` exactly, including odd gap values (which cannot be split evenly
/// into two equal half-gaps).
fn apply_tile_gaps_checked(box_rect: Rect, work: Rect, gaps: i32) -> Option<Rect> {
    let gaps = gaps.max(0);
    let half = gaps / 2;
    let extra = gaps % 2;
    let left = half + extra;
    let top = half + extra;
    let right = half
        + if box_rect.x + box_rect.w >= work.x + work.w {
            extra
        } else {
            0
        };
    let bottom = half
        + if box_rect.y + box_rect.h >= work.y + work.h {
            extra
        } else {
            0
        };
    let w = box_rect.w - left - right;
    let h = box_rect.h - top - bottom;
    if w < 1 || h < 1 {
        return None;
    }
    Some(Rect::new(box_rect.x + left, box_rect.y + top, w, h))
}

pub fn apply_tile_gaps(box_rect: Rect, work: Rect, gaps: i32) -> Rect {
    apply_tile_gaps_checked(box_rect, work, gaps)
        .unwrap_or_else(|| Rect::new(box_rect.x, box_rect.y, box_rect.w.max(1), box_rect.h.max(1)))
}

fn layout_raw(
    layout: Layout,
    count: i32,
    area: Rect,
    nmaster: i32,
    mfact: f32,
    split_ratio: f32,
) -> Vec<Rect> {
    match layout {
        Layout::Master => master_stack(count, area, nmaster, mfact),
        Layout::Dwindle => dwindle(count, area, split_ratio),
        Layout::Grid => grid(count, area),
        Layout::Monocle => monocle(count, area),
    }
}

/// Compute final tile rectangles for a layout, reducing the effective gap when
/// the requested gap cannot fit around the layout's cells. The returned vector
/// always has `count` valid, positive rects inside `area` whenever `area` is
/// non-empty; callers never have to skip placement for small areas.
pub fn layout_boxes(
    layout: Layout,
    count: i32,
    area: Rect,
    gaps: i32,
    nmaster: i32,
    mfact: f32,
    split_ratio: f32,
) -> Vec<Rect> {
    if count <= 0 || area.w <= 0 || area.h <= 0 {
        return Vec::new();
    }
    let requested_gaps = gaps.clamp(0, 256);
    for gaps in (0..=requested_gaps).rev() {
        let half = gaps / 2;
        let work = Rect::new(
            area.x + half,
            area.y + half,
            area.w - 2 * half,
            area.h - 2 * half,
        );
        if work.w <= 0 || work.h <= 0 {
            continue;
        }
        let raw = layout_raw(layout, count, work, nmaster, mfact, split_ratio);
        if raw.len() != count as usize {
            continue;
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut valid = true;
        for box_rect in raw {
            match apply_tile_gaps_checked(box_rect, work, gaps) {
                Some(rect) => out.push(rect),
                None => {
                    valid = false;
                    break;
                }
            }
        }
        if valid && out.len() == count as usize {
            return out;
        }
    }

    // Physically impossible to give every window a pixel: still return one
    // clamped rect per window so no view is left with stale geometry.
    layout_raw(layout, count, area, nmaster, mfact, split_ratio)
        .into_iter()
        .map(|b| {
            let x = b.x.clamp(area.x, area.x + area.w - 1);
            let y = b.y.clamp(area.y, area.y + area.h - 1);
            let w = b.w.max(1).min(area.x + area.w - x);
            let h = b.h.max(1).min(area.y + area.h - y);
            Rect::new(x, y, w, h)
        })
        .collect()
}

/// Clamp the dwindle split fraction to `0.10 ..= 0.90`.
pub fn clamp_ratio(ratio: f32) -> f32 {
    ratio.clamp(0.1, 0.9)
}

/// Dwindle layout: split the long axis at `ratio`, oldest keeps the first
/// piece, newer windows nest in the remaining region.
pub fn dwindle(count: i32, area: Rect, ratio: f32) -> Vec<Rect> {
    let mut out = Vec::new();
    if count <= 0 || area.w <= 0 || area.h <= 0 {
        return out;
    }
    let r = clamp_ratio(ratio);
    out.reserve(count as usize);
    let mut rest = area;
    for i in 0..count {
        if i == count - 1 {
            out.push(rest);
            break;
        }
        if rest.w >= rest.h && rest.w > 1 {
            let mut cut = (rest.w as f32 * r) as i32;
            cut = cut.clamp(1, rest.w - 1);
            out.push(Rect::new(rest.x, rest.y, cut, rest.h));
            rest.x += cut;
            rest.w -= cut;
        } else if rest.h > 1 {
            let mut cut = (rest.h as f32 * r) as i32;
            cut = cut.clamp(1, rest.h - 1);
            out.push(Rect::new(rest.x, rest.y, rest.w, cut));
            rest.y += cut;
            rest.h -= cut;
        } else {
            out.push(rest);
        }
    }
    out
}

/// Grid layout: equal cells, partial last row stretched across the width.
pub fn grid(count: i32, area: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    if count <= 0 || area.w <= 0 || area.h <= 0 {
        return out;
    }
    let mut cols: i32 = 1;
    while (cols as i64) * (cols as i64) * (area.h as i64) < (count as i64) * (area.w as i64) {
        cols += 1;
    }
    let rows = (count + cols - 1) / cols;
    out.reserve(count as usize);
    for i in 0..count {
        let cx = i % cols;
        let cy = i / cols;
        let row_count = if cy == rows - 1 {
            count - cy * cols
        } else {
            cols
        };
        let cw = area.w / row_count;
        let rem_w = area.w % row_count;
        let extra_w = if cx < rem_w { 1 } else { 0 };
        let rh = area.h / rows;
        let rem_h = area.h % rows;
        let extra_h = if cy < rem_h { 1 } else { 0 };
        let x = area.x + cx * cw + if cx < rem_w { cx } else { rem_w };
        let y = area.y + cy * rh + if cy < rem_h { cy } else { rem_h };
        out.push(Rect::new(x, y, cw + extra_w, rh + extra_h));
    }
    out
}

/// Monocle layout: every window takes the whole area.
pub fn monocle(count: i32, area: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    if count <= 0 || area.w <= 0 || area.h <= 0 {
        return out;
    }
    out.reserve(count as usize);
    for _ in 0..count {
        out.push(area);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total_area(rects: &[Rect]) -> i64 {
        rects.iter().map(|b| b.area()).sum()
    }

    #[test]
    fn master_stack_degenerate() {
        assert!(master_stack(0, Rect::new(0, 0, 800, 600), 1, 0.55).is_empty());
        assert!(master_stack(3, Rect::new(0, 0, 0, 600), 1, 0.55).is_empty());
    }

    #[test]
    fn master_stack_single_window() {
        let v = master_stack(1, Rect::new(0, 0, 800, 600), 1, 0.55);
        assert_eq!(v, vec![Rect::new(0, 0, 800, 600)]);
    }

    #[test]
    fn master_stack_three_windows() {
        let v = master_stack(3, Rect::new(0, 0, 1000, 800), 1, 0.55);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], Rect::new(0, 0, 550, 800));
        assert_eq!(v[1], Rect::new(550, 0, 450, 400));
        assert_eq!(v[2], Rect::new(550, 400, 450, 400));
        assert_eq!(total_area(&v), 1000 * 800);
    }

    #[test]
    fn master_stack_offset_area() {
        let v = master_stack(2, Rect::new(100, 50, 800, 600), 1, 0.5);
        assert_eq!(
            v,
            vec![Rect::new(100, 50, 400, 600), Rect::new(500, 50, 400, 600)]
        );
    }

    #[test]
    fn layouts_degenerate() {
        let area = Rect::new(0, 0, 1000, 800);
        assert!(dwindle(0, area, 0.5).is_empty());
        assert!(dwindle(3, Rect::new(0, 0, 0, 600), 0.5).is_empty());
        assert!(grid(0, area).is_empty());
        assert!(monocle(0, area).is_empty());
    }

    #[test]
    fn dwindle_wide_and_tall() {
        let area = Rect::new(0, 0, 1000, 800);
        let v = dwindle(2, area, 0.5);
        assert_eq!(
            v,
            vec![Rect::new(0, 0, 500, 800), Rect::new(500, 0, 500, 800)]
        );
        assert_eq!(total_area(&v), 1000 * 800);

        let v = dwindle(3, Rect::new(0, 0, 600, 900), 0.5);
        assert_eq!(
            v,
            vec![
                Rect::new(0, 0, 600, 450),
                Rect::new(0, 450, 300, 450),
                Rect::new(300, 450, 300, 450)
            ]
        );
        assert_eq!(total_area(&v), 600 * 900);
        for b in &v {
            assert!(b.inside(Rect::new(0, 0, 600, 900)));
        }
    }

    #[test]
    fn dwindle_clamps_and_conserves_area() {
        let area = Rect::new(0, 0, 1000, 800);
        let v = dwindle(1, area, 0.3);
        assert_eq!(v, vec![area]);
        let w = dwindle(4, area, 0.25);
        assert_eq!(w.len(), 4);
        assert_eq!(total_area(&w), 1000 * 800);
        let c = dwindle(4, area, 99.0);
        assert_eq!(total_area(&c), 1000 * 800);
    }

    #[test]
    fn dwindle_absurd_counts_terminate() {
        let bounds = Rect::new(0, 0, 100, 60);
        let v = dwindle(40, bounds, 0.5);
        assert_eq!(v.len(), 40);
        for b in &v {
            assert!(b.w >= 1 && b.h >= 1);
            assert!(b.inside(bounds));
        }
        let tiny = dwindle(10, Rect::new(5, 5, 3, 2), 0.5);
        assert_eq!(tiny.len(), 10);
        for b in &tiny {
            assert!(b.w >= 1 && b.h >= 1);
        }
    }

    #[test]
    fn grid_layouts() {
        let area = Rect::new(0, 0, 1000, 800);
        let v = grid(4, area);
        assert_eq!(v.len(), 4);
        assert_eq!(total_area(&v), 1000 * 800);
        for b in &v {
            assert!(b.inside(area));
        }

        let v = grid(3, Rect::new(0, 0, 900, 600));
        assert_eq!(total_area(&v), 900 * 600);
        assert_eq!(v[0], Rect::new(0, 0, 300, 600));
        assert_eq!(v[2], Rect::new(600, 0, 300, 600));

        let v = grid(5, Rect::new(0, 0, 900, 600));
        assert_eq!(total_area(&v), 900 * 600);
        assert_eq!(v[0], Rect::new(0, 0, 300, 300));
        assert_eq!(v[3], Rect::new(0, 300, 450, 300));
        assert_eq!(v[4], Rect::new(450, 300, 450, 300));

        let v = grid(1, Rect::new(100, 50, 800, 600));
        assert_eq!(v, vec![Rect::new(100, 50, 800, 600)]);
    }

    #[test]
    fn monocle_takes_all() {
        let area = Rect::new(0, 0, 1000, 800);
        let v = monocle(3, area);
        assert_eq!(v.len(), 3);
        for b in v {
            assert_eq!(b, area);
        }
    }

    #[test]
    fn tile_gaps_exact_for_odd_and_even_values() {
        let area = Rect::new(0, 0, 1000, 800);
        for gaps in [4, 5, 7] {
            let half = gaps / 2;
            let work = Rect::new(
                area.x + half,
                area.y + half,
                area.w - 2 * half,
                area.h - 2 * half,
            );
            let boxes = master_stack(2, work, 1, 0.5);
            let tiles: Vec<Rect> = boxes
                .iter()
                .map(|b| apply_tile_gaps(*b, work, gaps))
                .collect();
            assert_eq!(tiles[0].x, area.x + gaps);
            assert_eq!(tiles[0].y, area.y + gaps);
            assert_eq!(tiles[0].y + tiles[0].h, area.y + area.h - gaps);
            assert_eq!(tiles[1].x + tiles[1].w, area.x + area.w - gaps);
            assert_eq!(tiles[1].x - (tiles[0].x + tiles[0].w), gaps);
            // Vertical stack gaps too.
            let stack = master_stack(3, work, 3, 0.5);
            let stacked: Vec<Rect> = stack
                .iter()
                .map(|b| apply_tile_gaps(*b, work, gaps))
                .collect();
            assert_eq!(stacked[1].y - (stacked[0].y + stacked[0].h), gaps);
            assert_eq!(stacked[2].y - (stacked[1].y + stacked[1].h), gaps);
            let w2 = Rect::new(half, half, 500 - 2 * half, 400 - 2 * half);
            let stack_only = master_stack(2, w2, 2, 0.5);
            let sv: Vec<Rect> = stack_only
                .iter()
                .map(|b| apply_tile_gaps(*b, w2, gaps))
                .collect();
            assert_eq!(sv[1].y - (sv[0].y + sv[0].h), gaps);
            assert_eq!(sv[0].y, gaps);
            assert_eq!(sv[1].y + sv[1].h, 400 - gaps);
        }
    }

    #[test]
    fn layout_boxes_fit_inside_without_overlap() {
        let areas = [
            Rect::new(0, 0, 800, 600),
            Rect::new(10, 20, 1000, 800),
            Rect::new(-1920, 0, 1920, 1080),
        ];
        for area in areas {
            for count in 1..=8 {
                for gaps in [0, 1, 4, 5, 8, 32, 128, 256] {
                    for layout in Layout::ALL {
                        let boxes = layout_boxes(layout, count, area, gaps, 2, 0.55, 0.5);
                        assert_eq!(boxes.len(), count as usize, "{layout:?} count={count}");
                        for (i, b) in boxes.iter().enumerate() {
                            assert!(b.w >= 1 && b.h >= 1, "{layout:?} {i}: {b:?}");
                            assert!(
                                b.x >= area.x
                                    && b.y >= area.y
                                    && b.x + b.w <= area.x + area.w
                                    && b.y + b.h <= area.y + area.h,
                                "{layout:?} gaps={gaps} count={count} {i}: {b:?} outside {area:?}"
                            );
                        }
                        for i in 0..boxes.len() {
                            for j in (i + 1)..boxes.len() {
                                let a = boxes[i];
                                let b = boxes[j];
                                let overlap = a.x < b.x + b.w
                                    && b.x < a.x + a.w
                                    && a.y < b.y + b.h
                                    && b.y < a.y + a.h;
                                if layout == Layout::Monocle {
                                    continue;
                                }
                                assert!(
                                    !overlap,
                                    "{layout:?} gaps={gaps} count={count} overlap {a:?} / {b:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn layout_boxes_reduce_gaps_but_keep_exact_fit() {
        let area = Rect::new(0, 0, 800, 600);
        let boxes = layout_boxes(Layout::Master, 2, area, 256, 1, 0.55, 0.5);
        assert_eq!(boxes.len(), 2);
        let left_gap = boxes[0].x - area.x;
        assert!(left_gap > 0);
        assert_eq!(boxes[1].x + boxes[1].w, area.x + area.w - left_gap);
        assert_eq!(boxes[1].x - (boxes[0].x + boxes[0].w), left_gap);
        assert_eq!(boxes[0].y - area.y, left_gap);
        assert_eq!(boxes[1].y - area.y, left_gap);
        assert_eq!(area.y + area.h - (boxes[0].y + boxes[0].h), left_gap);
    }

    #[test]
    fn layout_boxes_never_skip_tiny_areas() {
        let area = Rect::new(5, 7, 30, 20);
        for layout in Layout::ALL {
            let boxes = layout_boxes(layout, 6, area, 256, 1, 0.55, 0.5);
            assert_eq!(boxes.len(), 6);
            for b in &boxes {
                assert!(b.w >= 1 && b.h >= 1);
                assert!(b.x >= area.x && b.y >= area.y);
                assert!(b.x + b.w <= area.x + area.w);
                assert!(b.y + b.h <= area.y + area.h);
            }
        }
    }

    #[test]
    fn layout_cycle_and_names() {
        assert_eq!(Layout::Master.next(), Layout::Dwindle);
        assert_eq!(Layout::Dwindle.next(), Layout::Grid);
        assert_eq!(Layout::Grid.next(), Layout::Monocle);
        assert_eq!(Layout::Monocle.next(), Layout::Master);
        for layout in Layout::ALL {
            assert_eq!(Layout::from_name(layout.name()), Some(layout));
        }
        assert_eq!(Layout::from_name("nope"), None);
    }
}
