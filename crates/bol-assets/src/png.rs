//! Pure-Rust PNG (`ISO/IEC 15948`) decoding for resource-pack terrain tiles
//! (`IMPL-017`), plus a minimal RGBA8 encoder used to synthesize test packs.
//!
//! Decoder scope (documented contract, enforced by unit tests):
//!
//! - validates the 8-byte signature, every chunk's length bounds, and the
//!   CRC-32 of every chunk (`type || data`);
//! - requires exactly one leading `IHDR`, `PLTE`/`tRNS` before `IDAT`,
//!   consecutive `IDAT` chunks, and a final `IEND`;
//! - supports bit depth `8`, color types `0` (gray), `2` (RGB), `3` (indexed
//!   with optional `tRNS` alpha), `4` (gray+alpha), and `6` (RGBA),
//!   non-interlaced, compression/filter method `0`, row filters `0..=4`;
//! - inflates the concatenated `IDAT` stream with `flate2`'s pure-Rust zlib
//!   backend and converts every pixel to tightly packed RGBA8;
//! - enforces input (`MAX_PNG_INPUT_BYTES`), dimension
//!   (`MAX_PNG_DIMENSION`), and decompressed-size caps;
//! - returns descriptive [`AssetError::Png`] errors and never panics on
//!   malformed input.

use flate2::read::ZlibDecoder;
use std::io::{Read, Write};

use crate::{AssetError, Result};

/// Maximum accepted PNG file size in bytes (`16 MiB`).
pub const MAX_PNG_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum accepted PNG width or height in pixels (`2048`).
pub const MAX_PNG_DIMENSION: u32 = 2048;

/// Maximum accepted decompressed scanline buffer size (`64 MiB`).
const MAX_PNG_RAW_BYTES: usize = 64 * 1024 * 1024;

/// PNG file signature (`\x89PNG\r\n\x1a\n`).
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// A decoded PNG image converted to tightly packed row-major RGBA8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngImage {
    /// Image width in pixels (non-zero, capped by [`MAX_PNG_DIMENSION`]).
    pub width: u32,
    /// Image height in pixels (non-zero, capped by [`MAX_PNG_DIMENSION`]).
    pub height: u32,
    /// Row-major RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

/// PNG color types supported by the decoder (bit depth `8` only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorKind {
    /// Grayscale (color type `0`).
    Gray,
    /// Truecolor RGB (color type `2`).
    Rgb,
    /// Indexed palette (color type `3`).
    Indexed,
    /// Grayscale + alpha (color type `4`).
    GrayAlpha,
    /// Truecolor RGBA (color type `6`).
    Rgba,
}

impl ColorKind {
    /// Maps an IHDR color-type code to the supported kind.
    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Gray),
            2 => Some(Self::Rgb),
            3 => Some(Self::Indexed),
            4 => Some(Self::GrayAlpha),
            6 => Some(Self::Rgba),
            _ => None,
        }
    }

    /// Bytes per source pixel at bit depth `8`.
    fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray | Self::Indexed => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }
}

/// CRC-32 (IEEE 802.3, reflected polynomial `0xEDB88320`) as required for
/// every PNG chunk.
fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// CRC-32 over two consecutive slices (chunk type then chunk data).
fn crc32_two(a: &[u8], b: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for byte in a.iter().chain(b.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Decodes a PNG byte stream into a tightly packed RGBA8 [`PngImage`].
///
/// # Errors
///
/// Returns [`AssetError::Png`] for bad signatures, truncated/misordered
/// chunks, CRC mismatches, unsupported bit depth/interlace/color types,
/// filter or palette-index errors, inflate failures, and size-cap
/// violations. Input bytes are never trusted unconditionally.
pub fn decode_png(bytes: &[u8]) -> Result<PngImage> {
    if bytes.len() > MAX_PNG_INPUT_BYTES {
        return Err(AssetError::Png(format!(
            "PNG input of {} bytes exceeds the {} byte cap",
            bytes.len(),
            MAX_PNG_INPUT_BYTES
        )));
    }
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err(AssetError::Png("bad PNG signature".into()));
    }

    let mut rest = &bytes[8..];
    let mut header: Option<(u32, u32, ColorKind)> = None;
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut transparency: Option<Vec<u8>> = None;
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_idat = false;
    let mut prev_was_idat = false;

    while !rest.is_empty() {
        if rest.len() < 12 {
            return Err(AssetError::Png("truncated chunk header".into()));
        }
        let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if length > MAX_PNG_INPUT_BYTES || rest.len() - 12 < length {
            return Err(AssetError::Png(format!(
                "chunk length {length} exceeds remaining input"
            )));
        }
        let chunk_type = [rest[4], rest[5], rest[6], rest[7]];
        let data = &rest[8..8 + length];
        let stored_crc = u32::from_be_bytes([
            rest[8 + length],
            rest[9 + length],
            rest[10 + length],
            rest[11 + length],
        ]);
        if crc32(&rest[4..8 + length]) != stored_crc {
            return Err(AssetError::Png(format!(
                "chunk {} CRC mismatch",
                String::from_utf8_lossy(&chunk_type)
            )));
        }
        rest = &rest[12 + length..];

        match &chunk_type {
            b"IHDR" => {
                if header.is_some() {
                    return Err(AssetError::Png("duplicate IHDR chunk".into()));
                }
                header = Some(parse_ihdr(data)?);
            }
            b"PLTE" => {
                if header.is_none() {
                    return Err(AssetError::Png("PLTE chunk before IHDR".into()));
                }
                if seen_idat {
                    return Err(AssetError::Png("PLTE chunk after IDAT".into()));
                }
                if length % 3 != 0 || length / 3 > 256 {
                    return Err(AssetError::Png(
                        "PLTE chunk must hold 1..=256 RGB triplets".into(),
                    ));
                }
                palette = Some(data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect());
            }
            b"tRNS" => {
                if seen_idat {
                    return Err(AssetError::Png("tRNS chunk after IDAT".into()));
                }
                if let Some(palette) = &palette {
                    if length > palette.len() {
                        return Err(AssetError::Png(
                            "tRNS chunk longer than the palette".into(),
                        ));
                    }
                }
                // Only meaningful for indexed tiles; stored and validated,
                // ignored for other color types (their 16-bit transparency
                // forms are not needed for 16x16 terrain tiles).
                transparency = Some(data.to_vec());
            }
            b"IDAT" => {
                if header.is_none() {
                    return Err(AssetError::Png("IDAT chunk before IHDR".into()));
                }
                if seen_idat && !prev_was_idat {
                    return Err(AssetError::Png("IDAT chunks must be consecutive".into()));
                }
                seen_idat = true;
                prev_was_idat = true;
                if idat.len() + length > MAX_PNG_RAW_BYTES {
                    return Err(AssetError::Png("IDAT stream exceeds size cap".into()));
                }
                idat.extend_from_slice(data);
                continue;
            }
            b"IEND" => {
                if !data.is_empty() {
                    return Err(AssetError::Png("IEND chunk carries data".into()));
                }
                break;
            }
            _ => {}
        }
        prev_was_idat = chunk_type == *b"IDAT";
    }

    let Some((width, height, kind)) = header else {
        return Err(AssetError::Png("missing IHDR chunk".into()));
    };
    if !seen_idat {
        return Err(AssetError::Png("missing IDAT chunk".into()));
    }

    let stride = 1 + width as usize * kind.bytes_per_pixel();
    let expected_raw = stride * height as usize;
    if expected_raw > MAX_PNG_RAW_BYTES {
        return Err(AssetError::Png(
            "decompressed scanline buffer exceeds size cap".into(),
        ));
    }

    let mut raw = Vec::new();
    ZlibDecoder::new(idat.as_slice())
        .take((MAX_PNG_RAW_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| AssetError::Png(format!("zlib inflate failed: {e}")))?;
    if raw.len() != expected_raw {
        return Err(AssetError::Png(format!(
            "decompressed size {} does not match expected {expected_raw}",
            raw.len()
        )));
    }

    unfilter(&mut raw, width, height, kind.bytes_per_pixel())?;
    expand_to_rgba(
        &raw,
        width,
        height,
        kind,
        palette.as_deref(),
        transparency.as_deref(),
    )
}

/// Validates and parses the 13-byte IHDR payload.
fn parse_ihdr(data: &[u8]) -> Result<(u32, u32, ColorKind)> {
    if data.len() != 13 {
        return Err(AssetError::Png(format!(
            "IHDR must be 13 bytes, got {}",
            data.len()
        )));
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if width == 0 || height == 0 {
        return Err(AssetError::Png("zero image dimension".into()));
    }
    if width > MAX_PNG_DIMENSION || height > MAX_PNG_DIMENSION {
        return Err(AssetError::Png(format!(
            "{width}x{height} exceeds the {MAX_PNG_DIMENSION} pixel dimension cap"
        )));
    }
    if data[8] != 8 {
        return Err(AssetError::Png(format!(
            "unsupported bit depth {} (only 8 is supported)",
            data[8]
        )));
    }
    let Some(kind) = ColorKind::from_code(data[9]) else {
        return Err(AssetError::Png(format!("unsupported color type {}", data[9])));
    };
    if data[10] != 0 {
        return Err(AssetError::Png(format!(
            "unsupported compression method {}",
            data[10]
        )));
    }
    if data[11] != 0 {
        return Err(AssetError::Png(format!(
            "unsupported filter method {}",
            data[11]
        )));
    }
    if data[12] != 0 {
        return Err(AssetError::Png("interlaced PNGs are not supported".into()));
    }
    Ok((width, height, kind))
}

/// Undoes PNG row filters `0..=4` (None/Sub/Up/Average/Paeth) in place.
///
/// `raw` is `height` consecutive rows of `[filter byte, scanline...]`.
fn unfilter(raw: &mut [u8], width: u32, height: u32, bpp: usize) -> Result<()> {
    let stride = 1 + width as usize * bpp;
    for row in 0..height as usize {
        let start = row * stride;
        let filter = raw[start];
        let line_start = start + 1;
        match filter {
            0 => {}
            1 => {
                for x in bpp..stride - 1 {
                    let left = raw[line_start + x - bpp];
                    raw[line_start + x] = raw[line_start + x].wrapping_add(left);
                }
            }
            2 => {
                if row > 0 {
                    for x in 0..stride - 1 {
                        let up = raw[start - stride + 1 + x];
                        raw[line_start + x] = raw[line_start + x].wrapping_add(up);
                    }
                }
            }
            3 => {
                for x in 0..stride - 1 {
                    let left = if x >= bpp { raw[line_start + x - bpp] } else { 0 };
                    let up = if row > 0 { raw[start - stride + 1 + x] } else { 0 };
                    let average = (u16::from(left) + u16::from(up)) / 2;
                    raw[line_start + x] = raw[line_start + x].wrapping_add(average as u8);
                }
            }
            4 => {
                for x in 0..stride - 1 {
                    let a = if x >= bpp { raw[line_start + x - bpp] } else { 0 };
                    let b = if row > 0 { raw[start - stride + 1 + x] } else { 0 };
                    let c = if row > 0 && x >= bpp {
                        raw[start - stride + 1 + x - bpp]
                    } else {
                        0
                    };
                    raw[line_start + x] = raw[line_start + x].wrapping_add(paeth(a, b, c));
                }
            }
            other => {
                return Err(AssetError::Png(format!(
                    "invalid row filter {other} in row {row}"
                )));
            }
        }
    }
    Ok(())
}

/// PNG Paeth predictor (spec section 6.3).
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Expands unfiltered scanlines (any supported color type) to RGBA8.
fn expand_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    kind: ColorKind,
    palette: Option<&[[u8; 3]]>,
    transparency: Option<&[u8]>,
) -> Result<PngImage> {
    let bpp = kind.bytes_per_pixel();
    let stride = 1 + width as usize * bpp;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..height as usize {
        let line = &raw[row * stride + 1..(row + 1) * stride];
        for pixel in line.chunks_exact(bpp) {
            match kind {
                ColorKind::Gray => {
                    let g = pixel[0];
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                ColorKind::Rgb => {
                    rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
                }
                ColorKind::Indexed => {
                    let Some(palette) = palette else {
                        return Err(AssetError::Png(
                            "indexed color type requires a PLTE chunk".into(),
                        ));
                    };
                    let index = usize::from(pixel[0]);
                    let Some(entry) = palette.get(index) else {
                        return Err(AssetError::Png(format!(
                            "palette index {index} out of range"
                        )));
                    };
                    let alpha = transparency
                        .and_then(|t| t.get(index))
                        .copied()
                        .unwrap_or(255);
                    rgba.extend_from_slice(&[entry[0], entry[1], entry[2], alpha]);
                }
                ColorKind::GrayAlpha => {
                    let g = pixel[0];
                    rgba.extend_from_slice(&[g, g, g, pixel[1]]);
                }
                ColorKind::Rgba => {
                    rgba.extend_from_slice(pixel);
                }
            }
        }
    }
    Ok(PngImage {
        width,
        height,
        rgba,
    })
}

/// Encodes tightly packed row-major RGBA8 pixels into a minimal valid PNG
/// (color type `6`, bit depth `8`, filter `0`, zlib stream via `flate2`).
///
/// This is the clean-room inverse of [`decode_png`]; tests use it to
/// synthesize resource-pack textures without bundling any assets.
///
/// # Errors
///
/// Returns [`AssetError::Png`] when `rgba` does not hold exactly
/// `width * height * 4` bytes or the dimensions are zero.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(AssetError::Png("zero image dimension".into()));
    }
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(AssetError::Png(format!(
            "RGBA payload of {} bytes does not match {}x{} (expected {expected})",
            rgba.len(),
            width,
            height
        )));
    }

    let mut out = Vec::with_capacity(expected / 2 + 64);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut out, b"IHDR", &ihdr);

    let stride = width as usize * 4;
    let mut filtered = Vec::with_capacity(height as usize * (stride + 1));
    for row in 0..height as usize {
        filtered.push(0); // filter type None
        filtered.extend_from_slice(&rgba[row * stride..(row + 1) * stride]);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&filtered)
        .map_err(|e| AssetError::Png(format!("zlib deflate failed: {e}")))?;
    let idat = encoder
        .finish()
        .map_err(|e| AssetError::Png(format!("zlib finish failed: {e}")))?;
    write_chunk(&mut out, b"IDAT", &idat);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Appends one PNG chunk (`length || type || data || crc32(type || data)`).
fn write_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_two(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: [u8; 4] = [0, 128, 255, 255];

    fn assert_solid(image: &PngImage, width: u32, height: u32, expected: [u8; 4]) {
        assert_eq!(image.width, width);
        assert_eq!(image.height, height);
        assert_eq!(image.rgba.len(), (width * height * 4) as usize);
        for pixel in image.rgba.chunks_exact(4) {
            assert_eq!(pixel, expected);
        }
    }

    #[test]
    fn round_trip_rgba() {
        let encoded = encode_rgba_png(16, 16, &BLUE.repeat(256)).expect("valid encode");
        let decoded = decode_png(&encoded).expect("valid decode");
        assert_solid(&decoded, 16, 16, BLUE);
    }

    #[test]
    fn encode_rejects_bad_payloads() {
        assert!(encode_rgba_png(0, 16, &BLUE.repeat(256)).is_err());
        assert!(encode_rgba_png(16, 16, &[0; 15]).is_err());
    }

    #[test]
    fn decodes_gray_rgb_grayalpha_color_types() {
        // IHDR color types 0 (gray), 2 (RGB), and 4 (gray+alpha) built through
        // the shared chunk writer with hand-made filter-0 scanlines.
        let cases = [
            (0u8, 1usize, [77u8, 77, 77, 255]),
            (2, 3, [200, 10, 30, 255]),
            (4, 2, [50, 50, 50, 128]),
        ];
        for (color_type, bpp, expected) in cases {
            let mut raw = Vec::new();
            for _ in 0..2 {
                raw.push(0); // filter None
                for _ in 0..16 {
                    raw.extend_from_slice(&expected[..bpp]);
                }
            }
            let png = hand_png(16, 2, color_type, raw, None, None);
            let decoded = decode_png(&png).expect("hand-built PNG decodes");
            assert_solid(&decoded, 16, 2, expected);
        }
    }

    #[test]
    fn decodes_indexed_with_optional_transparency() {
        let palette = vec![[250u8, 20, 20], [20, 20, 250]];
        let mut raw = Vec::new();
        raw.push(0);
        raw.extend(std::iter::repeat_n(0u8, 16));
        raw.push(0);
        raw.extend(std::iter::repeat_n(1u8, 16));

        let opaque = decode_png(&hand_png(16, 2, 3, raw.clone(), Some(palette.clone()), None))
            .expect("indexed without tRNS");
        assert_solid(&opaque, 16, 2, [250, 20, 20, 255]);

        let translucent = decode_png(&hand_png(
            16,
            2,
            3,
            raw,
            Some(palette),
            Some(vec![255, 100]),
        ))
        .expect("indexed with tRNS");
        assert_eq!(&translucent.rgba[0..4], &[250, 20, 20, 255]);
        assert_eq!(&translucent.rgba[16 * 4..16 * 4 + 4], &[20, 20, 250, 100]);
    }

    #[test]
    fn decodes_every_filter_type() {
        // Row 0: filter Sub over solid color; row 1: filter Up; row 2:
        // Average; row 3: Paeth. All must reconstruct to the same color.
        let color = [12u8, 34, 56, 78];
        let mut raw = Vec::new();
        raw.push(1); // Sub: first pixel literal, rest delta 0
        raw.extend_from_slice(&color);
        raw.extend(std::iter::repeat_n(0u8, 15 * 4));
        raw.push(2); // Up: prior row reconstructs to `color`
        raw.extend(std::iter::repeat_n(0u8, 16 * 4));
        raw.push(3); // Average: left = color, up = 0 -> avg = color / 2
        raw.extend(std::iter::repeat_n(color[0] / 2, 16));
        raw.extend(std::iter::repeat_n(color[1] / 2, 16));
        raw.extend(std::iter::repeat_n(color[2] / 2, 16));
        raw.extend(std::iter::repeat_n(color[3] / 2, 16));
        raw.push(4); // Paeth: a = b = c = color -> predictor = color
        raw.extend(std::iter::repeat_n(0u8, 16 * 4));

        let png = hand_png(16, 4, 6, raw, None, None);
        let decoded = decode_png(&png).expect("filters reconstruct");
        assert_solid(&decoded, 16, 4, color);
    }

    #[test]
    fn rejects_malformed_inputs() {
        let valid = encode_rgba_png(16, 16, &BLUE.repeat(256)).expect("valid encode");

        let mut bad_sig = valid.clone();
        bad_sig[0] = 0x00;
        assert!(
            matches!(decode_png(&bad_sig), Err(AssetError::Png(msg)) if msg.contains("signature"))
        );

        let truncated = &valid[..valid.len() - 6];
        assert!(decode_png(truncated).is_err());

        let mut bad_crc = valid.clone();
        let last = bad_crc.len() - 4;
        bad_crc[last] ^= 0xFF;
        assert!(matches!(decode_png(&bad_crc), Err(AssetError::Png(msg)) if msg.contains("CRC")));

        let mut bad_depth = valid.clone();
        bad_depth[8 + 8 + 8] = 16; // IHDR bit-depth byte (sig + len + type + 8 data bytes)
        assert!(
            matches!(decode_png(&bad_depth), Err(AssetError::Png(msg)) if msg.contains("bit depth"))
        );

        let mut interlaced = valid.clone();
        interlaced[8 + 8 + 12] = 1; // IHDR interlace byte
        assert!(
            matches!(decode_png(&interlaced), Err(AssetError::Png(msg))
                if msg.contains("interlaced"))
        );

        assert!(decode_png(&[]).is_err());
        assert!(decode_png(&[1, 2, 3]).is_err());
    }

    #[test]
    fn rejects_oversize_dimensions() {
        // hand_png already writes a 4096-wide IHDR; the dimension cap must
        // fire before any scanline data is even looked at.
        let png = hand_png(4096, 16, 6, Vec::new(), None, None);
        assert!(
            matches!(decode_png(&png), Err(AssetError::Png(msg)) if msg.contains("dimension cap"))
        );
    }

    #[test]
    fn rejects_invalid_filter_and_palette_index() {
        let mut raw = Vec::new();
        raw.push(7); // invalid filter type
        raw.extend(std::iter::repeat_n(0u8, 16 * 4));
        let png = hand_png(16, 1, 6, raw, None, None);
        assert!(
            matches!(decode_png(&png), Err(AssetError::Png(msg)) if msg.contains("filter"))
        );

        let mut raw = Vec::new();
        raw.push(0);
        raw.extend(std::iter::repeat_n(9u8, 16)); // palette index 9, palette holds 2
        let palette = vec![[1u8, 2, 3], [4, 5, 6]];
        let png = hand_png(16, 1, 3, raw, Some(palette), None);
        assert!(
            matches!(decode_png(&png), Err(AssetError::Png(msg)) if msg.contains("palette index"))
        );
    }

    #[test]
    fn rejects_indexed_without_palette() {
        let mut raw = Vec::new();
        raw.push(0);
        raw.extend(std::iter::repeat_n(0u8, 16));
        let png = hand_png(16, 1, 3, raw, None, None);
        assert!(matches!(decode_png(&png), Err(AssetError::Png(msg)) if msg.contains("PLTE")));
    }

    #[test]
    fn crc32_matches_known_vectors() {
        assert_eq!(crc32(b""), 0x0000_0000);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_two(b"IEND", &[]), 0xAE42_6082);
        assert_eq!(crc32_two(b"IDAT", b"x"), crc32(b"IDATx"));
    }

    /// Builds a minimal single-IDAT PNG with valid CRCs for tests.
    fn hand_png(
        width: u32,
        height: u32,
        color_type: u8,
        raw_scanlines: Vec<u8>,
        palette: Option<Vec<[u8; 3]>>,
        transparency: Option<Vec<u8>>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&PNG_SIGNATURE);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        if let Some(palette) = palette {
            let mut plte = Vec::new();
            for entry in palette {
                plte.extend_from_slice(&entry);
            }
            write_chunk(&mut out, b"PLTE", &plte);
        }
        if let Some(trns) = transparency {
            write_chunk(&mut out, b"tRNS", &trns);
        }
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw_scanlines).expect("test zlib encode");
        let idat = encoder.finish().expect("test zlib finish");
        write_chunk(&mut out, b"IDAT", &idat);
        write_chunk(&mut out, b"IEND", &[]);
        out
    }
}
