//! Bounded pure-Rust PNG decoder for user-supplied resource-pack textures.
//!
//! Supports non-interlaced 8-bit PNGs with color types grayscale (`0`), RGB
//! (`2`), indexed palette (`3`), grayscale+alpha (`4`), and RGBA (`6`), with
//! all five standard row filters and `tRNS` transparency. No `unsafe`, no C
//! dependencies (`flate2`'s pure-Rust `rust_backend`), and hard caps on input
//! size and image dimensions so malformed or hostile pack files fail with an
//! [`AssetError::Png`] instead of panicking or allocating without bound.

use crate::{AssetError, Result};

/// Maximum accepted encoded PNG file size (`8 MiB`).
pub const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted texture width or height in pixels.
pub const MAX_PNG_DIMENSION: u32 = 2048;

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
        let offset = ((y * self.width + x) * 4) as usize;
        let px = self.rgba.get(offset..offset + 4)?;
        Some([px[0], px[1], px[2], px[3]])
    }
}

/// Decodes a PNG byte slice into tightly-packed RGBA8 pixels.
///
/// # Errors
///
/// Returns [`AssetError::Png`] if the input exceeds [`MAX_PNG_BYTES`], is not
/// a valid PNG (signature, chunk lengths, CRC32, required chunks), uses an
/// unsupported feature (bit depth other than 8, interlacing, unknown critical
/// chunks), exceeds [`MAX_PNG_DIMENSION`], has malformed compressed scanlines
/// or filters, or contains out-of-range palette/gray/RGB transparency values.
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

    let channels: usize = match header.color_type {
        0 | 3 => 1,
        4 => 2,
        2 => 3,
        6 => 4,
        _ => return Err(png_err("unsupported color type")),
    };
    let width = header.width as usize;
    let height = header.height as usize;
    let row_bytes = width
        .checked_mul(channels)
        .ok_or_else(|| png_err("image row size overflow"))?;
    let expected_raw = height
        .checked_mul(row_bytes + 1)
        .ok_or_else(|| png_err("image size overflow"))?;
    let max_raw = MAX_PNG_DIMENSION as usize * MAX_PNG_DIMENSION as usize * 4;
    if expected_raw > max_raw.saturating_add(MAX_PNG_DIMENSION as usize) {
        return Err(png_err("decoded image exceeds dimension cap"));
    }

    let mut decoder = flate2::read::ZlibDecoder::new(idat.as_slice());
    let mut raw = Vec::with_capacity(expected_raw);
    std::io::Read::read_to_end(&mut decoder, &mut raw)
        .map_err(|e| png_err(format!("invalid zlib stream: {e}")))?;
    if raw.len() != expected_raw {
        return Err(png_err(format!(
            "decompressed scanline size mismatch: expected {expected_raw}, got {}",
            raw.len()
        )));
    }

    let pixels = unfilter(&raw, height, row_bytes, channels)?;
    let rgba = expand_to_rgba(
        &header,
        &pixels,
        palette.as_deref(),
        trns.as_deref(),
        width,
        height,
    )?;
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
    color_type: u8,
}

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
    if bit_depth != 8 {
        return Err(png_err(format!(
            "unsupported bit depth {bit_depth} (only 8 supported)"
        )));
    }
    if !matches!(color_type, 0 | 2 | 3 | 4 | 6) {
        return Err(png_err(format!("unsupported color type {color_type}")));
    }
    if compression != 0 {
        return Err(png_err("unsupported compression method"));
    }
    if filter != 0 {
        return Err(png_err("unsupported filter method"));
    }
    if interlace != 0 {
        return Err(png_err("interlaced PNGs are not supported"));
    }
    Ok(Header {
        width,
        height,
        color_type,
    })
}

fn unfilter(raw: &[u8], height: usize, row_bytes: usize, bpp: usize) -> Result<Vec<u8>> {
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

fn expand_to_rgba(
    header: &Header,
    pixels: &[u8],
    palette: Option<&[[u8; 3]]>,
    trns: Option<&[u8]>,
    width: usize,
    height: usize,
) -> Result<Vec<u8>> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| png_err("pixel count overflow"))?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    match header.color_type {
        0 => {
            let transparent = match trns {
                Some(t) => {
                    let v = u16::from_be_bytes([t[0], t[1]]);
                    if v > 255 {
                        return Err(png_err("grayscale tRNS value exceeds 8-bit range"));
                    }
                    Some(v as u8)
                }
                None => None,
            };
            for &gray in pixels {
                let alpha = if Some(gray) == transparent { 0 } else { 255 };
                rgba.extend_from_slice(&[gray, gray, gray, alpha]);
            }
        }
        2 => {
            let transparent = match trns {
                Some(t) => {
                    let mut components = [0u8; 3];
                    for (i, out) in components.iter_mut().enumerate() {
                        let v = u16::from_be_bytes([t[i * 2], t[i * 2 + 1]]);
                        if v > 255 {
                            return Err(png_err("RGB tRNS value exceeds 8-bit range"));
                        }
                        *out = v as u8;
                    }
                    Some(components)
                }
                None => None,
            };
            for rgb in pixels.chunks_exact(3) {
                let alpha = if Some([rgb[0], rgb[1], rgb[2]]) == transparent {
                    0
                } else {
                    255
                };
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
            }
        }
        3 => {
            let pal = palette.ok_or_else(|| png_err("indexed PNG missing PLTE chunk"))?;
            for &index in pixels {
                let entry = pal
                    .get(usize::from(index))
                    .ok_or_else(|| png_err("palette index out of range"))?;
                let alpha = trns
                    .and_then(|t| t.get(usize::from(index)).copied())
                    .unwrap_or(255);
                rgba.extend_from_slice(&[entry[0], entry[1], entry[2], alpha]);
            }
        }
        4 => {
            for px in pixels.chunks_exact(2) {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        6 => rgba.extend_from_slice(pixels),
        _ => return Err(png_err("unsupported color type")),
    }
    if rgba.len() != pixel_count * 4 {
        return Err(png_err("decoded pixel buffer size mismatch"));
    }
    Ok(rgba)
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
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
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

        // Unsupported bit depth (16-bit IHDR).
        let mut ihdr16 = valid.clone();
        let ihdr_data_pos = 8 + 8;
        ihdr16[ihdr_data_pos + 8] = 16;
        // Recompute IHDR CRC so failure is due to bit depth, not CRC.
        let crc = crc32(&ihdr16[12..12 + 4 + 13]);
        ihdr16[12 + 4 + 13..12 + 4 + 13 + 4].copy_from_slice(&crc.to_be_bytes());
        assert!(decode_png(&ihdr16).is_err());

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
    }
}
