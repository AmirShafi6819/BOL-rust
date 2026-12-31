//! Bounded pure-Rust PNG decoder for user-supplied resource-pack textures.
//!
//! Supports every valid PNG color-type/bit-depth combination useful for
//! resource-pack textures: grayscale (`0`) at 1/2/4/8/16 bits, indexed palette
//! (`3`) at 1/2/4/8 bits, RGB (`2`), grayscale+alpha (`4`), and RGBA (`6`) at
//! 8/16 bits, with all five standard row filters, `tRNS` transparency, and
//! Adam7 interlacing. 16-bit samples are reduced to RGBA8 using their high
//! byte. No `unsafe`, no C dependencies (`flate2`'s pure-Rust `rust_backend`),
//! and hard caps on input size, image dimensions, and decompressed scanline
//! bytes so malformed or hostile pack files fail with an [`AssetError::Png`]
//! instead of panicking or allocating without bound.

use std::io::Read;

use crate::{AssetError, Result};

/// Maximum accepted encoded PNG file size (`8 MiB`).
pub const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted texture width or height in pixels.
pub const MAX_PNG_DIMENSION: u32 = 2048;
/// Maximum accepted decompressed scanline bytes (`64 MiB`, enough for a
/// 2048x2048 16-bit RGBA image plus filter bytes and Adam7 pass overhead).
pub const MAX_PNG_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Decoded PNG as tightly-packed row-major RGBA8 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngImage {
    /// Image width in pixels (`1..=MAX_PNG_DIMENSION`).
    pub width: u32,
    /// Image height in pixels (`1..=MAX_PNG_DIMENSION`).
    pub height: u32,
    /// Row-major `width * height * 4` RGBA8 bytes.
    pub rgba: Vec<u8>,
}

impl PngImage {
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

/// Decodes a PNG byte slice into tightly-packed RGBA8 pixels.
///
/// # Errors
///
/// Returns [`AssetError::Png`] if the input exceeds [`MAX_PNG_BYTES`], is not
/// a valid PNG (signature, chunk lengths, CRC32, required chunks), uses an
/// unsupported feature (invalid color-type/bit-depth combination, unknown
/// interlace method, unknown critical chunks), exceeds
/// [`MAX_PNG_DIMENSION`] or [`MAX_PNG_DECOMPRESSED_BYTES`], has malformed
/// compressed scanlines or filters, or contains out-of-range palette/gray/RGB
/// transparency values.
pub fn decode_png(bytes: &[u8]) -> Result<PngImage> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() > MAX_PNG_BYTES {
        return Err(png_err(format!(
            "input exceeds size cap ({MAX_PNG_BYTES} bytes)"
        )));
    }
    if bytes.len() < SIGNATURE.len() || bytes[..8] != SIGNATURE {
        return Err(png_err("missing PNG signature"));
    }

    let mut header: Option<Header> = None;
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut trns: Option<Vec<u8>> = None;
    let mut idat: Vec<u8> = Vec::new();
    let mut saw_iend = false;
    let mut pos = SIGNATURE.len();

    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return Err(png_err("truncated chunk header"));
        }
        let len_u32 =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        if len_u32 > 0x7FFF_FFFF {
            return Err(png_err("chunk length exceeds PNG limit"));
        }
        let len = len_u32 as usize;
        let chunk_end = pos
            .checked_add(12)
            .and_then(|v| v.checked_add(len))
            .ok_or_else(|| png_err("chunk length overflow"))?;
        if chunk_end > bytes.len() {
            return Err(png_err("truncated chunk data"));
        }
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data = &bytes[pos + 8..pos + 8 + len];
        let stored_crc = u32::from_be_bytes([
            bytes[pos + 8 + len],
            bytes[pos + 9 + len],
            bytes[pos + 10 + len],
            bytes[pos + 11 + len],
        ]);
        let computed_crc = crc32(&bytes[pos + 4..pos + 8 + len]);
        if stored_crc != computed_crc {
            return Err(png_err("chunk CRC32 mismatch"));
        }

        match chunk_type {
            b"IHDR" => {
                if header.is_some() || pos != SIGNATURE.len() {
                    return Err(png_err("IHDR must be the first and only IHDR chunk"));
                }
                header = Some(parse_header(data)?);
            }
            b"PLTE" => {
                let hdr = header.as_ref().ok_or_else(|| png_err("PLTE before IHDR"))?;
                if !idat.is_empty() {
                    return Err(png_err("PLTE after IDAT"));
                }
                if palette.is_some() {
                    return Err(png_err("duplicate PLTE chunk"));
                }
                if matches!(hdr.color_type, 0 | 4) {
                    return Err(png_err("PLTE is invalid for grayscale PNGs"));
                }
                if data.is_empty() || data.len() % 3 != 0 || data.len() > 256 * 3 {
                    return Err(png_err("invalid PLTE length"));
                }
                palette = Some(
                    data.chunks_exact(3)
                        .map(|rgb| [rgb[0], rgb[1], rgb[2]])
                        .collect(),
                );
            }
            b"tRNS" => {
                let hdr = header.as_ref().ok_or_else(|| png_err("tRNS before IHDR"))?;
                if !idat.is_empty() {
                    return Err(png_err("tRNS after IDAT"));
                }
                if trns.is_some() {
                    return Err(png_err("duplicate tRNS chunk"));
                }
                match hdr.color_type {
                    0 => {
                        if data.len() != 2 {
                            return Err(png_err("tRNS for grayscale must be 2 bytes"));
                        }
                    }
                    2 => {
                        if data.len() != 6 {
                            return Err(png_err("tRNS for RGB must be 6 bytes"));
                        }
                    }
                    3 => {
                        let pal = palette
                            .as_ref()
                            .ok_or_else(|| png_err("tRNS before PLTE for indexed PNG"))?;
                        if data.len() > pal.len() {
                            return Err(png_err("tRNS palette alpha exceeds PLTE entries"));
                        }
                    }
                    _ => return Err(png_err("tRNS is invalid for alpha color types")),
                }
                trns = Some(data.to_vec());
            }
            b"IDAT" => {
                if header.is_none() {
                    return Err(png_err("IDAT before IHDR"));
                }
                idat.extend_from_slice(data);
            }
            b"IEND" => {
                if len != 0 {
                    return Err(png_err("IEND chunk must be empty"));
                }
                saw_iend = true;
                pos = chunk_end;
                break;
            }
            _ => {
                // Unknown critical chunks (uppercase first letter) must be
                // rejected; ancillary chunks (lowercase first letter) may be
                // ignored safely.
                if chunk_type[0].is_ascii_uppercase() {
                    return Err(png_err(format!(
                        "unsupported critical chunk {:?}",
                        String::from_utf8_lossy(chunk_type)
                    )));
                }
            }
        }
        pos = chunk_end;
    }

    if !saw_iend {
        return Err(png_err("missing IEND chunk"));
    }
    if pos != bytes.len() {
        return Err(png_err("trailing data after IEND"));
    }
    let header = header.ok_or_else(|| png_err("missing IHDR chunk"))?;
    if idat.is_empty() {
        return Err(png_err("missing IDAT chunk"));
    }
    if header.color_type == 3 && palette.is_none() {
        return Err(png_err("indexed PNG missing PLTE chunk"));
    }

    let width = header.width as usize;
    let height = header.height as usize;
    let bits_per_pixel = header.bits_per_pixel();
    let filter_bpp = header.filter_bytes_per_pixel();
    let passes: Vec<Pass> = if header.interlace == 1 {
        ADAM7_PASSES.to_vec()
    } else {
        vec![Pass {
            x0: 0,
            y0: 0,
            dx: 1,
            dy: 1,
        }]
    };
    let mut active_passes = Vec::with_capacity(passes.len());
    let mut expected_raw = 0usize;
    for pass in passes {
        let pass_width = pass.width(width);
        let pass_height = pass.height(height);
        if pass_width == 0 || pass_height == 0 {
            continue;
        }
        let row_bytes = packed_row_bytes(pass_width, bits_per_pixel)?;
        let pass_raw = pass_height
            .checked_mul(
                row_bytes
                    .checked_add(1)
                    .ok_or_else(|| png_err("image row size overflow"))?,
            )
            .ok_or_else(|| png_err("image size overflow"))?;
        expected_raw = expected_raw
            .checked_add(pass_raw)
            .ok_or_else(|| png_err("decompressed size overflow"))?;
        if expected_raw > MAX_PNG_DECOMPRESSED_BYTES {
            return Err(png_err(format!(
                "decompressed scanline data exceeds cap ({MAX_PNG_DECOMPRESSED_BYTES} bytes)"
            )));
        }
        active_passes.push((pass, pass_width, pass_height, row_bytes));
    }

    let mut decoder = flate2::read::ZlibDecoder::new(idat.as_slice());
    let mut raw = Vec::with_capacity(expected_raw);
    decoder
        .by_ref()
        .take(
            u64::try_from(expected_raw)
                .unwrap_or(u64::MAX)
                .saturating_add(1),
        )
        .read_to_end(&mut raw)
        .map_err(|e| png_err(format!("invalid zlib stream: {e}")))?;
    if raw.len() != expected_raw {
        return Err(png_err(format!(
            "decompressed scanline size mismatch: expected {expected_raw}, got {}",
            raw.len()
        )));
    }

    let pixel_bytes = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| png_err("pixel buffer size overflow"))?;
    let mut rgba = vec![0u8; pixel_bytes];
    let mut raw_offset = 0usize;
    for (pass, pass_width, pass_height, row_bytes) in active_passes {
        let pass_raw_len = pass_height
            .checked_mul(row_bytes + 1)
            .ok_or_else(|| png_err("image size overflow"))?;
        let pass_raw = &raw[raw_offset..raw_offset + pass_raw_len];
        raw_offset += pass_raw_len;
        let packed = unfilter(pass_raw, pass_height, row_bytes, filter_bpp)?;
        expand_pass_into_rgba(
            &header,
            &packed,
            palette.as_deref(),
            trns.as_deref(),
            pass,
            pass_width,
            pass_height,
            row_bytes,
            width,
            &mut rgba,
        )?;
    }
    if raw_offset != raw.len() {
        return Err(png_err("unexpected trailing scanline data"));
    }
    Ok(PngImage {
        width: header.width,
        height: header.height,
        rgba,
    })
}

#[derive(Debug, Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
}

impl Header {
    fn channels(self) -> usize {
        match self.color_type {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            6 => 4,
            _ => 0,
        }
    }

    fn bits_per_pixel(self) -> usize {
        self.channels() * usize::from(self.bit_depth)
    }

    fn filter_bytes_per_pixel(self) -> usize {
        self.bits_per_pixel().div_ceil(8).max(1)
    }
}

#[derive(Debug, Clone, Copy)]
struct Pass {
    x0: usize,
    y0: usize,
    dx: usize,
    dy: usize,
}

impl Pass {
    fn width(self, full_width: usize) -> usize {
        if full_width <= self.x0 {
            0
        } else {
            (full_width - self.x0).div_ceil(self.dx)
        }
    }

    fn height(self, full_height: usize) -> usize {
        if full_height <= self.y0 {
            0
        } else {
            (full_height - self.y0).div_ceil(self.dy)
        }
    }
}

const ADAM7_PASSES: [Pass; 7] = [
    Pass {
        x0: 0,
        y0: 0,
        dx: 8,
        dy: 8,
    },
    Pass {
        x0: 4,
        y0: 0,
        dx: 8,
        dy: 8,
    },
    Pass {
        x0: 0,
        y0: 4,
        dx: 4,
        dy: 8,
    },
    Pass {
        x0: 2,
        y0: 0,
        dx: 4,
        dy: 4,
    },
    Pass {
        x0: 0,
        y0: 2,
        dx: 2,
        dy: 4,
    },
    Pass {
        x0: 1,
        y0: 0,
        dx: 2,
        dy: 2,
    },
    Pass {
        x0: 0,
        y0: 1,
        dx: 1,
        dy: 2,
    },
];

fn parse_header(data: &[u8]) -> Result<Header> {
    if data.len() != 13 {
        return Err(png_err("IHDR must be 13 bytes"));
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let bit_depth = data[8];
    let color_type = data[9];
    let compression = data[10];
    let filter = data[11];
    let interlace = data[12];
    if width == 0 || height == 0 || width > MAX_PNG_DIMENSION || height > MAX_PNG_DIMENSION {
        return Err(png_err(format!(
            "dimensions {width}x{height} out of supported range (1..={MAX_PNG_DIMENSION})"
        )));
    }
    let supported_depth = matches!(
        (color_type, bit_depth),
        (0, 1 | 2 | 4 | 8 | 16) | (2, 8 | 16) | (3, 1 | 2 | 4 | 8) | (4, 8 | 16) | (6, 8 | 16)
    );
    if !supported_depth {
        return Err(png_err(format!(
            "unsupported color type {color_type} with bit depth {bit_depth}"
        )));
    }
    if compression != 0 {
        return Err(png_err("unsupported compression method"));
    }
    if filter != 0 {
        return Err(png_err("unsupported filter method"));
    }
    if interlace > 1 {
        return Err(png_err(format!("unsupported interlace method {interlace}")));
    }
    Ok(Header {
        width,
        height,
        bit_depth,
        color_type,
        interlace,
    })
}

fn packed_row_bytes(width: usize, bits_per_pixel: usize) -> Result<usize> {
    let bits = width
        .checked_mul(bits_per_pixel)
        .ok_or_else(|| png_err("image row size overflow"))?;
    Ok(bits.div_ceil(8))
}

fn unfilter(raw: &[u8], height: usize, row_bytes: usize, bpp: usize) -> Result<Vec<u8>> {
    if bpp == 0 {
        return Err(png_err("invalid filter byte stride"));
    }
    let expected = height
        .checked_mul(
            row_bytes
                .checked_add(1)
                .ok_or_else(|| png_err("image row size overflow"))?,
        )
        .ok_or_else(|| png_err("image size overflow"))?;
    if raw.len() != expected {
        return Err(png_err(format!(
            "scanline data size mismatch: expected {expected}, got {}",
            raw.len()
        )));
    }
    let mut out = Vec::with_capacity(height * row_bytes);
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];
    for y in 0..height {
        let start = y * (row_bytes + 1);
        let filter = raw[start];
        let row_in = &raw[start + 1..start + 1 + row_bytes];
        for i in 0..row_bytes {
            let left = if i >= bpp { cur[i - bpp] } else { 0 };
            let up = prev[i];
            let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
            let value = row_in[i];
            cur[i] = match filter {
                0 => value,
                1 => value.wrapping_add(left),
                2 => value.wrapping_add(up),
                3 => value.wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => value.wrapping_add(paeth_predictor(left, up, up_left)),
                other => return Err(png_err(format!("invalid row filter {other}"))),
            };
        }
        out.extend_from_slice(&cur);
        prev.copy_from_slice(&cur);
    }
    Ok(out)
}

fn paeth_predictor(left: u8, up: u8, up_left: u8) -> u8 {
    let a = i32::from(left);
    let b = i32::from(up);
    let c = i32::from(up_left);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        up_left
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_pass_into_rgba(
    header: &Header,
    packed: &[u8],
    palette: Option<&[[u8; 3]]>,
    trns: Option<&[u8]>,
    pass: Pass,
    pass_width: usize,
    pass_height: usize,
    row_bytes: usize,
    full_width: usize,
    rgba: &mut [u8],
) -> Result<()> {
    let bit_depth = header.bit_depth;
    let max_sample = if bit_depth == 16 {
        u16::MAX
    } else {
        (1u16 << bit_depth) - 1
    };
    let transparent_gray = match (header.color_type, trns) {
        (0, Some(t)) => {
            let value = u16::from_be_bytes([t[0], t[1]]);
            if value > max_sample {
                return Err(png_err("grayscale tRNS value exceeds bit depth range"));
            }
            Some(value)
        }
        _ => None,
    };
    let transparent_rgb = match (header.color_type, trns) {
        (2, Some(t)) => {
            let key = [
                u16::from_be_bytes([t[0], t[1]]),
                u16::from_be_bytes([t[2], t[3]]),
                u16::from_be_bytes([t[4], t[5]]),
            ];
            if bit_depth == 8 && key.iter().any(|&value| value > 255) {
                return Err(png_err("RGB tRNS value exceeds bit depth range"));
            }
            Some(key)
        }
        _ => None,
    };

    for y in 0..pass_height {
        let row = &packed[y * row_bytes..(y + 1) * row_bytes];
        let dest_y = pass.y0 + y * pass.dy;
        for x in 0..pass_width {
            let px = match header.color_type {
                0 => {
                    let raw = read_sample(row, x, bit_depth);
                    let gray = scale_sample(raw, bit_depth);
                    let alpha = if Some(raw) == transparent_gray {
                        0
                    } else {
                        255
                    };
                    [gray, gray, gray, alpha]
                }
                2 => {
                    let base = x * 3;
                    let r = read_sample(row, base, bit_depth);
                    let g = read_sample(row, base + 1, bit_depth);
                    let b = read_sample(row, base + 2, bit_depth);
                    let alpha = if Some([r, g, b]) == transparent_rgb {
                        0
                    } else {
                        255
                    };
                    [
                        scale_sample(r, bit_depth),
                        scale_sample(g, bit_depth),
                        scale_sample(b, bit_depth),
                        alpha,
                    ]
                }
                3 => {
                    let index = usize::from(read_sample(row, x, bit_depth));
                    let pal = palette.ok_or_else(|| png_err("indexed PNG missing PLTE chunk"))?;
                    let entry = pal
                        .get(index)
                        .ok_or_else(|| png_err("palette index out of range"))?;
                    let alpha = trns.and_then(|t| t.get(index).copied()).unwrap_or(255);
                    [entry[0], entry[1], entry[2], alpha]
                }
                4 => {
                    let base = x * 2;
                    let gray = scale_sample(read_sample(row, base, bit_depth), bit_depth);
                    let alpha = scale_sample(read_sample(row, base + 1, bit_depth), bit_depth);
                    [gray, gray, gray, alpha]
                }
                6 => {
                    let base = x * 4;
                    [
                        scale_sample(read_sample(row, base, bit_depth), bit_depth),
                        scale_sample(read_sample(row, base + 1, bit_depth), bit_depth),
                        scale_sample(read_sample(row, base + 2, bit_depth), bit_depth),
                        scale_sample(read_sample(row, base + 3, bit_depth), bit_depth),
                    ]
                }
                _ => return Err(png_err("unsupported color type")),
            };
            let dest_x = pass.x0 + x * pass.dx;
            let offset = (dest_y * full_width + dest_x) * 4;
            rgba[offset..offset + 4].copy_from_slice(&px);
        }
    }
    Ok(())
}

fn read_sample(row: &[u8], index: usize, bit_depth: u8) -> u16 {
    match bit_depth {
        16 => {
            let byte = index * 2;
            u16::from_be_bytes([row[byte], row[byte + 1]])
        }
        8 => u16::from(row[index]),
        depth => {
            let bit = index * usize::from(depth);
            let byte = row[bit / 8];
            let shift = 8 - usize::from(depth) - (bit % 8);
            let mask = (1u16 << depth) - 1;
            (u16::from(byte) >> shift) & mask
        }
    }
}

fn scale_sample(value: u16, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => {
            if value == 0 {
                0
            } else {
                255
            }
        }
        2 => (value * 85) as u8,
        4 => (value * 17) as u8,
        8 => value as u8,
        16 => (value >> 8) as u8,
        _ => 0,
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, slot) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = table[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn png_err(message: impl Into<String>) -> AssetError {
    AssetError::Png(message.into())
}

#[cfg(test)]
fn make_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(data.len() + 12);
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    chunk
}

#[cfg(test)]
pub(crate) fn encode_rgba_for_test(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut raw = Vec::with_capacity(((width * 4 + 1) * height) as usize);
    for y in 0..height {
        raw.push(0);
        let start = (y * width * 4) as usize;
        raw.extend_from_slice(&rgba[start..start + (width * 4) as usize]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).unwrap();
    let compressed = encoder.finish().unwrap();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    out.extend_from_slice(&make_chunk(b"IHDR", &ihdr));
    out.extend_from_slice(&make_chunk(b"IDAT", &compressed));
    out.extend_from_slice(&make_chunk(b"IEND", &[]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    fn encode_png(
        width: u32,
        height: u32,
        color_type: u8,
        filtered_scanlines: &[u8],
        plte: Option<&[[u8; 3]]>,
        trns: Option<&[u8]>,
    ) -> Vec<u8> {
        encode_png_full(
            width,
            height,
            8,
            color_type,
            0,
            filtered_scanlines,
            plte,
            trns,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_png_full(
        width: u32,
        height: u32,
        bit_depth: u8,
        color_type: u8,
        interlace: u8,
        filtered_scanlines: &[u8],
        plte: Option<&[[u8; 3]]>,
        trns: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[bit_depth, color_type, 0, 0, interlace]);
        let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
        out.extend_from_slice(&make_chunk(b"IHDR", &ihdr));
        if let Some(pal) = plte {
            let flat: Vec<u8> = pal.iter().flatten().copied().collect();
            out.extend_from_slice(&make_chunk(b"PLTE", &flat));
        }
        if let Some(t) = trns {
            out.extend_from_slice(&make_chunk(b"tRNS", t));
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(filtered_scanlines).unwrap();
        let compressed = encoder.finish().unwrap();
        // Split IDAT to exercise concatenation.
        let split = compressed.len() / 2;
        out.extend_from_slice(&make_chunk(b"IDAT", &compressed[..split]));
        out.extend_from_slice(&make_chunk(b"IDAT", &compressed[split..]));
        out.extend_from_slice(&make_chunk(b"IEND", &[]));
        out
    }

    fn filter_rows(pixels: &[u8], row_bytes: usize, bpp: usize, filters: &[u8]) -> Vec<u8> {
        let height = filters.len();
        let mut out = Vec::new();
        let zeros = vec![0u8; row_bytes];
        for y in 0..height {
            let filter = filters[y];
            out.push(filter);
            let row = &pixels[y * row_bytes..(y + 1) * row_bytes];
            let prev = if y == 0 {
                &zeros
            } else {
                &pixels[(y - 1) * row_bytes..y * row_bytes]
            };
            for i in 0..row_bytes {
                let left = if i >= bpp { row[i - bpp] } else { 0 };
                let up = prev[i];
                let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
                let predicted = match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => paeth_predictor(left, up, up_left),
                    _ => unreachable!(),
                };
                out.push(row[i].wrapping_sub(predicted));
            }
        }
        out
    }

    #[test]
    fn decodes_rgba_with_all_row_filters() {
        let width = 3u32;
        let height = 5u32;
        let pixels: Vec<u8> = (0..width * height * 4)
            .map(|i| (i * 17 + 3) as u8)
            .collect();
        let filters = [0u8, 1, 2, 3, 4];
        let raw = filter_rows(&pixels, width as usize * 4, 4, &filters);
        let png = encode_png(width, height, 6, &raw, None, None);
        let image = decode_png(&png).unwrap();
        assert_eq!(image.width, width);
        assert_eq!(image.height, height);
        assert_eq!(image.rgba, pixels);
        assert_eq!(
            image.pixel(1, 2),
            Some([
                pixels[(2 * 3 + 1) * 4],
                pixels[(2 * 3 + 1) * 4 + 1],
                pixels[(2 * 3 + 1) * 4 + 2],
                pixels[(2 * 3 + 1) * 4 + 3],
            ])
        );
        assert_eq!(image.pixel(width, 0), None);
    }

    #[test]
    fn decodes_rgb_with_trns_key_color() {
        let pixels = vec![
            10, 20, 30, 1, 2, 3, 10, 20, 30, 9, 9, 9, 255, 0, 1, 0, 255, 2,
        ];
        let raw = filter_rows(&pixels, 3 * 3, 3, &[0, 0]);
        let trns = [0, 10, 0, 20, 0, 30];
        let png = encode_png(3, 2, 2, &raw, None, Some(&trns));
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba[0..4], &[10, 20, 30, 0]);
        assert_eq!(&image.rgba[4..8], &[1, 2, 3, 255]);
        assert_eq!(&image.rgba[8..12], &[10, 20, 30, 0]);
        assert_eq!(&image.rgba[12..16], &[9, 9, 9, 255]);
        assert_eq!(&image.rgba[16..20], &[255, 0, 1, 255]);
        assert_eq!(&image.rgba[20..24], &[0, 255, 2, 255]);
    }

    #[test]
    fn decodes_grayscale_and_gray_alpha() {
        let gray = vec![0, 77, 255, 42];
        let raw = filter_rows(&gray, 2, 1, &[0, 0]);
        let png = encode_png(2, 2, 0, &raw, None, Some(&[0, 0]));
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba[0..4], &[0, 0, 0, 0]);
        assert_eq!(&image.rgba[4..8], &[77, 77, 77, 255]);
        assert_eq!(&image.rgba[8..12], &[255, 255, 255, 255]);
        assert_eq!(&image.rgba[12..16], &[42, 42, 42, 255]);

        let gray_alpha = vec![5, 200, 250, 10];
        let raw = filter_rows(&gray_alpha, 4, 2, &[0]);
        let png = encode_png(2, 1, 4, &raw, None, None);
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba, &[5, 5, 5, 200, 250, 250, 250, 10]);
    }

    #[test]
    fn decodes_indexed_palette_with_trns() {
        let palette = [[255, 0, 0], [0, 255, 0], [0, 0, 255]];
        let pixels = vec![0, 1, 2, 1];
        let raw = filter_rows(&pixels, 4, 1, &[0]);
        let png = encode_png(4, 1, 3, &raw, Some(&palette), Some(&[10, 20]));
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba[0..4], &[255, 0, 0, 10]);
        assert_eq!(&image.rgba[4..8], &[0, 255, 0, 20]);
        assert_eq!(&image.rgba[8..12], &[0, 0, 255, 255]);
        assert_eq!(&image.rgba[12..16], &[0, 255, 0, 20]);
    }

    #[test]
    fn rejects_malformed_and_unsupported_pngs() {
        let valid = encode_png(1, 1, 6, &[0, 1, 2, 3, 4], None, None);
        assert!(decode_png(&valid).is_ok());

        assert!(decode_png(&[]).is_err());
        assert!(decode_png(b"not a png").is_err());
        assert!(decode_png(&valid[..valid.len() - 4]).is_err());

        let mut bad_crc = valid.clone();
        let crc_index = bad_crc.len() - 16;
        bad_crc[crc_index] ^= 0xFF;
        assert!(decode_png(&bad_crc).is_err());

        // Unknown critical chunk must be rejected.
        let mut critical = valid.clone();
        let iend_pos = critical.len() - 12;
        let extra = make_chunk(b"ABCD", &[1, 2, 3]);
        critical.splice(iend_pos..iend_pos, extra);
        assert!(decode_png(&critical).is_err());

        // Unknown ancillary chunk is ignored.
        let mut ancillary = valid.clone();
        let iend_pos = ancillary.len() - 12;
        let extra = make_chunk(b"abcd", &[1, 2, 3]);
        ancillary.splice(iend_pos..iend_pos, extra);
        assert_eq!(decode_png(&ancillary).unwrap().rgba, vec![1, 2, 3, 4]);

        // Invalid color-type/bit-depth combinations and interlace methods.
        for (bit_depth, color_type, interlace) in
            [(4, 2, 0), (16, 3, 0), (3, 0, 0), (4, 4, 0), (8, 6, 2)]
        {
            let invalid = encode_png_full(
                1,
                1,
                bit_depth,
                color_type,
                interlace,
                &[0, 0, 0],
                None,
                None,
            );
            assert!(
                decode_png(&invalid).is_err(),
                "expected rejection for depth={bit_depth} type={color_type} interlace={interlace}"
            );
        }

        // Oversized dimensions (2049x1).
        let mut wide_ihdr = Vec::with_capacity(13);
        wide_ihdr.extend_from_slice(&(MAX_PNG_DIMENSION + 1).to_be_bytes());
        wide_ihdr.extend_from_slice(&1u32.to_be_bytes());
        wide_ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut wide = vec![137, 80, 78, 71, 13, 10, 26, 10];
        wide.extend_from_slice(&make_chunk(b"IHDR", &wide_ihdr));
        wide.extend_from_slice(&make_chunk(b"IEND", &[]));
        assert!(decode_png(&wide).is_err());

        // Bad filter byte.
        let bad_filter = encode_png(1, 1, 6, &[7, 1, 2, 3, 4], None, None);
        assert!(decode_png(&bad_filter).is_err());

        // Index out of palette range.
        let raw = filter_rows(&[5], 1, 1, &[0]);
        let png = encode_png(1, 1, 3, &raw, Some(&[[1, 2, 3]]), None);
        assert!(decode_png(&png).is_err());

        // Missing IEND.
        let no_iend = encode_png(1, 1, 6, &[0, 1, 2, 3, 4], None, None);
        let truncated = &no_iend[..no_iend.len() - 12];
        assert!(decode_png(truncated).is_err());

        // Extra decompressed scanline bytes are rejected too.
        let extra = encode_png(1, 1, 6, &[0, 1, 2, 3, 4, 5], None, None);
        assert!(decode_png(&extra).is_err());
    }

    #[test]
    fn decodes_low_bit_depth_grayscale_and_palette() {
        // 1-bit grayscale, 8 pixels in one byte, tRNS key 0.
        let gray1 = encode_png_full(8, 1, 1, 0, 0, &[0, 0b1011_0001], None, Some(&[0, 0]));
        let image = decode_png(&gray1).unwrap();
        assert_eq!(
            image.rgba,
            vec![
                255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255
            ]
        );

        // 2-bit grayscale values 0, 1, 2, 3 scaled to 0/85/170/255.
        let gray2 = encode_png_full(4, 1, 2, 0, 0, &[0, 0b00_01_10_11], None, None);
        let image = decode_png(&gray2).unwrap();
        assert_eq!(&image.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&image.rgba[4..8], &[85, 85, 85, 255]);
        assert_eq!(&image.rgba[8..12], &[170, 170, 170, 255]);
        assert_eq!(&image.rgba[12..16], &[255, 255, 255, 255]);

        // 4-bit grayscale with Sub filter (filter byte stride is 1).
        let gray4 = encode_png_full(3, 1, 4, 0, 0, &[1, 0xA5, 0x4B], None, None);
        let image = decode_png(&gray4).unwrap();
        assert_eq!(&image.rgba[0..4], &[170, 170, 170, 255]);
        assert_eq!(&image.rgba[4..8], &[85, 85, 85, 255]);
        assert_eq!(&image.rgba[8..12], &[255, 255, 255, 255]);

        // 1-bit indexed palette.
        let pal1 = [[10, 20, 30], [40, 50, 60]];
        let idx1 = encode_png_full(4, 1, 1, 3, 0, &[0, 0b0110_0000], Some(&pal1), None);
        let image = decode_png(&idx1).unwrap();
        assert_eq!(&image.rgba[0..4], &[10, 20, 30, 255]);
        assert_eq!(&image.rgba[4..8], &[40, 50, 60, 255]);
        assert_eq!(&image.rgba[8..12], &[40, 50, 60, 255]);
        assert_eq!(&image.rgba[12..16], &[10, 20, 30, 255]);

        // 2-bit indexed palette with partial tRNS.
        let pal2 = [[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]];
        let idx2 = encode_png_full(
            4,
            1,
            2,
            3,
            0,
            &[0, 0b00_01_10_11],
            Some(&pal2),
            Some(&[255, 128]),
        );
        let image = decode_png(&idx2).unwrap();
        assert_eq!(&image.rgba[0..4], &[1, 2, 3, 255]);
        assert_eq!(&image.rgba[4..8], &[4, 5, 6, 128]);
        assert_eq!(&image.rgba[8..12], &[7, 8, 9, 255]);
        assert_eq!(&image.rgba[12..16], &[10, 11, 12, 255]);

        // 4-bit indexed palette with row padding bits after 3 pixels.
        let pal4 = [[9, 9, 9], [8, 8, 8], [7, 7, 7], [6, 6, 6]];
        let idx4 = encode_png_full(3, 1, 4, 3, 0, &[0, 0x12, 0x30], Some(&pal4), None);
        let image = decode_png(&idx4).unwrap();
        assert_eq!(&image.rgba[0..4], &[8, 8, 8, 255]);
        assert_eq!(&image.rgba[4..8], &[7, 7, 7, 255]);
        assert_eq!(&image.rgba[8..12], &[6, 6, 6, 255]);

        // tRNS sample values must fit the declared bit depth.
        let bad_trns = encode_png_full(1, 1, 2, 0, 0, &[0, 0], None, Some(&[0, 4]));
        assert!(decode_png(&bad_trns).is_err());
    }

    #[test]
    fn decodes_16_bit_images_and_trns() {
        // 16-bit RGBA keeps the high byte of each sample.
        let rgba = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        let png = encode_png_full(1, 1, 16, 6, 0, &[0], None, None);
        // encode_png_full takes already-encoded scanlines, so rebuild with data.
        let _ = png;
        let raw = [0u8, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        let png = encode_png_full(1, 1, 16, 6, 0, &raw, None, None);
        let image = decode_png(&png).unwrap();
        assert_eq!(image.rgba, vec![0x12, 0x56, 0x9A, 0xDE]);
        assert_eq!(rgba.len(), 8);

        // 16-bit RGB with exact 16-bit tRNS key.
        let raw = [
            0u8, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0x12, 0x35, 0x56, 0x78, 0x9A, 0xBC,
        ];
        let trns = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC];
        let png = encode_png_full(2, 1, 16, 2, 0, &raw, None, Some(&trns));
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba[0..4], &[0x12, 0x56, 0x9A, 0]);
        assert_eq!(&image.rgba[4..8], &[0x12, 0x56, 0x9A, 255]);

        // 16-bit grayscale tRNS compares full precision, not just the high byte.
        let raw = [0u8, 0xAB, 0xCD, 0xAB, 0xCE];
        let png = encode_png_full(2, 1, 16, 0, 0, &raw, None, Some(&[0xAB, 0xCD]));
        let image = decode_png(&png).unwrap();
        assert_eq!(&image.rgba[0..4], &[0xAB, 0xAB, 0xAB, 0]);
        assert_eq!(&image.rgba[4..8], &[0xAB, 0xAB, 0xAB, 255]);

        // 16-bit grayscale+alpha.
        let raw = [0u8, 0xFF, 0x00, 0x80, 0x00];
        let png = encode_png_full(1, 1, 16, 4, 0, &raw, None, None);
        let image = decode_png(&png).unwrap();
        assert_eq!(image.rgba, vec![0xFF, 0xFF, 0xFF, 0x80]);

        // 8-bit RGB tRNS values above 255 are invalid.
        let raw = [0u8, 1, 2, 3];
        let bad = encode_png_full(1, 1, 8, 2, 0, &raw, None, Some(&[1, 0, 2, 0, 3, 1]));
        assert!(decode_png(&bad).is_err());
    }

    #[test]
    fn decodes_adam7_interlaced_rgba_and_palette() {
        let width = 9usize;
        let height = 9usize;
        let mut expected = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                expected.extend_from_slice(&[
                    (x * 23 + 1) as u8,
                    (y * 29 + 2) as u8,
                    ((x + y) * 13) as u8,
                    ((x * 7 + y * 11) % 255) as u8,
                ]);
            }
        }
        let mut raw = Vec::new();
        for pass in ADAM7_PASSES {
            let pw = pass.width(width);
            let ph = pass.height(height);
            if pw == 0 || ph == 0 {
                continue;
            }
            for py in 0..ph {
                raw.push(0);
                let y = pass.y0 + py * pass.dy;
                for px in 0..pw {
                    let x = pass.x0 + px * pass.dx;
                    let off = (y * width + x) * 4;
                    raw.extend_from_slice(&expected[off..off + 4]);
                }
            }
        }
        let png = encode_png_full(9, 9, 8, 6, 1, &raw, None, None);
        let image = decode_png(&png).unwrap();
        assert_eq!(image.rgba, expected);

        // Interlaced 2-bit indexed 5x3 image verifies sub-byte pass padding.
        let palette = [[0, 0, 0], [255, 0, 0], [0, 255, 0], [0, 0, 255]];
        let indices: Vec<u8> = (0..15).map(|i| (i % 4) as u8).collect();
        let mut raw = Vec::new();
        for pass in ADAM7_PASSES {
            let pw = pass.width(5);
            let ph = pass.height(3);
            if pw == 0 || ph == 0 {
                continue;
            }
            for py in 0..ph {
                raw.push(0);
                let y = pass.y0 + py * pass.dy;
                let mut byte = 0u8;
                let mut shift = 6u8;
                for px in 0..pw {
                    let x = pass.x0 + px * pass.dx;
                    byte |= indices[y * 5 + x] << shift;
                    if shift == 0 {
                        raw.push(byte);
                        byte = 0;
                        shift = 6;
                    } else {
                        shift -= 2;
                    }
                }
                if pw % 4 != 0 {
                    raw.push(byte);
                }
            }
        }
        let png = encode_png_full(5, 3, 2, 3, 1, &raw, Some(&palette), None);
        let image = decode_png(&png).unwrap();
        assert_eq!(image.rgba.len(), 15 * 4);
        for (i, &idx) in indices.iter().enumerate() {
            let entry = palette[idx as usize];
            assert_eq!(
                &image.rgba[i * 4..i * 4 + 4],
                &[entry[0], entry[1], entry[2], 255]
            );
        }
    }

    #[test]
    fn pixel_lookup_handles_huge_declared_dimensions_without_overflow() {
        let image = PngImage {
            width: u32::MAX,
            height: 2,
            rgba: Vec::new(),
        };
        assert_eq!(image.pixel(0, 0), None);
        assert_eq!(image.pixel(1, 1), None);
    }
}
