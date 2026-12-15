//! PNG/JPEG image decoding for wallpapers and other static assets.
//!
//! Uses the pure-Rust `image` crate and keeps the original safety limits:
//! sniff by magic bytes, refuse empty or oversized files (> 64 MiB), and
//! always return 8-bit RGBA pixels.

use std::fs;
use std::path::Path;

pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("empty image path")]
    EmptyPath,
    #[error("cannot open {0}")]
    CannotOpen(String),
    #[error("suspicious size for {0}")]
    SuspiciousSize(String),
    #[error("cannot read {0}")]
    CannotRead(String),
    #[error("unsupported image format: {0}")]
    UnsupportedFormat(String),
    #[error("image decode failed: {0}")]
    Decode(String),
    #[error("image too large: {0}x{1}")]
    TooLarge(u32, u32),
}

/// Decoded image as tightly packed RGBA8 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: i32,
    pub height: i32,
    /// `width * height * 4` bytes, RGBA order.
    pub rgba: Vec<u8>,
}

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Decode a PNG or JPEG file into RGBA8.
pub fn decode_image(path: impl AsRef<Path>) -> Result<DecodedImage, ImageError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    if path.as_os_str().is_empty() {
        return Err(ImageError::EmptyPath);
    }
    let meta = fs::metadata(path).map_err(|_| ImageError::CannotOpen(display.clone()))?;
    let size = meta.len();
    if size == 0 || size > MAX_IMAGE_BYTES {
        return Err(ImageError::SuspiciousSize(display));
    }
    let data = fs::read(path).map_err(|_| ImageError::CannotRead(display.clone()))?;
    if data.len() as u64 != size {
        return Err(ImageError::CannotRead(display));
    }

    let format = if data.len() > 8 && data[..8] == PNG_MAGIC {
        image::ImageFormat::Png
    } else if data.len() > 2 && data[0] == 0xFF && data[1] == 0xD8 {
        image::ImageFormat::Jpeg
    } else {
        return Err(ImageError::UnsupportedFormat(path.display().to_string()));
    };

    let dynamic = image::load_from_memory_with_format(&data, format)
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    let rgba_image = dynamic.to_rgba8();
    let width = rgba_image.width();
    let height = rgba_image.height();
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(ImageError::TooLarge(width, height))?;
    let rgba = rgba_image.into_raw();
    if rgba.len() != expected {
        return Err(ImageError::Decode("unexpected buffer size".into()));
    }
    let width_i32 = i32::try_from(width).map_err(|_| ImageError::TooLarge(width, height))?;
    let height_i32 = i32::try_from(height).map_err(|_| ImageError::TooLarge(width, height))?;
    Ok(DecodedImage {
        width: width_i32,
        height: height_i32,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    use std::io::Cursor;

    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "aquawm-rs-image-{}-{}-{}",
            name,
            std::process::id(),
            bytes.len()
        ));
        fs::write(&path, bytes).unwrap();
        path
    }

    fn encode(format: image::ImageFormat) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_fn(8, 6, |x, y| Rgb([(x * 30) as u8, (y * 40) as u8, 90]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, format)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn decodes_png_and_jpeg_to_opaque_rgba() {
        for (name, format) in [
            ("png", image::ImageFormat::Png),
            ("jpeg", image::ImageFormat::Jpeg),
        ] {
            let bytes = encode(format);
            let path = write_temp(name, &bytes);
            let img = decode_image(&path).unwrap();
            assert_eq!((img.width, img.height), (8, 6));
            assert_eq!(img.rgba.len(), 8 * 6 * 4);
            assert!(img.rgba.chunks_exact(4).all(|px| px[3] == 0xFF));
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn missing_empty_and_garbage_fail_cleanly() {
        let err = decode_image("/nonexistent-aquawm-wallpaper.jpg").unwrap_err();
        assert!(matches!(err, ImageError::CannotOpen(_)));
        let err = decode_image("").unwrap_err();
        assert!(matches!(err, ImageError::EmptyPath));
        let path = write_temp("garbage", b"not an image at all");
        let err = decode_image(&path).unwrap_err();
        assert!(matches!(err, ImageError::UnsupportedFormat(_)));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn oversized_file_is_rejected_without_reading() {
        let path =
            std::env::temp_dir().join(format!("aquawm-rs-image-oversize-{}", std::process::id()));
        let f = fs::File::create(&path).unwrap();
        f.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        drop(f);
        let err = decode_image(&path).unwrap_err();
        assert!(matches!(err, ImageError::SuspiciousSize(_)));
        let _ = fs::remove_file(path);
    }
}
