//! Bounded on-disk cache for verified resource-pack archives (`M1-007`).
//!
//! Entries are content-addressed by SHA-256 (`<64 lowercase hex>.mcpack`) under
//! a caller-provided cache root. Reads re-verify the full SHA-256 digest and
//! remove corrupt entries; writes are atomic (temp file + rename), reject
//! oversized entries before touching disk, and evict oldest entries so the
//! cache stays within entry-count and total-byte bounds. No pack assets are
//! bundled: only user/server-provided archives are stored.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::{AssetError, Result};

/// Default maximum size of one cached pack archive (256 MiB).
pub const DEFAULT_MAX_CACHE_ENTRY_BYTES: usize = 256 * 1024 * 1024;
/// Default maximum total bytes stored in one cache (512 MiB).
pub const DEFAULT_MAX_CACHE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Default maximum number of pack archives retained in one cache.
pub const DEFAULT_MAX_CACHE_ENTRIES: usize = 64;

const CACHE_EXTENSION: &str = ".mcpack";
const SHA256_HEX_LEN: usize = 64;

/// Information about a pack stored in (or reused from) [`PackCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPackInfo {
    /// Lowercase hexadecimal SHA-256 digest of the archive bytes.
    pub sha256: String,
    /// Canonical path of the cached `<sha256>.mcpack` file.
    pub path: PathBuf,
    /// Archive byte length.
    pub size: u64,
    /// `true` when an existing verified cache entry was reused without rewriting.
    pub reused: bool,
}

/// Bounded content-addressed on-disk resource-pack cache.
#[derive(Debug, Clone)]
pub struct PackCache {
    root: PathBuf,
    max_entry_bytes: usize,
    max_total_bytes: u64,
    max_entries: usize,
}

impl PackCache {
    /// Opens (creating if needed) a cache at `root` with default bounds.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Cache`] if `root` cannot be created or is not a
    /// directory.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Self::with_limits(
            root,
            DEFAULT_MAX_CACHE_ENTRY_BYTES,
            DEFAULT_MAX_CACHE_TOTAL_BYTES,
            DEFAULT_MAX_CACHE_ENTRIES,
        )
    }

    /// Opens (creating if needed) a cache with explicit bounds.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Cache`] if a limit is zero, `max_entry_bytes`
    /// exceeds `max_total_bytes`, or `root` cannot be created/canonicalized as
    /// a directory.
    pub fn with_limits(
        root: impl Into<PathBuf>,
        max_entry_bytes: usize,
        max_total_bytes: u64,
        max_entries: usize,
    ) -> Result<Self> {
        if max_entry_bytes == 0 {
            return Err(AssetError::Cache(
                "max_entry_bytes must be greater than zero".to_owned(),
            ));
        }
        if max_total_bytes == 0 {
            return Err(AssetError::Cache(
                "max_total_bytes must be greater than zero".to_owned(),
            ));
        }
        if max_entry_bytes as u64 > max_total_bytes {
            return Err(AssetError::Cache(
                "max_entry_bytes exceeds max_total_bytes".to_owned(),
            ));
        }
        if max_entries == 0 {
            return Err(AssetError::Cache(
                "max_entries must be greater than zero".to_owned(),
            ));
        }
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| {
            AssetError::Cache(format!("cannot create cache dir {}: {e}", root.display()))
        })?;
        let canonical = fs::canonicalize(&root)
            .map_err(|e| AssetError::Cache(format!("cannot resolve {}: {e}", root.display())))?;
        let metadata = fs::metadata(&canonical)
            .map_err(|e| AssetError::Cache(format!("cannot stat {}: {e}", canonical.display())))?;
        if !metadata.is_dir() {
            return Err(AssetError::Cache(format!(
                "cache path {} is not a directory",
                canonical.display()
            )));
        }
        Ok(Self {
            root: canonical,
            max_entry_bytes,
            max_total_bytes,
            max_entries,
        })
    }

    /// Canonical cache root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Maximum bytes accepted for a single archive.
    #[must_use]
    pub const fn max_entry_bytes(&self) -> usize {
        self.max_entry_bytes
    }

    /// Maximum total bytes retained across all entries.
    #[must_use]
    pub const fn max_total_bytes(&self) -> u64 {
        self.max_total_bytes
    }

    /// Maximum number of entries retained.
    #[must_use]
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Computes the lowercase hexadecimal SHA-256 digest of `data`.
    #[must_use]
    pub fn sha256_hex(data: &[u8]) -> String {
        let digest = Sha256::digest(data);
        let mut out = String::with_capacity(SHA256_HEX_LEN);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    /// Validates a digest string and maps it to a confined cache file path.
    fn entry_path(&self, sha256: &str) -> Result<PathBuf> {
        if sha256.len() != SHA256_HEX_LEN
            || !sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(AssetError::Cache(
                "expected 64 lowercase hexadecimal SHA-256 characters".to_owned(),
            ));
        }
        Ok(self.root.join(format!("{sha256}{CACHE_EXTENSION}")))
    }

    /// Loads and verifies a cached pack by its lowercase SHA-256 digest.
    ///
    /// Returns `Ok(None)` when no entry exists or an existing entry is corrupt
    /// (corrupt files are removed). Never follows a symlink as a cache entry.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Cache`] for an invalid digest or I/O failure.
    pub fn load_verified(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        let path = self.entry_path(sha256)?;
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(AssetError::Cache(format!(
                    "cannot inspect cache entry {}: {error}",
                    path.display()
                )));
            }
        };
        if metadata.file_type().is_symlink() {
            return Err(AssetError::Cache(format!(
                "refusing symlink cache entry {}",
                path.display()
            )));
        }
        if !metadata.file_type().is_file() {
            return Err(AssetError::Cache(format!(
                "cache entry {} is not a regular file",
                path.display()
            )));
        }
        if metadata.len() > self.max_entry_bytes as u64 {
            remove_entry(&path)?;
            return Ok(None);
        }
        let bytes = read_bounded(&path, self.max_entry_bytes)?;
        if Self::sha256_hex(&bytes) != sha256 {
            remove_entry(&path)?;
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    /// Verifies and stores `data`, reusing an existing valid cache entry when
    /// its SHA-256 matches.
    ///
    /// Evicts oldest entries as needed so the cache stays within its bounds.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Cache`] when `data` exceeds the per-entry limit,
    /// the entry cannot fit within the configured total/count bounds, or an
    /// I/O error occurs. Oversized data is rejected before touching disk.
    pub fn store(&self, data: &[u8]) -> Result<CachedPackInfo> {
        if data.len() > self.max_entry_bytes {
            return Err(AssetError::Cache(format!(
                "pack is {} bytes, exceeding per-entry cache limit {}",
                data.len(),
                self.max_entry_bytes
            )));
        }
        let sha256 = Self::sha256_hex(data);
        let path = self.entry_path(&sha256)?;
        if let Some(existing) = self.load_verified(&sha256)?
            && existing.len() == data.len()
        {
            // Refresh mtime so eviction approximates least-recently-used.
            let _ = OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(SystemTime::now()));
            return Ok(CachedPackInfo {
                sha256,
                path,
                size: data.len() as u64,
                reused: true,
            });
        }

        let file_name = format!("{sha256}{CACHE_EXTENSION}");
        self.evict_to_fit(data.len() as u64, &file_name)?;
        write_atomic(&self.root, &path, &sha256, data)?;
        Ok(CachedPackInfo {
            sha256,
            path,
            size: data.len() as u64,
            reused: false,
        })
    }

    fn evict_to_fit(&self, incoming_size: u64, incoming_name: &str) -> Result<()> {
        let mut entries: Vec<(SystemTime, String, u64, PathBuf)> = Vec::new();
        let read_dir = fs::read_dir(&self.root).map_err(|e| {
            AssetError::Cache(format!(
                "cannot read cache dir {}: {e}",
                self.root.display()
            ))
        })?;
        for entry in read_dir {
            let entry = entry.map_err(|e| {
                AssetError::Cache(format!(
                    "cannot read cache dir {}: {e}",
                    self.root.display()
                ))
            })?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name == incoming_name || !is_cache_file_name(name) {
                continue;
            }
            let path = entry.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(AssetError::Cache(format!(
                        "cannot inspect cache entry {}: {error}",
                        path.display()
                    )));
                }
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            entries.push((modified, name.to_owned(), metadata.len(), path));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut total: u64 = entries.iter().map(|entry| entry.2).sum();
        let mut count = entries.len();
        for (_, _, size, path) in entries {
            if total.saturating_add(incoming_size) <= self.max_total_bytes
                && count < self.max_entries
            {
                break;
            }
            remove_entry(&path)?;
            total = total.saturating_sub(size);
            count = count.saturating_sub(1);
        }
        if total.saturating_add(incoming_size) > self.max_total_bytes || count >= self.max_entries {
            return Err(AssetError::Cache(
                "pack does not fit within configured cache bounds".to_owned(),
            ));
        }
        Ok(())
    }
}

fn is_cache_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(CACHE_EXTENSION) else {
        return false;
    };
    stem.len() == SHA256_HEX_LEN
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| {
        AssetError::Cache(format!("cannot open cache entry {}: {e}", path.display()))
    })?;
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| {
            AssetError::Cache(format!("cannot read cache entry {}: {e}", path.display()))
        })?;
    if bytes.len() > max_bytes {
        return Err(AssetError::Cache(format!(
            "cache entry {} exceeds per-entry limit {max_bytes}",
            path.display()
        )));
    }
    Ok(bytes)
}

fn remove_entry(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(AssetError::Cache(format!(
            "cannot remove cache entry {}: {error}",
            path.display()
        ))),
    }
}

fn write_atomic(root: &Path, final_path: &Path, sha256: &str, data: &[u8]) -> Result<()> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp_name = format!(".tmp-{sha256}-{}-{nanos}", std::process::id());
    let temp_path = root.join(temp_name);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(AssetError::Cache(format!(
            "cannot write temp cache entry {}: {error}",
            temp_path.display()
        )));
    }
    if let Err(error) = fs::rename(&temp_path, final_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(AssetError::Cache(format!(
            "cannot commit cache entry {}: {error}",
            final_path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempCacheDir {
        root: PathBuf,
    }

    impl TempCacheDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "bol-assets-cache-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("create temp cache dir");
            Self { root }
        }
    }

    impl Drop for TempCacheDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn stores_loads_verifies_and_reuses_entries() {
        let dir = TempCacheDir::new("store");
        let cache = PackCache::with_limits(&dir.root, 1024, 4096, 8).expect("open cache");
        let data = b"synthetic clean-room pack bytes";
        let digest = PackCache::sha256_hex(data);
        assert_eq!(digest.len(), 64);
        assert!(cache.load_verified(&digest).unwrap().is_none());

        let stored = cache.store(data).expect("store");
        assert!(!stored.reused);
        assert_eq!(stored.sha256, digest);
        assert_eq!(stored.size, data.len() as u64);
        assert_eq!(stored.path, cache.root().join(format!("{digest}.mcpack")));
        assert_eq!(stored.path.parent(), Some(cache.root()));
        assert_eq!(cache.load_verified(&digest).unwrap(), Some(data.to_vec()));

        let reused = cache.store(data).expect("reuse");
        assert!(reused.reused);
        assert_eq!(reused.path, stored.path);

        // A corrupt cached entry is removed on load and repaired by store.
        fs::write(&stored.path, b"corrupted bytes").expect("corrupt cache file");
        assert!(cache.load_verified(&digest).unwrap().is_none());
        assert!(!stored.path.exists());
        let repaired = cache.store(data).expect("repair");
        assert!(!repaired.reused);
        assert_eq!(cache.load_verified(&digest).unwrap(), Some(data.to_vec()));
    }

    #[test]
    fn loads_entries_when_max_entry_limit_is_usize_max() {
        let dir = TempCacheDir::new("maxcap");
        let cache = PackCache::with_limits(&dir.root, usize::MAX, u64::MAX, 1).expect("open cache");
        let data = b"maximum-limit cache entry";
        let stored = cache.store(data).expect("store");
        assert_eq!(
            cache.load_verified(&stored.sha256).unwrap(),
            Some(data.to_vec())
        );
    }

    #[test]
    fn rejects_invalid_digests_oversized_entries_and_bad_limits() {
        let dir = TempCacheDir::new("bounds");
        assert!(PackCache::with_limits(&dir.root, 0, 100, 1).is_err());
        assert!(PackCache::with_limits(&dir.root, 8, 0, 1).is_err());
        assert!(PackCache::with_limits(&dir.root, 8, 4, 1).is_err());
        assert!(PackCache::with_limits(&dir.root, 8, 8, 0).is_err());

        let cache = PackCache::with_limits(&dir.root, 8, 32, 4).expect("open cache");
        assert!(cache.store(&[0u8; 9]).is_err());
        // No partial entry was written for the rejected oversized pack.
        assert_eq!(fs::read_dir(cache.root()).expect("read dir").count(), 0);
        for bad in ["", "abc", "../escape", &"G".repeat(64)] {
            assert!(cache.load_verified(bad).is_err(), "digest {bad:?}");
        }
        let missing = PackCache::sha256_hex(b"missing");
        assert!(cache.load_verified(&missing).unwrap().is_none());
    }

    #[test]
    fn evicts_entries_to_respect_total_bytes_and_entry_count() {
        let dir = TempCacheDir::new("evict");
        let count_cache = PackCache::with_limits(&dir.root, 16, 64, 1).expect("open count cache");
        let a = [1u8; 8];
        let b = [2u8; 8];
        let first = count_cache.store(&a).expect("store a");
        let second = count_cache.store(&b).expect("store b");
        assert!(!second.reused);
        assert!(!first.path.exists(), "max_entries=1 must evict older entry");
        assert!(count_cache.load_verified(&second.sha256).unwrap().is_some());
        assert_eq!(
            fs::read_dir(count_cache.root()).expect("read dir").count(),
            1
        );

        let size_dir = TempCacheDir::new("evict-size");
        let size_cache =
            PackCache::with_limits(&size_dir.root, 16, 24, 8).expect("open size cache");
        let a = [1u8; 12];
        let b = [2u8; 12];
        let c = [3u8; 12];
        let _ = size_cache.store(&a).expect("store a");
        let _ = size_cache.store(&b).expect("store b");
        let latest = size_cache.store(&c).expect("store c");
        let retained: Vec<u64> = fs::read_dir(size_cache.root())
            .expect("read dir")
            .map(|entry| entry.expect("entry").metadata().expect("meta").len())
            .collect();
        assert_eq!(retained.len(), 2);
        assert_eq!(retained.iter().sum::<u64>(), 24);
        assert!(size_cache.load_verified(&latest.sha256).unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_cache_entry() {
        use std::os::unix::fs::symlink;

        let dir = TempCacheDir::new("symlink");
        let outside = TempCacheDir::new("outside");
        let data = b"outside data";
        let digest = PackCache::sha256_hex(data);
        let target = outside.root.join("target.mcpack");
        fs::write(&target, data).expect("write target");
        let cache = PackCache::with_limits(&dir.root, 1024, 4096, 4).expect("open cache");
        symlink(&target, cache.root().join(format!("{digest}.mcpack"))).expect("symlink");
        assert!(cache.load_verified(&digest).is_err());
    }
}
