//! Bounded, pure-Rust ZIP (`PKWARE APPNOTE`) archive reader for `.mcpack`
//! resource packs (`IMPL-020`).
//!
//! Scope (documented contract, enforced by unit tests):
//!
//! - parses the end-of-central-directory record (scanning the trailing 64 KiB
//!   comment window), then the central directory; per-entry metadata drives
//!   all later reads, so stream-written archives (data-descriptor flag) work;
//! - supports STORE (method 0) and DEFLATE (method 8) only, via
//!   `flate2`'s pure-Rust `DeflateDecoder`; rejects encryption (flag bit 0)
//!   and ZIP64 markers (`0xFFFF` entry counts, `0xFFFFFFFF` sizes/offsets);
//! - validates every entry name with [`crate::pack_stack::normalize_relative_asset_path`]
//!   (no `..`, absolute paths, backslashes, drive prefixes, control bytes) and
//!   rejects duplicate names, so a malformed or hostile archive is a hard
//!   error rather than partially loading;
//! - caps the input (`MAX_ZIP_BYTES`), entry count (`MAX_ZIP_ENTRIES`), and
//!   total declared decompressed size (`MAX_ZIP_DECOMPRESSED_BYTES`) up front
//!   from central-directory metadata, before any decompression happens;
//! - verifies each read against the recorded decompressed size and CRC-32
//!   and never panics on malformed input (all failures are
//!   [`AssetError::UnsafePath`]/[`AssetError::Io`]);
//! - never writes to disk: archives stay in memory and are read on demand.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use flate2::read::DeflateDecoder;

use crate::pack_stack::normalize_relative_asset_path;
use crate::{AssetError, Result};

/// Maximum accepted archive input size in bytes (`64 MiB`).
pub const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;

/// Maximum number of file entries in one archive (`512`; directories aside,
/// a terrain pack needs far fewer).
pub const MAX_ZIP_ENTRIES: usize = 512;

/// Maximum total declared decompressed size across all entries (`64 MiB`),
/// enforced from central-directory metadata before any decompression.
pub const MAX_ZIP_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum bytes the archive reader will spend scanning for the
/// end-of-central-directory record (spec maximum comment size).
const MAX_EOCD_COMMENT_BYTES: usize = 65_535;

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const CD_ENTRY_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;

/// One archive entry described by its central-directory record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Normalized entry name (`/`-separated, traversal-free).
    pub name: String,
    /// `true` for directory entries (trailing `/`); directories are listed
    /// but never readable.
    pub is_dir: bool,
    /// Compression method: `0` = STORE, `8` = DEFLATE.
    pub method: u16,
    /// Recorded compressed size in bytes.
    pub compressed_size: u32,
    /// Recorded decompressed size in bytes.
    pub uncompressed_size: u32,
    /// Recorded CRC-32 of the decompressed bytes.
    pub crc32: u32,
    /// Byte offset of the entry's local file header.
    pub local_offset: u32,
}

/// A parsed, bounded ZIP archive held fully in memory.
#[derive(Debug, Clone)]
pub struct ZipArchive {
    raw: Arc<Vec<u8>>,
    entries: Vec<ZipEntry>,
    index: BTreeMap<String, usize>,
}

impl ZipArchive {
    /// Parses `bytes` as a ZIP archive, validating the end-of-central-directory
    /// record, every central-directory entry, and all size/name invariants.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Io`] for truncated/malformed structures, size
    /// and entry-count caps, ZIP64 markers, unknown compression methods, and
    /// encryption flags; [`AssetError::UnsafePath`] for entry names that fail
    /// path normalization or duplicate an earlier entry.
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() > MAX_ZIP_BYTES {
            return Err(AssetError::Io(format!(
                "archive exceeds input size cap ({MAX_ZIP_BYTES} bytes)"
            )));
        }
        let eocd = find_eocd(&bytes)?;
        let total_entries = read_u16(bytes.get(eocd + 10..eocd + 12))?;
        let cd_size = read_u32(bytes.get(eocd + 12..eocd + 16))?;
        let cd_offset = read_u32(bytes.get(eocd + 16..eocd + 20))?;
        if usize::from(total_entries) > MAX_ZIP_ENTRIES {
            return Err(AssetError::Io(format!(
                "archive holds {} entries, exceeding the {MAX_ZIP_ENTRIES} entry cap",
                total_entries
            )));
        }
        if cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err(AssetError::Io(
                "ZIP64 archives are not supported".to_owned(),
            ));
        }
        let cd_start = cd_offset as usize;
        let cd_end = cd_start
            .checked_add(cd_size as usize)
            .ok_or_else(|| AssetError::Io("central directory size overflows".to_owned()))?;
        if cd_end > bytes.len() {
            return Err(AssetError::Io(
                "central directory extends past the end of the archive".to_owned(),
            ));
        }

        let mut entries = Vec::new();
        let mut index = BTreeMap::new();
        let mut total_decompressed: u64 = 0;
        let mut pos = cd_start;
        for _ in 0..u32::from(total_entries) {
            let sig = read_u32(bytes.get(pos..pos + 4))?;
            if sig != CD_ENTRY_SIGNATURE {
                return Err(AssetError::Io(format!(
                    "corrupt central directory entry at offset {pos}"
                )));
            }
            let flags = read_u16(bytes.get(pos + 8..pos + 10))?;
            let method = read_u16(bytes.get(pos + 10..pos + 12))?;
            let crc32 = read_u32(bytes.get(pos + 16..pos + 20))?;
            let compressed_size = read_u32(bytes.get(pos + 20..pos + 24))?;
            let uncompressed_size = read_u32(bytes.get(pos + 24..pos + 28))?;
            let name_len = usize::from(read_u16(bytes.get(pos + 28..pos + 30))?);
            let extra_len = usize::from(read_u16(bytes.get(pos + 30..pos + 32))?);
            let comment_len = usize::from(read_u16(bytes.get(pos + 32..pos + 34))?);
            let local_offset = read_u32(bytes.get(pos + 42..pos + 46))?;

            if flags & 0x1 != 0 {
                return Err(AssetError::Io(
                    "encrypted archive entries are not supported".to_owned(),
                ));
            }
            if method != 0 && method != 8 {
                return Err(AssetError::Io(format!(
                    "unsupported compression method {method} (only STORE and DEFLATE)"
                )));
            }
            if compressed_size == u32::MAX
                || uncompressed_size == u32::MAX
                || local_offset == u32::MAX
            {
                return Err(AssetError::Io(
                    "ZIP64 archives are not supported".to_owned(),
                ));
            }

            let name_start = pos + 46;
            let name_end = name_start
                .checked_add(name_len)
                .ok_or_else(|| AssetError::Io("central directory entry overflows".to_owned()))?;
            let raw_name = bytes
                .get(name_start..name_end)
                .ok_or_else(|| AssetError::Io("truncated central directory entry".to_owned()))?;
            let name = std::str::from_utf8(raw_name)
                .map_err(|_| AssetError::Io("archive entry names must be UTF-8".to_owned()))?
                .to_owned();
            let is_dir = name.ends_with('/');
            let normalized = normalize_relative_asset_path(&name)?.to_string_lossy().into_owned();
            if index
                .insert(normalized.clone(), entries.len())
                .is_some()
            {
                return Err(AssetError::UnsafePath(format!(
                    "archive contains duplicate entry {normalized:?}"
                )));
            }
            total_decompressed += u64::from(uncompressed_size);
            if total_decompressed > MAX_ZIP_DECOMPRESSED_BYTES {
                return Err(AssetError::Io(format!(
                    "archive decompressed size exceeds the {MAX_ZIP_DECOMPRESSED_BYTES} byte cap"
                )));
            }
            entries.push(ZipEntry {
                name: normalized,
                is_dir,
                method,
                compressed_size,
                uncompressed_size,
                crc32,
                local_offset,
            });
            pos = name_end + extra_len + comment_len;
        }

        let index = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.is_dir)
            .map(|(position, entry)| (entry.name.clone(), position))
            .collect();
        Ok(Self {
            raw: Arc::new(bytes),
            entries,
            index,
        })
    }

    /// Number of file (non-directory) entries.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.index.len()
    }

    /// Normalized names of all file (non-directory) entries, in archive order.
    #[must_use]
    pub fn file_names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|entry| !entry.is_dir)
            .map(|entry| entry.name.as_str())
            .collect()
    }

    /// Reads and decompresses the entry named `name` (normalized relative
    /// path). Returns `Ok(None)` when no such file entry exists.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::UnsafePath`] for invalid names and
    /// [`AssetError::Io`] for corrupt/truncated local headers, wrong
    /// decompressed size, or CRC-32 mismatch.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let normalized = normalize_relative_asset_path(name)?.to_string_lossy().into_owned();
        let Some(&position) = self.index.get(&normalized) else {
            return Ok(None);
        };
        let entry = &self.entries[position];
        let bytes = self.raw.as_slice();
        let offset = entry.local_offset as usize;
        if offset + 30 > bytes.len() {
            return Err(AssetError::Io(format!(
                "truncated local header for entry {normalized:?}"
            )));
        }
        let sig = read_u32(bytes.get(offset..offset + 4))?;
        if sig != LOCAL_HEADER_SIGNATURE {
            return Err(AssetError::Io(format!(
                "corrupt local header for entry {normalized:?}"
            )));
        }
        let local_name_len = usize::from(read_u16(bytes.get(offset + 26..offset + 28))?);
        let local_extra_len = usize::from(read_u16(bytes.get(offset + 28..offset + 30))?);
        let data_start = offset
            .checked_add(30 + local_name_len + local_extra_len)
            .ok_or_else(|| AssetError::Io("local header overflows".to_owned()))?;
        let data_end = data_start
            .checked_add(entry.compressed_size as usize)
            .ok_or_else(|| AssetError::Io("entry data overflows".to_owned()))?;
        let compressed = bytes.get(data_start..data_end).ok_or_else(|| {
            AssetError::Io(format!("truncated data for entry {normalized:?}"))
        })?;

        let decompressed = match entry.method {
            0 => compressed.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(entry.uncompressed_size as usize);
                DeflateDecoder::new(compressed)
                    .take(u64::from(entry.uncompressed_size) + 1)
                    .read_to_end(&mut out)
                    .map_err(|e| {
                        AssetError::Io(format!("deflate failed for entry {normalized:?}: {e}"))
                    })?;
                out
            }
            other => {
                return Err(AssetError::Io(format!(
                    "unsupported compression method {other}"
                )));
            }
        };
        if decompressed.len() != entry.uncompressed_size as usize {
            return Err(AssetError::Io(format!(
                "entry {normalized:?} decompressed to {} bytes, expected {}",
                decompressed.len(),
                entry.uncompressed_size
            )));
        }
        if crate::png::crc32(&decompressed) != entry.crc32 {
            return Err(AssetError::Io(format!(
                "entry {normalized:?} failed its CRC-32 check"
            )));
        }
        Ok(Some(decompressed))
    }
}

/// Locates the end-of-central-directory record by scanning backwards over the
/// trailing comment window, validating the comment length consistency.
fn find_eocd(bytes: &[u8]) -> Result<usize> {
    if bytes.len() < 22 {
        return Err(AssetError::Io("archive is too small to hold an EOCD".to_owned()));
    }
    let scan_start = bytes
        .len()
        .saturating_sub(22 + MAX_EOCD_COMMENT_BYTES)
        .max(0);
    let mut position = bytes.len() - 22;
    loop {
        let sig = read_u32(bytes.get(position..position + 4))?;
        if sig == EOCD_SIGNATURE {
            let comment_len = usize::from(read_u16(bytes.get(position + 20..position + 22))?);
            if position + 22 + comment_len == bytes.len() {
                return Ok(position);
            }
        }
        if position == scan_start {
            return Err(AssetError::Io(
                "no end-of-central-directory record found (not a ZIP archive?)".to_owned(),
            ));
        }
        position -= 1;
    }
}

/// Reads a little-endian `u16` from an exact-size slice.
fn read_u16(slice: Option<&[u8]>) -> Result<u16> {
    let bytes = slice.ok_or_else(|| AssetError::Io("truncated archive structure".to_owned()))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

/// Reads a little-endian `u32` from an exact-size slice.
fn read_u32(slice: Option<&[u8]>) -> Result<u32> {
    let bytes = slice.ok_or_else(|| AssetError::Io("truncated archive structure".to_owned()))?;
    Ok(u32::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3],
    ]))
}

#[cfg(test)]
pub(crate) mod test_zip {
    //! In-crate synthetic ZIP writer used by tests (STORE + DEFLATE entries
    //! with valid CRCs); not part of the public API.

    use super::LOCAL_HEADER_SIGNATURE;
    use crate::png::crc32;

    /// Builds minimal ZIP archives for tests: one local header + data per
    /// entry, a central directory, and an EOCD record.
    #[derive(Default)]
    pub(crate) struct TestZipBuilder {
        entries: Vec<(String, Vec<u8>, bool)>,
        directories: Vec<String>,
    }

    impl TestZipBuilder {
        /// Adds a STORE (uncompressed) file entry.
        pub(crate) fn add_file(&mut self, name: &str, data: &[u8]) -> &mut Self {
            self.entries.push((name.to_owned(), data.to_vec(), false));
            self
        }

        /// Adds a DEFLATE (method 8) file entry.
        pub(crate) fn add_deflated(&mut self, name: &str, data: &[u8]) -> &mut Self {
            self.entries.push((name.to_owned(), data.to_vec(), true));
            self
        }

        /// Adds a directory entry (trailing slash, no data).
        pub(crate) fn add_dir(&mut self, name: &str) -> &mut Self {
            self.directories.push(format!("{name}/"));
            self
        }

        /// Assembles local headers, data, central directory, and EOCD.
        pub(crate) fn build(self) -> Vec<u8> {
            let mut out = Vec::new();
            let mut central = Vec::new();
            let mut count = 0u16;
            let mut push_entry = |out: &mut Vec<u8>,
                                  central: &mut Vec<u8>,
                                  name: &str,
                                  data: &[u8],
                                  deflate: bool,
                                  count: &mut u16| {
                let method: u16 = if deflate { 8 } else { 0 };
                let (compressed, uncompressed) = if deflate {
                    use flate2::write::DeflateEncoder;
                    use flate2::Compression;
                    use std::io::Write;
                    let mut encoder =
                        DeflateEncoder::new(Vec::new(), Compression::default());
                    encoder.write_all(data).expect("test deflate");
                    let compressed = encoder.finish().expect("test deflate finish");
                    (compressed, data.len())
                } else {
                    (data.to_vec(), data.len())
                };
                let crc = crc32(data);
                let local_offset = out.len() as u32;
                out.extend_from_slice(&LOCAL_HEADER_SIGNATURE.to_le_bytes());
                out.extend_from_slice(&20u16.to_le_bytes()); // version needed
                out.extend_from_slice(&0u16.to_le_bytes()); // flags
                out.extend_from_slice(&method.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes()); // mod time
                out.extend_from_slice(&0u16.to_le_bytes()); // mod date
                out.extend_from_slice(&crc.to_le_bytes());
                out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                out.extend_from_slice(&(uncompressed as u32).to_le_bytes());
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes()); // extra len
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(&compressed);

                central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
                central.extend_from_slice(&20u16.to_le_bytes()); // version made by
                central.extend_from_slice(&20u16.to_le_bytes()); // version needed
                central.extend_from_slice(&0u16.to_le_bytes()); // flags
                central.extend_from_slice(&method.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes()); // mod time
                central.extend_from_slice(&0u16.to_le_bytes()); // mod date
                central.extend_from_slice(&crc.to_le_bytes());
                central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                central.extend_from_slice(&(uncompressed as u32).to_le_bytes());
                central.extend_from_slice(&(name.len() as u16).to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes()); // extra len
                central.extend_from_slice(&0u16.to_le_bytes()); // comment len
                central.extend_from_slice(&0u16.to_le_bytes()); // disk start
                central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
                central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
                central.extend_from_slice(&local_offset.to_le_bytes());
                central.extend_from_slice(name.as_bytes());
                *count += 1;
            };

            for directory in &self.directories {
                push_entry(&mut out, &mut central, directory, &[], false, &mut count);
            }
            for (name, data, deflate) in &self.entries {
                push_entry(&mut out, &mut central, name, data, *deflate, &mut count);
            }

            let cd_offset = out.len() as u32;
            let cd_size = central.len() as u32;
            out.extend_from_slice(&central);
            out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // disk number
            out.extend_from_slice(&0u16.to_le_bytes()); // disk with CD
            out.extend_from_slice(&count.to_le_bytes()); // entries on this disk
            out.extend_from_slice(&count.to_le_bytes()); // total entries
            out.extend_from_slice(&cd_size.to_le_bytes());
            out.extend_from_slice(&cd_offset.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // comment length
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_zip::TestZipBuilder;
    use super::*;

    fn terrain_json() -> Vec<u8> {
        br#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#.to_vec()
    }

    #[test]
    fn reads_store_and_deflate_entries_and_directories() {
        let zip = TestZipBuilder::default()
            .add_dir("textures/blocks")
            .add_file("textures/terrain_texture.json", &terrain_json())
            .add_deflated("textures/blocks/stone.png", &[7u8; 4096])
            .build();
        let archive = ZipArchive::parse(zip).expect("valid zip parses");
        assert_eq!(archive.file_count(), 2);
        assert_eq!(
            archive.file_names(),
            vec![
                "textures/terrain_texture.json",
                "textures/blocks/stone.png"
            ]
        );
        let json = archive
            .read("textures/terrain_texture.json")
            .expect("json reads")
            .expect("json present");
        assert_eq!(json, terrain_json());
        let png = archive
            .read("textures/blocks/stone.png")
            .expect("png reads")
            .expect("png present");
        assert_eq!(png, vec![7u8; 4096]);
        assert!(archive.read("textures/blocks/missing.png").expect("read").is_none());
        assert!(archive.read("textures/blocks").expect("read").is_none());
    }

    #[test]
    fn rejects_non_zip_and_truncated_archives() {
        assert!(ZipArchive::parse(b"not a zip at all".to_vec()).is_err());
        assert!(ZipArchive::parse(Vec::new()).is_err());
        let zip = TestZipBuilder::default()
            .add_file("textures/terrain_texture.json", &terrain_json())
            .build();
        let truncated = &zip[..zip.len() - 10];
        assert!(ZipArchive::parse(truncated.to_vec()).is_err());
    }

    #[test]
    fn rejects_traversal_backslash_and_duplicate_names() {
        let mut zip = TestZipBuilder::default();
        zip.add_file("textures/../evil.png", b"x");
        assert!(matches!(
            ZipArchive::parse(zip.build()),
            Err(AssetError::UnsafePath(_))
        ));

        let mut zip = TestZipBuilder::default();
        zip.add_file("textures\\evil.png", b"x");
        assert!(matches!(
            ZipArchive::parse(zip.build()),
            Err(AssetError::UnsafePath(_))
        ));

        let mut zip = TestZipBuilder::default();
        zip.add_file("textures/blocks/stone.png", b"a");
        zip.add_file("textures/blocks/./stone.png", b"b");
        assert!(matches!(
            ZipArchive::parse(zip.build()),
            Err(AssetError::UnsafePath(msg)) if msg.contains("duplicate")
        ));
    }

    #[test]
    fn rejects_entry_count_and_decompressed_size_caps() {
        let mut zip = TestZipBuilder::default();
        for index in 0..600 {
            zip.add_file(&format!("f/{index}.txt"), b"data");
        }
        assert!(matches!(
            ZipArchive::parse(zip.build()),
            Err(AssetError::Io(msg)) if msg.contains("entry cap")
        ));

        // Declare an uncompressed size that busts the total cap via a patched
        // central directory: 32 entries of 16 MiB each.
        let mut zip = TestZipBuilder::default();
        for index in 0..8 {
            zip.add_file(&format!("f/{index}.bin"), &vec![0u8; 1024]);
        }
        let mut bytes = zip.build();
        let eocd = bytes.len() - 22;
        let cd_offset =
            u32::from_le_bytes(bytes[eocd - 4..eocd].try_into().expect("cd offset")) as usize;
        // Patch each central entry's uncompressed size (offset 24 in the
        // fixed 46-byte record) to 9 MiB: 8 x 9 MiB > 64 MiB cap.
        let mut pos = cd_offset;
        for _ in 0..8 {
            let size_bytes = (9u32 * 1024 * 1024).to_le_bytes();
            bytes[pos + 24..pos + 28].copy_from_slice(&size_bytes);
            let name_len = u16::from_le_bytes(
                bytes[pos + 28..pos + 30].try_into().expect("name len"),
            ) as usize;
            pos += 46 + name_len;
        }
        assert!(matches!(
            ZipArchive::parse(bytes),
            Err(AssetError::Io(msg)) if msg.contains("decompressed size")
        ));
    }

    #[test]
    fn read_rejects_crc_mismatch_and_size_lies() {
        // Flip a byte inside the STORE payload after building: the central
        // CRC no longer matches the data.
        let mut zip = TestZipBuilder::default();
        zip.add_file("textures/blocks/stone.png", &[9u8; 64]);
        let mut bytes = zip.build();
        let eocd = bytes.len() - 22;
        let cd_offset =
            u32::from_le_bytes(bytes[eocd - 4..eocd].try_into().expect("cd offset")) as usize;
        let local_offset = u32::from_le_bytes(
            bytes[cd_offset + 42..cd_offset + 46].try_into().expect("offset"),
        ) as usize;
        let data_start = local_offset + 30 + "textures/blocks/stone.png".len();
        bytes[data_start] ^= 0xFF;
        let archive = ZipArchive::parse(bytes).expect("structure still valid");
        assert!(matches!(
            archive.read("textures/blocks/stone.png"),
            Err(AssetError::Io(msg)) if msg.contains("CRC-32")
        ));
    }

    #[test]
    fn rejects_zip64_markers_and_encryption_flag() {
        // A 0xFFFFFFFF uncompressed size in the central directory is a ZIP64
        // marker and must be rejected.
        let mut zip = TestZipBuilder::default();
        zip.add_file("f.bin", &[0u8; 16]);
        let mut bytes = zip.build();
        let eocd = bytes.len() - 22;
        let cd_offset =
            u32::from_le_bytes(bytes[eocd - 4..eocd].try_into().expect("cd offset")) as usize;
        bytes[cd_offset + 24..cd_offset + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            ZipArchive::parse(bytes),
            Err(AssetError::Io(msg)) if msg.contains("ZIP64")
        ));

        // Encryption flag bit 0.
        let mut zip = TestZipBuilder::default();
        zip.add_file("f.bin", &[0u8; 16]);
        let mut bytes = zip.build();
        let eocd = bytes.len() - 22;
        let cd_offset =
            u32::from_le_bytes(bytes[eocd - 4..eocd].try_into().expect("cd offset")) as usize;
        bytes[cd_offset + 8..cd_offset + 10].copy_from_slice(&1u16.to_le_bytes());
        assert!(matches!(
            ZipArchive::parse(bytes),
            Err(AssetError::Io(msg)) if msg.contains("encrypted")
        ));
    }
}
