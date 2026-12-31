//! Bounded pure-Rust TGA decoder for user-supplied resource-pack textures.
//!
//! Supports uncompressed and RLE true-color TGA images (24/32-bit, plus
//! 16-bit XRGB1555), uncompressed and RLE grayscale images (8/16-bit), the
//! top-left/bottom-left and left/right origin flags, and 1..8 alpha bits. No
//! `unsafe`, no C dependencies, and hard caps on input size and image
//! dimensions so malformed or hostile pack files fail with an
//! [`AssetError::Tga`] instead of panicking or allocating without bound.

use crate::{AssetError, Result};

/// Maximum accepted encoded TGA file size (`8 MiB`).
pub const MAX_TGA_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted texture width or height in pixels.
pub const MAX_TGA_DIMENSION: u32 = 2048;

/// Decoded TGA as tightly-packed row-major RGBA8 pixels in top-left origin order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TgaImage {
    /// Image width in pixels (`1..=MAX_TGA_DIMENSION`).
    pub width: u32,
    /// Image height in pixels (`1..=MAX_TGA_DIMENSION`).
    pub height: u32,
    /// Row-major `width * height * 4` RGBA8 bytes.
    pub rgba: Vec<u8>,
}

impl TgaImage {
    /// Returns the RGBA pixel at `(x, y)`, or `None` if out of bounds.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let px = self.rgba.get(offset..offset.checked_add(4)?)?;
        Some([px[0], px[1], px[2], px[3]])
    }
}

#[derive(Debug, Clone, Copy)]
enum PixelFormat {
    TrueColor16,
    TrueColor24,
    TrueColor32,
    Grayscale8,
    Grayscale16,
}

impl PixelFormat {
    fn from_header(image_type: u8, depth: u8) -> Result<Self> {
        match (image_type, depth) {
            (2 | 10, 16) => Ok(Self::TrueColor16),
            (2 | 10, 24) => Ok(Self::TrueColor24),
            (2 | 10, 32) => Ok(Self::TrueColor32),
            (3 | 11, 8) => Ok(Self::Grayscale8),
            (3 | 11, 16) => Ok(Self::Grayscale16),
            (2 | 10, _) => Err(tga_err(format!(
                "unsupported true-color pixel depth {depth}"
            ))),
            (3 | 11, _) => Err(tga_err(format!(
                "unsupported grayscale pixel depth {depth}"
            ))),
            _ => Err(tga_err(format!("unsupported TGA image type {image_type}"))),
        }
    }
}

/// Decodes a TGA byte slice into tightly-packed RGBA8 pixels.
///
/// # Errors
///
/// Returns [`AssetError::Tga`] if the input exceeds [`MAX_TGA_BYTES`], is
/// shorter than the 18-byte header, uses a colormapped image, an unsupported
/// image type or pixel depth, exceeds [`MAX_TGA_DIMENSION`], declares zero
/// width or height, or has truncated or overrunning pixel data. Optional
/// trailing bytes (such as a TGA 2.0 footer) are ignored.
pub fn decode_tga(bytes: &[u8]) -> Result<TgaImage> {
    if bytes.len() > MAX_TGA_BYTES {
        return Err(tga_err(format!(
            "input exceeds size cap ({MAX_TGA_BYTES} bytes)"
        )));
    }
    if bytes.len() < 18 {
        return Err(tga_err("truncated TGA header"));
    }

    let id_length = usize::from(bytes[0]);
    let color_map_type = bytes[1];
    let image_type = bytes[2];
    if color_map_type != 0 {
        return Err(tga_err("colormapped TGA is not supported"));
    }
    let width = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    let height = u32::from(u16::from_le_bytes([bytes[14], bytes[15]]));
    let pixel_depth = bytes[16];
    let descriptor = bytes[17];
    if width == 0 || height == 0 {
        return Err(tga_err("TGA dimensions must be non-zero"));
    }
    if width > MAX_TGA_DIMENSION || height > MAX_TGA_DIMENSION {
        return Err(tga_err(format!(
            "TGA dimensions {width}x{height} exceed cap ({MAX_TGA_DIMENSION})"
        )));
    }
    if !matches!(image_type, 2 | 3 | 10 | 11) {
        if matches!(image_type, 1 | 9) {
            return Err(tga_err("colormapped TGA is not supported"));
        }
        return Err(tga_err(format!("unsupported TGA image type {image_type}")));
    }
    let format = PixelFormat::from_header(image_type, pixel_depth)?;
    let rle = matches!(image_type, 10 | 11);
    let alpha_bits = descriptor & 0x0F;
    let flip_horizontal = descriptor & 0x10 != 0;
    let flip_vertical = descriptor & 0x20 == 0;

    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .ok_or_else(|| tga_err("TGA pixel count overflow"))?;
    let output_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| tga_err("TGA output size overflow"))?;
    let mut rgba = vec![0u8; output_len];

    let mut pos = 18usize
        .checked_add(id_length)
        .ok_or_else(|| tga_err("TGA ID field length overflow"))?;
    if pos > bytes.len() {
        return Err(tga_err("truncated TGA ID field"));
    }

    let width_usize = usize::try_from(width).map_err(|_| tga_err("TGA width overflow"))?;
    let height_usize = usize::try_from(height).map_err(|_| tga_err("TGA height overflow"))?;
    let mut decoded = 0usize;
    let mut store = |index: usize, pixel: [u8; 4]| {
        let sx = index % width_usize;
        let sy = index / width_usize;
        let dx = if flip_horizontal {
            width_usize - 1 - sx
        } else {
            sx
        };
        let dy = if flip_vertical {
            height_usize - 1 - sy
        } else {
            sy
        };
        let offset = (dy * width_usize + dx) * 4;
        rgba[offset..offset + 4].copy_from_slice(&pixel);
    };

    if rle {
        while decoded < pixel_count {
            let packet = read_bytes(bytes, &mut pos, 1)?[0];
            let count = usize::from(packet & 0x7F) + 1;
            let end = decoded
                .checked_add(count)
                .ok_or_else(|| tga_err("TGA RLE pixel count overflow"))?;
            if end > pixel_count {
                return Err(tga_err("TGA RLE packet overruns image"));
            }
            if packet & 0x80 != 0 {
                let pixel = read_pixel(bytes, &mut pos, format, alpha_bits)?;
                for index in decoded..end {
                    store(index, pixel);
                }
            } else {
                for index in decoded..end {
                    let pixel = read_pixel(bytes, &mut pos, format, alpha_bits)?;
                    store(index, pixel);
                }
            }
            decoded = end;
        }
    } else {
        for index in 0..pixel_count {
            let pixel = read_pixel(bytes, &mut pos, format, alpha_bits)?;
            store(index, pixel);
        }
    }

    Ok(TgaImage {
        width,
        height,
        rgba,
    })
}

fn read_bytes<'a>(bytes: &'a [u8], pos: &mut usize, count: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(count)
        .ok_or_else(|| tga_err("TGA offset overflow"))?;
    if end > bytes.len() {
        return Err(tga_err("truncated TGA pixel data"));
    }
    let slice = &bytes[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_pixel(
    bytes: &[u8],
    pos: &mut usize,
    format: PixelFormat,
    alpha_bits: u8,
) -> Result<[u8; 4]> {
    match format {
        PixelFormat::TrueColor16 => {
            let raw = read_bytes(bytes, pos, 2)?;
            let value = u16::from_le_bytes([raw[0], raw[1]]);
            let b5 = (value & 0x1F) as u8;
            let g5 = ((value >> 5) & 0x1F) as u8;
            let r5 = ((value >> 10) & 0x1F) as u8;
            let alpha = if alpha_bits > 0 {
                if value & 0x8000 != 0 { 255 } else { 0 }
            } else {
                255
            };
            Ok([
                (r5 << 3) | (r5 >> 2),
                (g5 << 3) | (g5 >> 2),
                (b5 << 3) | (b5 >> 2),
                alpha,
            ])
        }
        PixelFormat::TrueColor24 => {
            let raw = read_bytes(bytes, pos, 3)?;
            Ok([raw[2], raw[1], raw[0], 255])
        }
        PixelFormat::TrueColor32 => {
            let raw = read_bytes(bytes, pos, 4)?;
            let alpha = if alpha_bits > 0 { raw[3] } else { 255 };
            Ok([raw[2], raw[1], raw[0], alpha])
        }
        PixelFormat::Grayscale8 => {
            let raw = read_bytes(bytes, pos, 1)?;
            let gray = raw[0];
            Ok([gray, gray, gray, 255])
        }
        PixelFormat::Grayscale16 => {
            let raw = read_bytes(bytes, pos, 2)?;
            let gray = raw[0];
            let alpha = if alpha_bits > 0 { raw[1] } else { 255 };
            Ok([gray, gray, gray, alpha])
        }
    }
}

fn tga_err(msg: impl Into<String>) -> AssetError {
    AssetError::Tga(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(
        width: u16,
        height: u16,
        image_type: u8,
        depth: u8,
        descriptor: u8,
        id_len: u8,
    ) -> Vec<u8> {
        let mut out = vec![0u8; 18];
        out[0] = id_len;
        out[1] = 0;
        out[2] = image_type;
        out[12..14].copy_from_slice(&width.to_le_bytes());
        out[14..16].copy_from_slice(&height.to_le_bytes());
        out[16] = depth;
        out[17] = descriptor;
        out
    }

    fn bgra(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
        [b, g, r, a]
    }

    fn push_pixels(out: &mut Vec<u8>, pixels: &[[u8; 4]]) {
        for pixel in pixels {
            out.extend_from_slice(pixel);
        }
    }

    #[test]
    fn decodes_uncompressed_true_color_top_left() {
        let mut bytes = header(2, 2, 2, 32, 0x28, 0);
        let pixels = [
            bgra(10, 20, 30, 255),
            bgra(40, 50, 60, 128),
            bgra(70, 80, 90, 200),
            bgra(100, 110, 120, 0),
        ];
        push_pixels(&mut bytes, &pixels);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.width, 2);
        assert_eq!(image.height, 2);
        assert_eq!(
            image.rgba,
            vec![
                10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 200, 100, 110, 120, 0
            ]
        );
        assert_eq!(image.pixel(1, 0), Some([40, 50, 60, 128]));
        assert_eq!(image.pixel(2, 0), None);
    }

    #[test]
    fn decodes_uncompressed_24_bit_and_ignores_alpha_when_zero_bits() {
        let mut bytes = header(2, 1, 2, 24, 0x20, 0);
        bytes.extend_from_slice(&[30, 20, 10, 60, 50, 40]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        let mut opaque = header(1, 1, 2, 32, 0x20, 0);
        opaque.extend_from_slice(&[1, 2, 3, 7]);
        let image = decode_tga(&opaque).unwrap();
        assert_eq!(image.rgba, vec![3, 2, 1, 255]);
    }

    #[test]
    fn applies_bottom_left_and_horizontal_origin_flips() {
        let mut bytes = header(2, 2, 2, 24, 0x00, 0);
        let row0 = [[0, 0, 1], [0, 0, 2]];
        let row1 = [[0, 0, 3], [0, 0, 4]];
        bytes.extend_from_slice(&row0[0]);
        bytes.extend_from_slice(&row0[1]);
        bytes.extend_from_slice(&row1[0]);
        bytes.extend_from_slice(&row1[1]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(
            image.rgba,
            vec![3, 0, 0, 255, 4, 0, 0, 255, 1, 0, 0, 255, 2, 0, 0, 255]
        );

        let mut bytes = header(2, 2, 2, 24, 0x10, 0);
        bytes.extend_from_slice(&[0, 0, 1]);
        bytes.extend_from_slice(&[0, 0, 2]);
        bytes.extend_from_slice(&[0, 0, 3]);
        bytes.extend_from_slice(&[0, 0, 4]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(
            image.rgba,
            vec![4, 0, 0, 255, 3, 0, 0, 255, 2, 0, 0, 255, 1, 0, 0, 255]
        );

        let mut bytes = header(2, 1, 2, 24, 0x30, 0);
        bytes.extend_from_slice(&[0, 0, 1]);
        bytes.extend_from_slice(&[0, 0, 2]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![2, 0, 0, 255, 1, 0, 0, 255]);
    }

    #[test]
    fn decodes_rle_true_color_packets() {
        let mut bytes = header(4, 1, 10, 32, 0x28, 0);
        // Raw packet of two pixels.
        bytes.push(0x01);
        push_pixels(&mut bytes, &[bgra(1, 2, 3, 255), bgra(4, 5, 6, 128)]);
        // RLE packet repeating one pixel twice.
        bytes.push(0x81);
        push_pixels(&mut bytes, &[bgra(7, 8, 9, 64)]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(
            image.rgba,
            vec![1, 2, 3, 255, 4, 5, 6, 128, 7, 8, 9, 64, 7, 8, 9, 64]
        );
    }

    #[test]
    fn decodes_grayscale_and_16_bit_variants() {
        let mut bytes = header(2, 1, 3, 8, 0x20, 0);
        bytes.extend_from_slice(&[5, 250]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![5, 5, 5, 255, 250, 250, 250, 255]);

        let mut bytes = header(1, 1, 3, 16, 0x28, 0);
        bytes.extend_from_slice(&[77, 33]);
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![77, 77, 77, 33]);

        let mut bytes = header(1, 1, 2, 16, 0x20, 0);
        bytes.extend_from_slice(&0x7FFF_u16.to_le_bytes());
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![255, 255, 255, 255]);
    }

    #[test]
    fn skips_id_field_and_accepts_trailing_footer() {
        let mut bytes = header(1, 1, 2, 24, 0x20, 3);
        bytes.extend_from_slice(b"ID!");
        bytes.extend_from_slice(&[9, 8, 7]);
        bytes.extend_from_slice(b"TRUEVISION-XFILE. ");
        let image = decode_tga(&bytes).unwrap();
        assert_eq!(image.rgba, vec![7, 8, 9, 255]);
    }

    #[test]
    fn rejects_malformed_and_unsupported_tgas() {
        assert!(decode_tga(&[]).is_err());
        assert!(decode_tga(&header(1, 1, 2, 24, 0x20, 0)).is_err());

        let mut colormapped = header(1, 1, 1, 8, 0x20, 0);
        colormapped.push(0);
        assert!(decode_tga(&colormapped).is_err());

        let mut cmap_type = header(1, 1, 2, 24, 0x20, 0);
        cmap_type[1] = 1;
        cmap_type.extend_from_slice(&[1, 2, 3]);
        assert!(decode_tga(&cmap_type).is_err());

        let mut bad_type = header(1, 1, 4, 24, 0x20, 0);
        bad_type.extend_from_slice(&[1, 2, 3]);
        assert!(decode_tga(&bad_type).is_err());

        let bad_depth = header(1, 1, 2, 8, 0x20, 0);
        assert!(decode_tga(&bad_depth).is_err());

        let zero_width = header(0, 1, 2, 24, 0x20, 0);
        assert!(decode_tga(&zero_width).is_err());

        let oversized = header(MAX_TGA_DIMENSION as u16 + 1, 1, 2, 24, 0x20, 0);
        assert!(decode_tga(&oversized).is_err());

        let mut truncated = header(2, 1, 2, 24, 0x20, 0);
        truncated.extend_from_slice(&[1, 2, 3]);
        assert!(decode_tga(&truncated).is_err());

        let id_past_end = header(1, 1, 2, 24, 0x20, 200);
        assert!(decode_tga(&id_past_end).is_err());

        let mut rle_truncated = header(2, 1, 10, 24, 0x20, 0);
        rle_truncated.push(0x01);
        rle_truncated.extend_from_slice(&[1, 2, 3]);
        assert!(decode_tga(&rle_truncated).is_err());

        let mut rle_overrun = header(2, 1, 10, 24, 0x20, 0);
        rle_overrun.push(0x82);
        rle_overrun.extend_from_slice(&[1, 2, 3]);
        assert!(decode_tga(&rle_overrun).is_err());

        let mut oversized_input = vec![0u8; MAX_TGA_BYTES + 1];
        oversized_input[..18].copy_from_slice(&header(1, 1, 2, 24, 0x20, 0));
        assert!(decode_tga(&oversized_input).is_err());
    }

    #[test]
    fn pixel_lookup_handles_huge_declared_dimensions_without_overflow() {
        let image = TgaImage {
            width: u32::MAX,
            height: 2,
            rgba: Vec::new(),
        };
        assert_eq!(image.pixel(0, 0), None);
        assert_eq!(image.pixel(1, 1), None);
    }
}
