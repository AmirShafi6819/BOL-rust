//! Path-traversal-safe layered resource-pack resolver (`IMPL-009`, `IMPL-020`,
//! `IMPL-023`).
//!
//! A [`PackStack`] is an ordered list of [`PackLayer`]s, index `0` highest
//! priority. Layers can be:
//! - metadata-only entry lists ([`PackLayer::from_entries`], compatibility),
//! - directory-backed packs ([`PackLayer::from_dir`], canonical root
//!   confinement + symlink escape rejection at read time), or
//! - in-memory archives ([`PackLayer::from_archive`] /
//!   [`PackLayer::from_archive_bytes`] / [`PackLayer::from_archive_file`],
//!   parsed by [`crate::archive::PackArchive`]).
//!
//! Directory and archive layers additionally load an optional root
//! `manifest.json` (bounded to
//! [`crate::manifest::MAX_MANIFEST_JSON_BYTES`], traversal-safe) into
//! [`PackLayer::manifest`]. A missing manifest is allowed for simple packs;
//! a present manifest must parse and declare a `"resources"` module, otherwise
//! layer construction fails.
//!
//! [`PackStack::read`] / [`PackStack::read_bounded`] resolve a relative asset
//! path to the bytes from the highest-priority layer providing it.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::archive::PackArchive;
use crate::manifest::{MAX_MANIFEST_JSON_BYTES, PackManifest};
use crate::{AssetError, Result};

/// Maximum number of files indexed in one directory-backed pack layer.
pub const MAX_PACK_LAYER_FILES: usize = 32_768;
/// Default per-file read cap for [`PackLayer::read`] / [`PackStack::read`]
/// (`64 MiB`, matching the archive decompression cap).
pub const MAX_PACK_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Validates and normalizes a relative asset path, rejecting absolute paths,
/// backslashes, colons (Windows drive prefixes), percent-encoding, control bytes,
/// and parent (`..`) traversal escapes.
///
/// Filesystem-backed pack loaders MUST additionally verify canonical root
/// containment (`canonicalize()` + `starts_with` / `openat2` `RESOLVE_BENEATH`)
/// so symlinks cannot escape the pack directory.
pub fn normalize_relative_asset_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty()
        || raw.contains('\\')
        || raw.contains(':')
        || raw.contains('%')
        || raw.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return Err(AssetError::UnsafePath(raw.to_owned()));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(AssetError::UnsafePath(raw.to_owned()));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            _ => return Err(AssetError::UnsafePath(raw.to_owned())),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(AssetError::UnsafePath(raw.to_owned()));
    }
    Ok(clean)
}

#[derive(Debug, Clone)]
enum LayerSource {
    MetadataOnly {
        files: HashSet<PathBuf>,
    },
    Directory {
        root: PathBuf,
        files: HashSet<PathBuf>,
    },
    Memory {
        files: BTreeMap<PathBuf, Vec<u8>>,
    },
}

/// One resource-pack layer (metadata-only list, user directory, or in-memory
/// archive).
#[derive(Debug, Clone)]
pub struct PackLayer {
    /// Pack display name.
    pub name: String,
    source: LayerSource,
    manifest: Option<PackManifest>,
}

impl PackLayer {
    /// Creates a metadata-only pack layer from an iterator of relative asset
    /// paths, validating each path.
    ///
    /// This layer participates in [`PackStack::resolve`] (priority lookup) but
    /// provides no bytes to [`PackLayer::read`] / [`PackStack::read`], which
    /// report `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::UnsafePath`] if any entry contains traversal,
    /// an absolute prefix, or other rejected path syntax.
    pub fn from_entries(
        name: impl Into<String>,
        entries: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self> {
        let mut files = HashSet::new();
        for e in entries {
            files.insert(normalize_relative_asset_path(e.as_ref())?);
        }
        Ok(Self {
            name: name.into(),
            source: LayerSource::MetadataOnly { files },
            manifest: None,
        })
    }

    /// Opens a user-supplied resource-pack directory as a layer.
    ///
    /// The directory is canonicalized once; files are indexed up to
    /// [`MAX_PACK_LAYER_FILES`]. Reading a requested asset re-checks canonical
    /// containment so symlinks escaping the pack root return
    /// [`AssetError::UnsafePath`].
    ///
    /// If the root contains `manifest.json`, it is loaded bounded to
    /// [`MAX_MANIFEST_JSON_BYTES`] and validated as a resource-pack manifest
    /// (see [`PackLayer::manifest`]); absent manifests are allowed.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Io`] if the directory cannot be accessed/read or
    /// is not a directory, exceeds the file-index cap, and
    /// [`AssetError::UnsafePath`] for non-UTF-8 or unsafe file names (or a
    /// `manifest.json` escaping the pack root), plus manifest parse/validation
    /// errors for a present `manifest.json`.
    pub fn from_dir(name: impl Into<String>, pack_dir: &Path) -> Result<Self> {
        let root = std::fs::canonicalize(pack_dir).map_err(|e| {
            AssetError::Io(format!(
                "cannot access resource pack directory {}: {e}",
                pack_dir.display()
            ))
        })?;
        let metadata = std::fs::metadata(&root).map_err(|e| {
            AssetError::Io(format!("cannot stat resource pack {}: {e}", root.display()))
        })?;
        if !metadata.is_dir() {
            return Err(AssetError::Io(format!(
                "resource pack path {} is not a directory",
                root.display()
            )));
        }
        let mut files = HashSet::new();
        index_directory(&root, Path::new(""), &mut files)?;
        Self {
            name: name.into(),
            source: LayerSource::Directory { root, files },
            manifest: None,
        }
        .with_loaded_manifest()
    }

    /// Creates an in-memory layer from an already parsed archive.
    ///
    /// The archive's root `manifest.json`, if present, is loaded and validated
    /// like [`PackLayer::from_dir`].
    ///
    /// # Errors
    ///
    /// Returns manifest parse/validation errors for a present `manifest.json`
    /// and [`AssetError::Io`] if the manifest exceeds
    /// [`MAX_MANIFEST_JSON_BYTES`].
    pub fn from_archive(name: impl Into<String>, archive: PackArchive) -> Result<Self> {
        Self {
            name: name.into(),
            source: LayerSource::Memory {
                files: archive.into_entries(),
            },
            manifest: None,
        }
        .with_loaded_manifest()
    }

    /// Parses an in-memory `.mcpack`/`.zip` byte slice and wraps it as a layer.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`PackArchive::parse`] plus the manifest
    /// errors documented on [`PackLayer::from_archive`].
    pub fn from_archive_bytes(name: impl Into<String>, bytes: &[u8]) -> Result<Self> {
        let archive = PackArchive::parse(bytes)?;
        Self::from_archive(name, archive)
    }

    /// Reads and parses a `.mcpack`/`.zip` file from disk into an in-memory
    /// layer (nothing is extracted to disk).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`PackArchive::from_file`] plus the manifest
    /// errors documented on [`PackLayer::from_archive`].
    pub fn from_archive_file(name: impl Into<String>, path: &Path) -> Result<Self> {
        let archive = PackArchive::from_file(path)?;
        Self::from_archive(name, archive)
    }

    /// Parsed root `manifest.json` metadata, if this layer provides one.
    ///
    /// Metadata-only layers ([`PackLayer::from_entries`]) always return `None`.
    #[must_use]
    pub fn manifest(&self) -> Option<&PackManifest> {
        self.manifest.as_ref()
    }

    fn with_loaded_manifest(mut self) -> Result<Self> {
        let manifest = match self.read_bounded("manifest.json", MAX_MANIFEST_JSON_BYTES)? {
            Some(bytes) => {
                let manifest = PackManifest::parse_bytes(&bytes)?;
                if !manifest.is_resource_pack() {
                    return Err(AssetError::InvalidManifest(
                        "manifest.json has no \"resources\" module",
                    ));
                }
                Some(manifest)
            }
            None => None,
        };
        self.manifest = manifest;
        Ok(self)
    }

    /// Returns `true` if this layer provides the normalized asset path.
    #[must_use]
    pub fn contains(&self, normalized: &Path) -> bool {
        match &self.source {
            LayerSource::MetadataOnly { files } | LayerSource::Directory { files, .. } => {
                files.contains(normalized)
            }
            LayerSource::Memory { files } => files.contains_key(normalized),
        }
    }

    /// Number of indexed entries in this layer.
    #[must_use]
    pub fn entry_count(&self) -> usize {
        match &self.source {
            LayerSource::MetadataOnly { files } | LayerSource::Directory { files, .. } => {
                files.len()
            }
            LayerSource::Memory { files } => files.len(),
        }
    }

    /// Reads a raw relative asset path from this layer, bounded to
    /// [`MAX_PACK_FILE_BYTES`].
    ///
    /// Returns `Ok(None)` when this layer does not provide the path (or is a
    /// metadata-only layer).
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::UnsafePath`] for traversal paths or directory
    /// symlinks escaping the pack root, [`AssetError::Io`] for read failures
    /// or files larger than the cap.
    pub fn read(&self, raw_path: &str) -> Result<Option<Vec<u8>>> {
        self.read_bounded(raw_path, MAX_PACK_FILE_BYTES)
    }

    /// Like [`PackLayer::read`] but enforces an explicit per-file byte cap.
    ///
    /// # Errors
    ///
    /// Same as [`PackLayer::read`]; files exceeding `max_bytes` return
    /// [`AssetError::Io`].
    pub fn read_bounded(&self, raw_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        let normalized = normalize_relative_asset_path(raw_path)?;
        self.read_normalized_bounded(&normalized, max_bytes)
    }

    fn read_normalized_bounded(
        &self,
        normalized: &Path,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        match &self.source {
            LayerSource::MetadataOnly { .. } => Ok(None),
            LayerSource::Memory { files } => match files.get(normalized) {
                Some(bytes) => {
                    if bytes.len() > max_bytes {
                        return Err(AssetError::Io(format!(
                            "pack file {} exceeds size cap ({max_bytes} bytes)",
                            normalized.display()
                        )));
                    }
                    Ok(Some(bytes.clone()))
                }
                None => Ok(None),
            },
            LayerSource::Directory { root, files } => {
                if !files.contains(normalized) {
                    return Ok(None);
                }
                let candidate = root.join(normalized);
                let canonical = match std::fs::canonicalize(&candidate) {
                    Ok(path) => path,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => {
                        return Err(AssetError::Io(format!(
                            "cannot access pack asset {}: {e}",
                            candidate.display()
                        )));
                    }
                };
                if !canonical.starts_with(root) {
                    return Err(AssetError::UnsafePath(format!(
                        "pack asset {} resolves outside resource pack root",
                        normalized.display()
                    )));
                }
                let metadata = std::fs::metadata(&canonical).map_err(|e| {
                    AssetError::Io(format!(
                        "cannot stat pack asset {}: {e}",
                        canonical.display()
                    ))
                })?;
                if !metadata.is_file() {
                    return Err(AssetError::Io(format!(
                        "pack asset {} is not a regular file",
                        normalized.display()
                    )));
                }
                read_file_bounded(&canonical, max_bytes).map(Some)
            }
        }
    }
}

fn index_directory(root: &Path, relative: &Path, files: &mut HashSet<PathBuf>) -> Result<()> {
    let mut pending = vec![relative.to_path_buf()];
    while let Some(relative) = pending.pop() {
        let dir_path = if relative.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&relative)
        };
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir_path).map_err(|e| {
            AssetError::Io(format!(
                "cannot read resource pack directory {}: {e}",
                dir_path.display()
            ))
        })? {
            let entry = entry.map_err(|e| {
                AssetError::Io(format!(
                    "cannot read resource pack directory entry in {}: {e}",
                    dir_path.display()
                ))
            })?;
            entries.push(entry);
        }
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let rel = relative.join(entry.file_name());
            let rel_str = rel
                .to_str()
                .ok_or_else(|| AssetError::UnsafePath(rel.to_string_lossy().into_owned()))?;
            let normalized = normalize_relative_asset_path(rel_str)?;
            let metadata = std::fs::symlink_metadata(entry.path()).map_err(|e| {
                AssetError::Io(format!(
                    "cannot stat resource pack entry {}: {e}",
                    entry.path().display()
                ))
            })?;
            if metadata.is_dir() {
                pending.push(rel);
            } else {
                if files.len() >= MAX_PACK_LAYER_FILES {
                    return Err(AssetError::Io(format!(
                        "resource pack {} exceeds file count cap ({MAX_PACK_LAYER_FILES})",
                        root.display()
                    )));
                }
                files.insert(normalized);
            }
        }
    }
    Ok(())
}

fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let file = File::open(path)
        .map_err(|e| AssetError::Io(format!("cannot open pack file {}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| AssetError::Io(format!("cannot read pack file {}: {e}", path.display())))?;
    if bytes.len() > max_bytes {
        return Err(AssetError::Io(format!(
            "pack file {} exceeds size cap ({max_bytes} bytes)",
            path.display()
        )));
    }
    Ok(bytes)
}

/// Ordered resource-pack stack (index `0` has highest priority).
#[derive(Debug, Clone, Default)]
pub struct PackStack {
    layers: Vec<PackLayer>,
}

impl PackStack {
    /// Creates a new pack stack ordered highest-priority first.
    #[must_use]
    pub fn new(layers: Vec<PackLayer>) -> Self {
        Self { layers }
    }

    /// Returns the layers in priority order (highest priority first).
    #[must_use]
    pub fn layers(&self) -> &[PackLayer] {
        &self.layers
    }

    /// Number of layers in this stack.
    #[must_use]
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// Returns `true` if the stack has no layers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Resolves `raw_path` to the highest-priority layer providing it.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::UnsafePath`] if `raw_path` fails normalization.
    pub fn resolve(&self, raw_path: &str) -> Result<Option<&str>> {
        let norm = normalize_relative_asset_path(raw_path)?;
        Ok(self
            .layers
            .iter()
            .find(|l| l.contains(&norm))
            .map(|l| l.name.as_str()))
    }

    /// Reads `raw_path` from the highest-priority layer providing bytes for
    /// it, bounded to [`MAX_PACK_FILE_BYTES`].
    ///
    /// Metadata-only layers ([`PackLayer::from_entries`]) participate in
    /// [`PackStack::resolve`] but are transparently skipped when bytes are
    /// needed, so a lower layer with real contents can still supply the file.
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::UnsafePath`] for unsafe paths or escaping
    /// symlinks, and [`AssetError::Io`] for read failures or oversized files.
    pub fn read(&self, raw_path: &str) -> Result<Option<Vec<u8>>> {
        self.read_bounded(raw_path, MAX_PACK_FILE_BYTES)
    }

    /// Like [`PackStack::read`] but enforces an explicit per-file byte cap.
    ///
    /// # Errors
    ///
    /// Same as [`PackStack::read`]; files exceeding `max_bytes` return
    /// [`AssetError::Io`].
    pub fn read_bounded(&self, raw_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        let norm = normalize_relative_asset_path(raw_path)?;
        for layer in &self.layers {
            if !layer.contains(&norm) {
                continue;
            }
            if let Some(bytes) = layer.read_normalized_bounded(&norm, max_bytes)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png::crc32;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "bol-assets-stack-{name}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("create temp dir");
            Self { root }
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let path = self.root.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(path, bytes).expect("write temp file");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, contents) in entries {
            let offset = out.len() as u32;
            let crc = crc32(contents);
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(contents);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            central.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn resolves_by_priority_and_blocks_path_traversal() {
        let top = PackLayer::from_entries("override", ["textures/blocks/stone.png"]).unwrap();
        let base =
            PackLayer::from_entries("base", ["textures/blocks/stone.png", "texts/en_US.lang"])
                .unwrap();
        let stack = PackStack::new(vec![top, base]);
        assert_eq!(
            stack.resolve("textures/blocks/stone.png").unwrap(),
            Some("override")
        );
        assert_eq!(stack.resolve("texts/en_US.lang").unwrap(), Some("base"));
        assert!(stack.resolve("../secret.key").is_err());
        assert!(stack.resolve("/etc/passwd").is_err());
        assert!(stack.resolve("a\\b.png").is_err());
        // Metadata-only layers do not supply bytes.
        assert_eq!(stack.read("texts/en_US.lang").unwrap(), None);
    }

    #[test]
    fn directory_layers_read_with_priority_and_caps() {
        let top = TempDir::new("top");
        top.write("textures/blocks/stone.png", b"override-stone");
        let base = TempDir::new("base");
        base.write("textures/blocks/stone.png", b"base-stone");
        base.write("textures/blocks/sand.png", b"base-sand");

        let stack = PackStack::new(vec![
            PackLayer::from_dir("override", &top.root).unwrap(),
            PackLayer::from_dir("base", &base.root).unwrap(),
        ]);
        assert_eq!(stack.len(), 2);
        assert!(!stack.is_empty());
        assert_eq!(
            stack.read("textures/blocks/stone.png").unwrap().as_deref(),
            Some(&b"override-stone"[..])
        );
        assert_eq!(
            stack.read("textures/blocks/sand.png").unwrap().as_deref(),
            Some(&b"base-sand"[..])
        );
        assert_eq!(stack.read("textures/blocks/dirt.png").unwrap(), None);
        assert!(matches!(
            stack.read("../escape.png").unwrap_err(),
            AssetError::UnsafePath(_)
        ));
        assert!(matches!(
            stack
                .read_bounded("textures/blocks/stone.png", 4)
                .unwrap_err(),
            AssetError::Io(_)
        ));
        assert_eq!(
            stack.resolve("textures/blocks/sand.png").unwrap(),
            Some("base")
        );
        assert_eq!(stack.resolve("missing.png").unwrap(), None);
    }

    #[test]
    fn directory_layer_read_bounded_accepts_max_limit() {
        let pack = TempDir::new("maxcap");
        pack.write("textures/blocks/stone.png", b"stone-bytes");
        let layer = PackLayer::from_dir("maxcap", &pack.root).unwrap();
        assert_eq!(
            layer
                .read_bounded("textures/blocks/stone.png", usize::MAX)
                .unwrap()
                .as_deref(),
            Some(&b"stone-bytes"[..])
        );
    }

    #[test]
    fn directory_layer_rejects_symlink_escape_on_read() {
        #[cfg(unix)]
        {
            let pack = TempDir::new("symlink-pack");
            let outside = TempDir::new("symlink-outside");
            outside.write("secret.png", b"secret");
            std::fs::create_dir_all(pack.root.join("textures/blocks")).unwrap();
            std::os::unix::fs::symlink(
                outside.root.join("secret.png"),
                pack.root.join("textures/blocks/stone.png"),
            )
            .expect("create symlink");
            let layer = PackLayer::from_dir("escape", &pack.root).expect("indexes directory");
            let err = layer.read("textures/blocks/stone.png").unwrap_err();
            assert!(matches!(err, AssetError::UnsafePath(_)), "got {err:?}");
        }
    }

    #[test]
    fn archive_layers_resolve_in_memory_and_follow_priority() {
        let archive_bytes = store_zip(&[
            ("textures/blocks/stone.png", b"archive-stone"),
            ("texts/en_US.lang", b"lang"),
        ]);
        let layer = PackLayer::from_archive_bytes("mcpack", &archive_bytes).unwrap();
        let base = TempDir::new("base-under-archive");
        base.write("textures/blocks/stone.png", b"dir-stone");
        base.write("textures/blocks/sand.png", b"dir-sand");
        let stack = PackStack::new(vec![
            layer,
            PackLayer::from_dir("base", &base.root).unwrap(),
        ]);
        assert_eq!(stack.layers()[0].entry_count(), 2);
        assert_eq!(
            stack.read("textures/blocks/stone.png").unwrap().as_deref(),
            Some(&b"archive-stone"[..])
        );
        assert_eq!(
            stack.read("textures/blocks/sand.png").unwrap().as_deref(),
            Some(&b"dir-sand"[..])
        );
        assert_eq!(
            stack.read("texts/en_US.lang").unwrap().as_deref(),
            Some(&b"lang"[..])
        );
        assert_eq!(stack.resolve("texts/en_US.lang").unwrap(), Some("mcpack"));

        // Malformed archives are rejected when constructing the layer.
        assert!(matches!(
            PackLayer::from_archive_bytes("bad", b"not a zip").unwrap_err(),
            AssetError::Archive(_)
        ));
    }

    #[test]
    fn missing_directory_and_non_directory_errors() {
        let dir = TempDir::new("not-dir");
        let file = dir.root.join("file.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(matches!(
            PackLayer::from_dir("file", &file).unwrap_err(),
            AssetError::Io(_)
        ));
        assert!(matches!(
            PackLayer::from_dir("missing", &dir.root.join("nope")).unwrap_err(),
            AssetError::Io(_)
        ));
    }

    const VALID_MANIFEST: &[u8] = br#"{
        "format_version": 2,
        "header": {
            "name": "Stack Test Pack",
            "description": "fixture",
            "uuid": "11111111-1111-1111-1111-111111111111",
            "version": [1, 2, 3]
        },
        "modules": [{
            "type": "resources",
            "uuid": "22222222-2222-2222-2222-222222222222",
            "version": [1, 2, 3]
        }]
    }"#;

    #[test]
    fn directory_layer_loads_optional_manifest() {
        let with_manifest = TempDir::new("manifest-present");
        with_manifest.write("manifest.json", VALID_MANIFEST);
        with_manifest.write("textures/blocks/stone.png", b"png");
        let layer = PackLayer::from_dir("manifest-pack", &with_manifest.root).unwrap();
        let manifest = layer.manifest().expect("manifest.json must be parsed");
        assert_eq!(
            manifest,
            &PackManifest::parse_bytes(VALID_MANIFEST).unwrap()
        );
        assert_eq!(manifest.header.name, "Stack Test Pack");
        assert_eq!(manifest.header.version, [1, 2, 3]);
        assert_eq!(manifest.header.uuid, "11111111-1111-1111-1111-111111111111");
        assert_eq!(manifest.format_version, 2);
        assert!(manifest.is_resource_pack());
        assert_eq!(layer.entry_count(), 2);

        let without_manifest = TempDir::new("manifest-absent");
        without_manifest.write("textures/blocks/stone.png", b"png");
        let layer = PackLayer::from_dir("plain-pack", &without_manifest.root).unwrap();
        assert!(layer.manifest().is_none());
        assert_eq!(layer.entry_count(), 1);
    }

    #[test]
    fn directory_layer_rejects_invalid_manifests() {
        let malformed = TempDir::new("manifest-malformed");
        malformed.write("manifest.json", b"{broken json");
        let err = PackLayer::from_dir("malformed", &malformed.root).unwrap_err();
        assert!(matches!(err, AssetError::Json(_)), "got {err:?}");

        let no_resources = TempDir::new("manifest-data-only");
        no_resources.write(
            "manifest.json",
            br#"{
                "format_version": 2,
                "header": {
                    "name": "Data Only",
                    "uuid": "11111111-1111-1111-1111-111111111111",
                    "version": [1, 0, 0]
                },
                "modules": [{
                    "type": "data",
                    "uuid": "22222222-2222-2222-2222-222222222222",
                    "version": [1, 0, 0]
                }]
            }"#,
        );
        let err = PackLayer::from_dir("data-only", &no_resources.root).unwrap_err();
        assert!(
            matches!(err, AssetError::InvalidManifest(msg) if msg.contains("resources")),
            "got {err:?}"
        );

        let bad_uuid = TempDir::new("manifest-bad-uuid");
        bad_uuid.write(
            "manifest.json",
            br#"{
                "format_version": 2,
                "header": { "name": "Bad UUID", "uuid": "nope", "version": [1, 0, 0] },
                "modules": [{
                    "type": "resources",
                    "uuid": "22222222-2222-2222-2222-222222222222",
                    "version": [1, 0, 0]
                }]
            }"#,
        );
        let err = PackLayer::from_dir("bad-uuid", &bad_uuid.root).unwrap_err();
        assert!(matches!(err, AssetError::InvalidManifest(_)), "got {err:?}");

        let bad_version = TempDir::new("manifest-bad-version");
        bad_version.write(
            "manifest.json",
            br#"{
                "format_version": 3,
                "header": {
                    "name": "Bad Version",
                    "uuid": "11111111-1111-1111-1111-111111111111",
                    "version": [1, 0, 0]
                },
                "modules": [{
                    "type": "resources",
                    "uuid": "22222222-2222-2222-2222-222222222222",
                    "version": [1, 0, 0]
                }]
            }"#,
        );
        let err = PackLayer::from_dir("bad-version", &bad_version.root).unwrap_err();
        assert!(matches!(err, AssetError::InvalidManifest(_)), "got {err:?}");

        let non_utf8 = TempDir::new("manifest-non-utf8");
        non_utf8.write("manifest.json", &[0xFF, 0xFE, 0xFD]);
        let err = PackLayer::from_dir("non-utf8", &non_utf8.root).unwrap_err();
        assert!(matches!(err, AssetError::InvalidManifest(_)), "got {err:?}");
    }

    #[test]
    fn archive_layer_loads_manifest_and_rejects_invalid() {
        let zip = store_zip(&[
            ("manifest.json", VALID_MANIFEST),
            ("textures/blocks/stone.png", b"archive-stone"),
        ]);
        let layer = PackLayer::from_archive_bytes("manifest-mcpack", &zip).unwrap();
        let manifest = layer.manifest().expect("archive manifest parsed");
        assert_eq!(manifest.header.name, "Stack Test Pack");
        assert_eq!(layer.entry_count(), 2);

        let plain = store_zip(&[("textures/blocks/stone.png", b"archive-stone")]);
        let layer = PackLayer::from_archive_bytes("plain-mcpack", &plain).unwrap();
        assert!(layer.manifest().is_none());

        let malformed = store_zip(&[("manifest.json", b"not json")]);
        let err = PackLayer::from_archive_bytes("bad-mcpack", &malformed).unwrap_err();
        assert!(matches!(err, AssetError::Json(_)), "got {err:?}");

        let non_resource = store_zip(&[(
            "manifest.json",
            br#"{
                "format_version": 2,
                "header": {
                    "name": "No Resources",
                    "uuid": "11111111-1111-1111-1111-111111111111",
                    "version": [1, 0, 0]
                },
                "modules": []
            }"#,
        )]);
        let err = PackLayer::from_archive_bytes("no-resources", &non_resource).unwrap_err();
        assert!(matches!(err, AssetError::InvalidManifest(_)), "got {err:?}");
    }

    #[test]
    fn metadata_only_layer_has_no_manifest() {
        let layer = PackLayer::from_entries("meta", ["manifest.json"]).unwrap();
        assert!(layer.manifest().is_none());
        assert_eq!(layer.entry_count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn directory_layer_rejects_symlink_manifest_escape() {
        let pack = TempDir::new("symlink-manifest-pack");
        let outside = TempDir::new("symlink-manifest-outside");
        outside.write("outside-manifest.json", VALID_MANIFEST);
        std::os::unix::fs::symlink(
            outside.root.join("outside-manifest.json"),
            pack.root.join("manifest.json"),
        )
        .expect("create symlink");
        let err = PackLayer::from_dir("escape-manifest", &pack.root).unwrap_err();
        assert!(matches!(err, AssetError::UnsafePath(_)), "got {err:?}");
    }
}
