//! Bounded in-memory `.mcpack` / `.zip` resource-pack archive reader (`IMPL-020`).
//!
//! Reads DEFLATE or STORE (uncompressed) entries straight into memory without
//! writing to disk, enforcing strict size and entry-count caps, validating
//! CRCs, and rejecting traversal paths, encrypted entries, multi-disk archives,
//! and ZIP64 fields. Malformed input always returns [`AssetError::Archive`]
//! (or [`AssetError::UnsafePath`] for traversal entry names) instead of
//! panicking.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;

use crate::pack_stack::normalize_relative_asset_path;
use crate::png::crc32;
use crate::{AssetError, Result};

/// Maximum accepted compressed `.mcpack`/`.zip` input size (`64 MiB`).
pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum number of file entries accepted in one archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 512;
/// Maximum total decompressed size accepted across all entries (`64 MiB`).
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

const EOCD_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
const CENTRAL_SIGNATURE: &[u8; 4] = b"PK\x01\x02";
const LOCAL_SIGNATURE: &[u8; 4] = b"PK\x03\x04";
const EOCD_MIN_LEN: usize = 22;
const CENTRAL_HEADER_LEN: usize = 46;
const LOCAL_HEADER_LEN: usize = 30;

/// A fully parsed, in-memory resource-pack archive (entries keyed by
/// normalized relative asset path).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackArchive {
    entries: BTreeMap<PathBuf, Vec<u8>>,
}

impl PackArchive {
    /// Parses a ZIP archive from `bytes`, extracting STORE/DEFLATE entries
    /// into memory.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Archive`] for oversized archives, entry-count or
    /// decompressed-size cap violations, malformed central/local headers,
    /// unsupported compression methods, encrypted entries, ZIP64 markers,
    /// duplicate entry names, CRC mismatches, or size mismatches. Returns
    /// [`AssetError::UnsafePath`] if any entry name is absolute or contains
    /// traversal components.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(archive_err(format!(
                "archive size {} bytes exceeds cap ({MAX_ARCHIVE_BYTES} bytes)",
                bytes.len()
            )));
        }
        let eocd = find_eocd(bytes)
            .ok_or_else(|| archive_err("end of central directory record not found"))?;
        let disk_number = u16_le(bytes, eocd + 4)?;
        let cd_start_disk = u16_le(bytes, eocd + 6)?;
        let entries_on_disk = u16_le(bytes, eocd + 8)?;
        let entries_total = u16_le(bytes, eocd + 10)?;
        let cd_size = u32_le(bytes, eocd + 12)?;
        let cd_offset = u32_le(bytes, eocd + 16)?;
        if disk_number != 0 || cd_start_disk != 0 || entries_on_disk != entries_total {
            return Err(archive_err("multi-disk archives are not supported"));
        }
        if entries_total == 0xFFFF || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err(archive_err("ZIP64 archives are not supported"));
        }
        let entry_count = usize::from(entries_total);
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(archive_err(format!(
                "archive entry count {entry_count} exceeds cap ({MAX_ARCHIVE_ENTRIES})"
            )));
        }
        let cd_start = usize::try_from(cd_offset)
            .map_err(|_| archive_err("central directory offset out of range"))?;
        let cd_len = usize::try_from(cd_size)
            .map_err(|_| archive_err("central directory size out of range"))?;
        let cd_end = cd_start
            .checked_add(cd_len)
            .ok_or_else(|| archive_err("central directory range overflow"))?;
        if cd_end > eocd {
            return Err(archive_err("central directory overlaps end record"));
        }

        let mut entries = BTreeMap::new();
        let mut cursor = cd_start;
        let mut total_uncompressed = 0usize;
        for _ in 0..entry_count {
            if cursor
                .checked_add(CENTRAL_HEADER_LEN)
                .is_none_or(|end| end > cd_end)
            {
                return Err(archive_err("truncated central directory entry"));
            }
            if bytes.get(cursor..cursor + 4) != Some(CENTRAL_SIGNATURE) {
                return Err(archive_err("invalid central directory signature"));
            }
            let flags = u16_le(bytes, cursor + 8)?;
            let method = u16_le(bytes, cursor + 10)?;
            let crc_expected = u32_le(bytes, cursor + 16)?;
            let compressed_size = u32_le(bytes, cursor + 20)?;
            let uncompressed_size = u32_le(bytes, cursor + 24)?;
            let name_len = usize::from(u16_le(bytes, cursor + 28)?);
            let extra_len = usize::from(u16_le(bytes, cursor + 30)?);
            let entry_comment_len = usize::from(u16_le(bytes, cursor + 32)?);
            let disk_start = u16_le(bytes, cursor + 34)?;
            let local_offset = u32_le(bytes, cursor + 42)?;
            let name_start = cursor + CENTRAL_HEADER_LEN;
            let name_end = name_start
                .checked_add(name_len)
                .ok_or_else(|| archive_err("entry name length overflow"))?;
            let record_end = name_end
                .checked_add(extra_len)
                .and_then(|end| end.checked_add(entry_comment_len))
                .ok_or_else(|| archive_err("central directory record length overflow"))?;
            if record_end > cd_end {
                return Err(archive_err(
                    "central directory entry extends past directory",
                ));
            }
            let name_bytes = &bytes[name_start..name_end];
            let name = std::str::from_utf8(name_bytes)
                .map_err(|_| archive_err("entry name is not valid UTF-8"))?;
            cursor = record_end;

            if flags & (0x0001 | 0x0040 | 0x2000) != 0 {
                return Err(archive_err(format!(
                    "encrypted archive entry not supported: {name}"
                )));
            }
            if method != 0 && method != 8 {
                return Err(archive_err(format!(
                    "unsupported compression method {method} for entry {name}"
                )));
            }
            if compressed_size == u32::MAX
                || uncompressed_size == u32::MAX
                || local_offset == u32::MAX
                || disk_start == 0xFFFF
            {
                return Err(archive_err(format!(
                    "ZIP64 entry fields not supported: {name}"
                )));
            }
            if disk_start != 0 {
                return Err(archive_err(format!(
                    "multi-disk entry not supported: {name}"
                )));
            }

            // Validate directory entries too (a traversal directory must not
            // be silently skipped), but do not store them as readable files.
            let is_directory = name.ends_with('/');
            let normalized = if is_directory {
                let trimmed = name.trim_end_matches('/');
                if trimmed.is_empty() {
                    return Err(archive_err("absolute archive directory"));
                }
                normalize_relative_asset_path(trimmed)?;
                None
            } else {
                Some(normalize_relative_asset_path(name)?)
            };

            let uncompressed_len = uncompressed_size as usize;
            total_uncompressed = total_uncompressed
                .checked_add(uncompressed_len)
                .ok_or_else(|| archive_err("uncompressed size total overflow"))?;
            if total_uncompressed > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
                return Err(archive_err(format!(
                    "archive decompressed size exceeds cap ({MAX_ARCHIVE_UNCOMPRESSED_BYTES} bytes)"
                )));
            }

            let local = usize::try_from(local_offset)
                .map_err(|_| archive_err("local header offset out of range"))?;
            let local_end = local
                .checked_add(LOCAL_HEADER_LEN)
                .ok_or_else(|| archive_err("local header offset overflow"))?;
            if local_end > cd_start {
                return Err(archive_err(format!(
                    "truncated local header for entry {name}"
                )));
            }
            if bytes.get(local..local + 4) != Some(LOCAL_SIGNATURE) {
                return Err(archive_err(format!(
                    "invalid local header signature for {name}"
                )));
            }
            let local_flags = u16_le(bytes, local + 6)?;
            let local_method = u16_le(bytes, local + 8)?;
            let local_name_len = usize::from(u16_le(bytes, local + 26)?);
            let local_extra_len = usize::from(u16_le(bytes, local + 28)?);
            if local_flags & (0x0001 | 0x0040 | 0x2000) != 0 {
                return Err(archive_err(format!(
                    "encrypted archive entry not supported: {name}"
                )));
            }
            if (flags ^ local_flags) & 0x0008 != 0 {
                return Err(archive_err("inconsistent data descriptor flag"));
            }
            if flags & 0x0008 == 0
                && (u32_le(bytes, local + 14)? != crc_expected
                    || u32_le(bytes, local + 18)? != compressed_size
                    || u32_le(bytes, local + 22)? != uncompressed_size)
            {
                return Err(archive_err(format!(
                    "conflicting local size or CRC for {name}"
                )));
            }
            if local_method != method {
                return Err(archive_err(format!(
                    "local/central compression method mismatch for {name}"
                )));
            }
            let local_name_start = local + LOCAL_HEADER_LEN;
            let local_name_end = local_name_start
                .checked_add(local_name_len)
                .ok_or_else(|| archive_err("local name length overflow"))?;
            if local_name_end > bytes.len()
                || bytes.get(local_name_start..local_name_end) != Some(name_bytes)
            {
                return Err(archive_err(format!(
                    "local/central file name mismatch for {name}"
                )));
            }
            let data_start = local_name_end
                .checked_add(local_extra_len)
                .ok_or_else(|| archive_err("local extra length overflow"))?;
            let compressed_len = compressed_size as usize;
            let data_end = data_start
                .checked_add(compressed_len)
                .ok_or_else(|| archive_err("compressed data range overflow"))?;
            if data_end > cd_start {
                return Err(archive_err(format!("truncated data for entry {name}")));
            }
            let compressed = &bytes[data_start..data_end];

            let Some(normalized) = normalized else {
                // Directory entry: no content is stored.
                continue;
            };
            if entries.contains_key(&normalized) {
                return Err(archive_err(format!(
                    "duplicate archive entry: {}",
                    normalized.display()
                )));
            }
            let data = match method {
                0 => {
                    if compressed_size != uncompressed_size {
                        return Err(archive_err(format!(
                            "stored entry size mismatch for {name}"
                        )));
                    }
                    compressed.to_vec()
                }
                8 => inflate_entry(compressed, uncompressed_len, name)?,
                _ => unreachable!("method validated above"),
            };
            if crc32(&data) != crc_expected {
                return Err(archive_err(format!("CRC mismatch for entry {name}")));
            }
            entries.insert(normalized, data);
        }

        if cursor != cd_end {
            return Err(archive_err("central directory count and size disagree"));
        }
        Ok(Self { entries })
    }

    /// Reads and parses an archive file from disk without extracting it to disk.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Io`] if the file cannot be opened or read, or the
    /// same errors as [`PackArchive::parse`] if the contents are invalid.
    pub fn from_file(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| {
            AssetError::Io(format!(
                "cannot open resource pack archive {}: {e}",
                path.display()
            ))
        })?;
        let metadata = file.metadata().map_err(|e| {
            AssetError::Io(format!(
                "cannot stat resource pack archive {}: {e}",
                path.display()
            ))
        })?;
        if !metadata.is_file() {
            return Err(AssetError::Io(format!(
                "resource pack archive {} is not a regular file",
                path.display()
            )));
        }
        let limit = u64::try_from(MAX_ARCHIVE_BYTES).unwrap_or(u64::MAX);
        if metadata.len() > limit {
            return Err(archive_err(format!(
                "archive {} size {} bytes exceeds cap ({MAX_ARCHIVE_BYTES} bytes)",
                path.display(),
                metadata.len()
            )));
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes).map_err(|e| {
            AssetError::Io(format!(
                "cannot read resource pack archive {}: {e}",
                path.display()
            ))
        })?;
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(archive_err(format!(
                "archive {} exceeds cap ({MAX_ARCHIVE_BYTES} bytes)",
                path.display()
            )));
        }
        Self::parse(&bytes)
    }

    /// Number of file entries stored in the archive.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the archive has no file entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` if the archive contains the normalized entry path.
    #[must_use]
    pub fn contains(&self, normalized: &Path) -> bool {
        self.entries.contains_key(normalized)
    }

    /// Returns the bytes of a normalized entry path, if present.
    #[must_use]
    pub fn get(&self, normalized: &Path) -> Option<&[u8]> {
        self.entries.get(normalized).map(Vec::as_slice)
    }

    /// Iterates over `(normalized_path, contents)` entries in path order.
    pub fn iter(&self) -> impl Iterator<Item = (&Path, &[u8])> {
        self.entries
            .iter()
            .map(|(path, bytes)| (path.as_path(), bytes.as_slice()))
    }

    pub(crate) fn into_entries(self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.entries
    }
}

fn inflate_entry(compressed: &[u8], declared_len: usize, name: &str) -> Result<Vec<u8>> {
    let limit = u64::try_from(declared_len)
        .map_err(|_| archive_err("uncompressed length out of range"))?
        .checked_add(1)
        .ok_or_else(|| archive_err("uncompressed length overflow"))?;
    let decoder = DeflateDecoder::new(compressed);
    let mut out = Vec::new();
    decoder
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|e| archive_err(format!("deflate error for entry {name}: {e}")))?;
    if out.len() != declared_len {
        return Err(archive_err(format!(
            "decompressed size mismatch for entry {name}: expected {declared_len}, got {}",
            out.len()
        )));
    }
    Ok(out)
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < EOCD_MIN_LEN {
        return None;
    }
    let earliest = bytes.len().saturating_sub(EOCD_MIN_LEN + 0xFFFF);
    let latest = bytes.len() - EOCD_MIN_LEN;
    (earliest..=latest).rev().find(|&pos| {
        bytes.get(pos..pos + 4) == Some(EOCD_SIGNATURE)
            && u16_le(bytes, pos + 20)
                .is_ok_and(|n| pos + EOCD_MIN_LEN + usize::from(n) == bytes.len())
    })
}

fn u16_le(bytes: &[u8], offset: usize) -> Result<u16> {
    let raw = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| archive_err("truncated archive header"))?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_le(bytes: &[u8], offset: usize) -> Result<u32> {
    let raw = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| archive_err("truncated archive header"))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn archive_err(message: impl Into<String>) -> AssetError {
    AssetError::Archive(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    fn raw_deflate(data: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("deflate write");
        encoder.finish().expect("deflate finish")
    }

    /// Builds a minimal single-disk ZIP archive for tests. Each entry is
    /// `(name, contents, deflate?)`.
    fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, contents, use_deflate) in entries {
            let local_offset = out.len() as u32;
            let crc = crc32(contents);
            let (method, data): (u16, Vec<u8>) = if *use_deflate {
                (8, raw_deflate(contents))
            } else {
                (0, contents.to_vec())
            };
            out.extend_from_slice(LOCAL_SIGNATURE);
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);

            central.extend_from_slice(CENTRAL_SIGNATURE);
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // mod time
            central.extend_from_slice(&0u16.to_le_bytes()); // mod date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra len
            central.extend_from_slice(&0u16.to_le_bytes()); // comment len
            central.extend_from_slice(&0u16.to_le_bytes()); // disk start
            central.extend_from_slice(&0u16.to_le_bytes()); // int attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(EOCD_SIGNATURE);
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number
        out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    #[test]
    fn directory_entries_must_be_relative() {
        for name in ["/", "///"] {
            assert!(PackArchive::parse(&build_zip(&[(name, b"", false)])).is_err());
        }
        assert!(
            PackArchive::parse(&build_zip(&[("textures/", b"", false)]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn local_sizes_must_match_unless_a_descriptor_is_declared() {
        let valid = build_zip(&[("a", b"data", true)]);
        for offset in [6, 14, 18, 22] {
            let mut bytes = valid.clone();
            bytes[offset] ^= if offset == 6 { 8 } else { 1 };
            assert!(PackArchive::parse(&bytes).is_err());
        }
        let mut bytes = valid;
        let e = find_eocd(&bytes).unwrap();
        let cd = u32_le(&bytes, e + 16).unwrap() as usize;
        bytes[6] |= 8;
        bytes[cd + 8] |= 8;
        let descriptor = bytes[14..26].to_vec();
        bytes[14..26].fill(0);
        bytes[e + 16..e + 20].copy_from_slice(&((cd + 12) as u32).to_le_bytes());
        bytes.splice(cd..cd, descriptor);
        assert_eq!(PackArchive::parse(&bytes).unwrap().len(), 1);
    }

    #[test]
    fn entry_cannot_read_the_central_header_as_data() {
        let mut bytes = build_zip(&[("a", b"1", false)]);
        let e = find_eocd(&bytes).unwrap();
        let cd = u32_le(&bytes, e + 16).unwrap() as usize;
        bytes[28..30].copy_from_slice(&1u16.to_le_bytes());
        let hash = crc32(&bytes[cd..cd + 1]);
        bytes[14..18].copy_from_slice(&hash.to_le_bytes());
        bytes[cd + 16..cd + 20].copy_from_slice(&hash.to_le_bytes());
        assert!(PackArchive::parse(&bytes).is_err());
    }

    #[test]
    fn directory_records_cannot_be_hidden_by_a_short_count() {
        let mut bytes = build_zip(&[("a", b"a", false), ("b", b"b", false)]);
        let e = find_eocd(&bytes).unwrap();
        bytes[e + 8..e + 12].copy_from_slice(&[1, 0, 1, 0]);
        assert!(PackArchive::parse(&bytes).is_err());
    }

    #[test]
    fn signature_inside_zip_comment_preserves_files() {
        let mut bytes = build_zip(&[("a", b"data", false)]);
        let n = bytes.len();
        bytes[n - 2..].copy_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(EOCD_SIGNATURE);
        bytes.extend([0; 20]);
        assert_eq!(PackArchive::parse(&bytes).unwrap().len(), 1);
        bytes.pop();
        assert!(PackArchive::parse(&bytes).is_err());
    }

    #[test]
    fn parses_store_and_deflate_entries() {
        let archive_bytes = build_zip(&[
            (
                "textures/terrain_texture.json",
                br#"{"texture_data":{}}"#,
                false,
            ),
            (
                "textures/blocks/stone.png",
                b"deflated stone payload data",
                true,
            ),
            ("textures/", b"", false),
        ]);
        let archive = PackArchive::parse(&archive_bytes).expect("archive parses");
        assert_eq!(archive.len(), 2);
        assert!(!archive.is_empty());
        let json = Path::new("textures/terrain_texture.json");
        let png = Path::new("textures/blocks/stone.png");
        assert_eq!(archive.get(json), Some(&br#"{"texture_data":{}}"#[..]));
        assert_eq!(archive.get(png), Some(&b"deflated stone payload data"[..]));
        assert!(!archive.contains(Path::new("textures")));
        let listed: Vec<&Path> = archive.iter().map(|(path, _)| path).collect();
        assert_eq!(listed, vec![png, json]);
    }

    #[test]
    fn rejects_traversal_absolute_and_duplicate_entry_names() {
        for bad in [
            "../secret.key",
            "/etc/passwd",
            "textures/../../escape.png",
            "a\\b.png",
        ] {
            let bytes = build_zip(&[(bad, b"x", false)]);
            let err = PackArchive::parse(&bytes).unwrap_err();
            assert!(
                matches!(err, AssetError::UnsafePath(_)),
                "entry {bad}: expected UnsafePath, got {err:?}"
            );
        }
        let bytes = build_zip(&[("textures/../secret/key", b"x", false)]);
        assert!(matches!(
            PackArchive::parse(&bytes).unwrap_err(),
            AssetError::UnsafePath(_)
        ));
        let bytes = build_zip(&[("a.txt", b"1", false), ("a.txt", b"2", false)]);
        let err = PackArchive::parse(&bytes).unwrap_err();
        assert!(matches!(err, AssetError::Archive(_)), "got {err:?}");
    }

    #[test]
    fn rejects_truncated_bad_signature_and_crc_corruption() {
        let valid = build_zip(&[("a.txt", b"hello", false)]);
        // Truncation at every prefix must error without panicking.
        for len in 0..valid.len() {
            assert!(PackArchive::parse(&valid[..len]).is_err(), "prefix {len}");
        }
        // Corrupt stored contents -> CRC mismatch.
        let mut corrupt = valid.clone();
        let data_pos = corrupt
            .windows(5)
            .position(|w| w == b"hello")
            .expect("stored payload present");
        corrupt[data_pos] = b'X';
        let err = PackArchive::parse(&corrupt).unwrap_err();
        assert!(matches!(err, AssetError::Archive(_)), "got {err:?}");

        // Corrupt central directory signature.
        let mut bad_sig = valid.clone();
        let cd_offset = find_eocd(&bad_sig)
            .map(|e| u32_le(&bad_sig, e + 16).unwrap() as usize)
            .unwrap();
        bad_sig[cd_offset] = b'X';
        assert!(PackArchive::parse(&bad_sig).is_err());
    }

    #[test]
    fn rejects_encrypted_unsupported_method_and_zip64_markers() {
        let valid = build_zip(&[("a.txt", b"hello", false)]);
        let eocd = find_eocd(&valid).unwrap();
        let cd_offset = u32_le(&valid, eocd + 16).unwrap() as usize;

        // Encrypted bit in central directory.
        let mut encrypted = valid.clone();
        encrypted[cd_offset + 8] |= 1;
        let err = PackArchive::parse(&encrypted).unwrap_err();
        assert!(format!("{err}").contains("encrypted"), "got {err:?}");

        // Unsupported compression method (e.g. 12 bzip2).
        let mut bad_method = valid.clone();
        bad_method[cd_offset + 10..cd_offset + 12].copy_from_slice(&12u16.to_le_bytes());
        let err = PackArchive::parse(&bad_method).unwrap_err();
        assert!(
            format!("{err}").contains("compression method"),
            "got {err:?}"
        );

        // ZIP64 local-offset marker.
        let mut zip64 = valid.clone();
        zip64[cd_offset + 42..cd_offset + 46].copy_from_slice(&u32::MAX.to_le_bytes());
        let err = PackArchive::parse(&zip64).unwrap_err();
        assert!(format!("{err}").contains("ZIP64"), "got {err:?}");

        // ZIP64 entry count marker in EOCD.
        let mut count64 = valid.clone();
        count64[eocd + 8..eocd + 10].copy_from_slice(&0xFFFFu16.to_le_bytes());
        count64[eocd + 10..eocd + 12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let err = PackArchive::parse(&count64).unwrap_err();
        assert!(format!("{err}").contains("ZIP64"), "got {err:?}");
    }

    #[test]
    fn enforces_entry_count_and_decompressed_size_caps() {
        let names: Vec<String> = (0..=MAX_ARCHIVE_ENTRIES)
            .map(|i| format!("f{i:04}.txt"))
            .collect();
        let entries: Vec<(&str, &[u8], bool)> = names
            .iter()
            .map(|name| (name.as_str(), &b""[..], false))
            .collect();
        let bytes = build_zip(&entries);
        let err = PackArchive::parse(&bytes).unwrap_err();
        assert!(format!("{err}").contains("entry count"), "got {err:?}");

        // A single entry declaring >64 MiB uncompressed is rejected before
        // decompression (no large allocation needed).
        let mut big = build_zip(&[("big.bin", b"x", true)]);
        let eocd = find_eocd(&big).unwrap();
        let cd_offset = u32_le(&big, eocd + 16).unwrap() as usize;
        let over = (MAX_ARCHIVE_UNCOMPRESSED_BYTES as u32) + 1;
        big[cd_offset + 24..cd_offset + 28].copy_from_slice(&over.to_le_bytes());
        let err = PackArchive::parse(&big).unwrap_err();
        assert!(
            format!("{err}").contains("decompressed size"),
            "got {err:?}"
        );

        // Declared small but actual deflate stream expands beyond declared
        // size: bounded inflate stops and reports a mismatch.
        let mut lie = build_zip(&[("lie.bin", &[b'A'; 4096], true)]);
        let eocd = find_eocd(&lie).unwrap();
        let cd_offset = u32_le(&lie, eocd + 16).unwrap() as usize;
        lie[cd_offset + 24..cd_offset + 28].copy_from_slice(&8u32.to_le_bytes());
        lie[22..26].copy_from_slice(&8u32.to_le_bytes());
        let err = PackArchive::parse(&lie).unwrap_err();
        assert!(matches!(err, AssetError::Archive(_)), "got {err:?}");
    }

    #[test]
    fn rejects_oversized_archive_input() {
        let oversized = vec![0u8; MAX_ARCHIVE_BYTES + 1];
        let err = PackArchive::parse(&oversized).unwrap_err();
        assert!(format!("{err}").contains("exceeds cap"), "got {err:?}");
    }
}
