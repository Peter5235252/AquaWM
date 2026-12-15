//! Warning-bar rasterization using pure-Rust font discovery and rasterizing
//! (`fontdb` + `fontdue`), replacing FreeType + Fontconfig.

use crate::warnbar::{WARN_BAR_HEIGHT, warn_text_x};

const FONT_PX: f32 = 13.0;
const AMBER_RGBA: [u8; 4] = [0xFF, 0xA8, 0x00, 0xFF];

/// Rasterized warning-bar image in RGBA8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnBarImage {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

fn find_monospace_face() -> Option<fontdue::Font> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let query = fontdb::Query {
        families: &[fontdb::Family::Monospace],
        weight: fontdb::Weight::NORMAL,
        stretch: fontdb::Stretch::Normal,
        style: fontdb::Style::Normal,
    };
    let id = db.query(&query).or_else(|| {
        db.query(&fontdb::Query {
            families: &[fontdb::Family::SansSerif],
            ..query
        })
    })?;
    db.with_face_data(id, |data, face_index| {
        fontdue::Font::from_bytes(
            data,
            fontdue::FontSettings {
                collection_index: face_index,
                ..fontdue::FontSettings::default()
            },
        )
        .ok()
    })
    .flatten()
}

/// Rasterize the warning message centered into an `ow` x `WARN_BAR_HEIGHT`
/// RGBA image: amber background, black anti-aliased text. Falls back to a
/// solid amber strip when no font can be loaded.
pub fn render_warnbar_pixels(ow: i32, message: &str) -> Option<WarnBarImage> {
    if ow <= 0 {
        return None;
    }
    let height = WARN_BAR_HEIGHT;
    let stride = (ow as usize).checked_mul(4)?;
    let total = stride.checked_mul(height as usize)?;
    let mut px = vec![0u8; total];
    for chunk in px.chunks_exact_mut(4) {
        chunk.copy_from_slice(&AMBER_RGBA);
    }

    let Some(font) = find_monospace_face() else {
        return Some(WarnBarImage {
            width: ow,
            height,
            rgba: px,
        });
    };

    let Some(line) = font.horizontal_line_metrics(FONT_PX) else {
        return Some(WarnBarImage {
            width: ow,
            height,
            rgba: px,
        });
    };
    let descent = line.descent.abs();
    let baseline = ((height as f32 + line.ascent - descent) / 2.0) as i32;

    // Measure first so the text centers.
    let mut text_w = 0i32;
    for ch in message.chars() {
        let m = font.metrics(ch, FONT_PX);
        text_w += m.advance_width.round() as i32;
    }
    let mut pen_x = warn_text_x(ow, text_w);

    for ch in message.chars() {
        let (metrics, bitmap) = font.rasterize(ch, FONT_PX);
        if metrics.width == 0 || metrics.height == 0 {
            pen_x += (FONT_PX as i32) / 2;
            continue;
        }
        let gx = pen_x + metrics.xmin;
        let gy = baseline - (metrics.ymin + metrics.height as i32);
        for row in 0..metrics.height {
            let y = gy + row as i32;
            if y < 0 || y >= height {
                continue;
            }
            let dst_row = y as usize * stride;
            for col in 0..metrics.width {
                let x = gx + col as i32;
                if x < 0 || x >= ow {
                    continue;
                }
                let a = bitmap[row * metrics.width + col] as u32;
                let p = dst_row + x as usize * 4;
                for channel in 0..3 {
                    px[p + channel] = ((px[p + channel] as u32 * (255 - a)) / 255) as u8;
                }
            }
        }
        pen_x += metrics.advance_width.round() as i32;
    }

    Some(WarnBarImage {
        width: ow,
        height,
        rgba: px,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_positive_width() {
        assert!(render_warnbar_pixels(0, "x").is_none());
        assert!(render_warnbar_pixels(-5, "x").is_none());
    }

    #[test]
    fn renders_amber_strip_with_right_dimensions() {
        let img = render_warnbar_pixels(320, "AquaWM defaults").unwrap();
        assert_eq!(img.width, 320);
        assert_eq!(img.height, WARN_BAR_HEIGHT);
        assert_eq!(img.rgba.len(), 320 * 26 * 4);
        // Corners stay pure opaque amber.
        assert_eq!(&img.rgba[0..4], &AMBER_RGBA);
        let last = img.rgba.len() - 4;
        assert_eq!(&img.rgba[last..], &AMBER_RGBA);
    }
}
