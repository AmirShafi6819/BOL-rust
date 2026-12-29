//! Path-traversal-safe layered resource-pack resolver (`IMPL-020`).
//!
//! A [`PackStack`] orders pack layers highest-priority first. Layers can be
//! metadata-only ([`PackLayer::from_entries`], existing behavior), real
//! directories ([`PackLayer::from_directory`], reads confined to the
//! canonicalized root), or in-memory `.mcpack`/ZIP archives
//! ([`PackLayer::from_archive`], entries validated by
//! [`crate::archive::ZipArchive`]). [`PackStack::read`] returns the bytes of
//! the highest-priority layer providing the path.

use crate::archive::ZipArchive;
use crate::{AssetError, Result};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Maximum size of one file read from a pack layer (`16 MiB`); the atlas
/// loader applies its tighter per-format caps on top of this.
pub const MAX_PACK_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum files listed in one directory layer and maximum recursion depth
/// for the bounded directory walk.
const MAX_DIRECTORY_FILES: usize = 512;
const MAX_DIRECTORY_DEPTH: usize = 16;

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

/// Where a pack layer's bytes come from.
#[derive(Debug, Clone)]
pub enum PackLayerSource {
    /// Metadata only (no readable bytes; [`PackStack::read`] errors if such a
    /// layer is asked for bytes).
    None,
    /// A canonicalized directory on disk; reads are confined to it.
    Directory(PathBuf),
    /// An in-memory `.mcpack`/ZIP archive parsed by [`ZipArchive`].
    Archive(ZipArchive),
}

/// One indexed pack layer (user-supplied directory, archive, or metadata list).
#[derive(Debug, Clone)]
pub struct PackLayer {
    /// Pack display name.
    pub name: String,
    /// Normalized relative asset paths present in this layer.
    files: HashSet<PathBuf>,
    /// Where the layer's bytes come from.
    source: PackLayerSource,
}

impl PackLayer {
    /// Creates a pack layer from an iterator of relative asset paths, validating each path.
    ///
    /// The layer has no readable source ([`PackLayerSource::None`]); use
    /// [`PackLayer::from_directory`] or [`PackLayer::from_archive`] for real data.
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
            files,
            source: PackLayerSource::None,
        })
    }

    /// Creates a readable layer from a resource-pack directory.
    ///
    /// The directory is canonicalized and walked (bounded to
    /// [`MAX_DIRECTORY_FILES`] files / [`MAX_DIRECTORY_DEPTH`] depth); every
    /// listed relative path is validated with
    /// [`normalize_relative_asset_path`]. Later reads re-canonicalize each
    /// file and reject anything escaping the root (symlink escape -> hard
    /// error), so the listing cannot be abused to leave the pack.
    ///
    /// # Errors
    ///
    /// [`AssetError::Io`] when the path is missing/not a directory/unreadable
    /// or the walk exceeds its bounds; [`AssetError::UnsafePath`] when a
    /// filename cannot be normalized.
    pub fn from_directory(name: impl Into<String>, dir: &Path) -> Result<Self> {
        let root = std::fs::canonicalize(dir).map_err(|e| {
            AssetError::Io(format!("cannot access pack directory {}: {e}", dir.display()))
        })?;
        if !root.is_dir() {
            return Err(AssetError::Io(format!(
                "pack path {} is not a directory",
                root.display()
            )));
        }
        let mut files = HashSet::new();
        walk_directory(&root, &root, 0, &mut files)?;
        Ok(Self {
            name: name.into(),
            files,
            source: PackLayerSource::Directory(root),
        })
    }

    /// Reads `path` from disk (bounded to [`crate::archive::MAX_ZIP_BYTES`])
    /// and parses it as an in-memory `.mcpack`/ZIP archive layer. Nothing is
    /// written to disk.
    ///
    /// # Errors
    ///
    /// [`AssetError::Io`] for read failures and the size cap; otherwise
    /// mirrors [`ZipArchive::parse`].
    pub fn from_archive_file(name: impl Into<String>, path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| {
            AssetError::Io(format!("cannot read pack archive {}: {e}", path.display()))
        })?;
        if bytes.len() > crate::archive::MAX_ZIP_BYTES {
            return Err(AssetError::Io(format!(
                "pack archive {} exceeds size cap ({} bytes)",
                path.display(),
                crate::archive::MAX_ZIP_BYTES
            )));
        }
        Self::from_archive(name, bytes)
    }

    /// Creates a readable layer from an in-memory `.mcpack`/ZIP archive.
    ///
    /// The archive is parsed and bounded by [`crate::archive::ZipArchive::parse`];
    /// its validated entry names become the layer's file list. Nothing is
    /// written to disk and entries decompress on demand.
    ///
    /// # Errors
    ///
    /// Mirrors [`ZipArchive::parse`].
    pub fn from_archive(name: impl Into<String>, bytes: Vec<u8>) -> Result<Self> {
        let archive = ZipArchive::parse(bytes)?;
        let files = archive
            .file_names()
            .into_iter()
            .map(PathBuf::from)
            .collect();
        Ok(Self {
            name: name.into(),
            files,
            source: PackLayerSource::Archive(archive),
        })
    }

    /// Returns `true` if this layer provides the normalized asset path.
    #[must_use]
    pub fn contains(&self, normalized: &Path) -> bool {
        self.files.contains(normalized)
    }

    /// Where this layer's bytes come from.
    #[must_use]
    pub fn source(&self) -> &PackLayerSource {
        &self.source
    }
}

/// Bounded recursive directory walk collecting normalized relative paths.
fn walk_directory(
    root: &Path,
    current: &Path,
    depth: usize,
    files: &mut HashSet<PathBuf>,
) -> Result<()> {
    if depth > MAX_DIRECTORY_DEPTH {
        return Err(AssetError::Io(format!(
            "pack directory {} exceeds the {MAX_DIRECTORY_DEPTH}-level depth cap",
            root.display()
        )));
    }
    let reader = std::fs::read_dir(current).map_err(|e| {
        AssetError::Io(format!("cannot read pack directory {}: {e}", current.display()))
    })?;
    for entry in reader {
        let entry = entry
            .map_err(|e| AssetError::Io(format!("pack directory walk failed: {e}")))?;
        let file_type = entry
            .file_type()
            .map_err(|e| AssetError::Io(format!("pack directory walk failed: {e}")))?;
        let name = entry.file_name().to_str().ok_or_else(|| {
            AssetError::UnsafePath(format!(
                "pack file name {:?} is not valid UTF-8",
                entry.file_name()
            ))
        })?;
        let relative = current.join(&name);
        if file_type.is_dir() {
            walk_directory(root, &relative, depth + 1, files)?;
            continue;
        }
        if file_type.is_symlink() {
            // Follow to classify; dangling links are skipped, and the read
            // path re-canonicalizes and rejects escapes later.
            match std::fs::metadata(&relative) {
                Ok(metadata) if metadata.is_dir() => {
                    walk_directory(root, &relative, depth + 1, files)?;
                    continue;
                }
                Ok(_) => {}
                Err(_) => continue,
            }
        }
        if files.len() >= MAX_DIRECTORY_FILES {
            return Err(AssetError::Io(format!(
                "pack directory {} holds more than {MAX_DIRECTORY_FILES} files",
                root.display()
            )));
        }
        let relative = relative.strip_prefix(root).unwrap_or(&relative).to_owned();
        let normalized = normalize_relative_asset_path(relative.to_str().ok_or_else(|| {
            AssetError::UnsafePath(relative.display().to_string())
        })?)?;
        files.insert(normalized);
    }
    Ok(())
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

    /// Resolves `raw_path` to the highest-priority layer providing it.
    pub fn resolve(&self, raw_path: &str) -> Result<Option<&str>> {
        let norm = normalize_relative_asset_path(raw_path)?;
        Ok(self
            .layers
            .iter()
            .find(|l| l.contains(&norm))
            .map(|l| l.name.as_str()))
    }

    /// Reads `raw_path` from the highest-priority layer providing it.
    ///
    /// `Ok(None)` when no layer lists the path. [`AssetError::Io`] when a
    /// metadata-only layer claims the path (it has no readable source) or a
    /// listed file vanished; [`AssetError::UnsafePath`] for invalid paths or
    /// directory-layer escapes.
    pub fn read(&self, raw_path: &str) -> Result<Option<Vec<u8>>> {
        let norm = normalize_relative_asset_path(raw_path)?;
        let Some(layer) = self.layers.iter().find(|l| l.contains(&norm)) else {
            return Ok(None);
        };
        match &layer.source {
            PackLayerSource::None => Err(AssetError::Io(format!(
                "pack layer '{}' provides {} but has no readable source",
                layer.name,
                norm.display()
            ))),
            PackLayerSource::Directory(root) => read_confined_file(root, &norm),
            PackLayerSource::Archive(archive) => {
                let name = norm.to_str().ok_or_else(|| {
                    AssetError::UnsafePath(norm.display().to_string())
                })?;
                archive.read(name)
            }
        }
    }

    /// Display names of the layers, highest priority first.
    #[must_use]
    pub fn layer_names(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.name.as_str()).collect()
    }

    /// Number of layers in the stack.
    #[must_use]
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }
}

/// Reads one file from a directory layer, confined to its canonical root.
///
/// The layer's listing guarantees the file existed at construction; a missing
/// file now is an error (not a silent `None`) so races surface honestly.
fn read_confined_file(root: &Path, normalized: &Path) -> Result<Option<Vec<u8>>> {
    let candidate = root.join(normalized);
    let canonical = std::fs::canonicalize(&candidate).map_err(|e| {
        AssetError::Io(format!("cannot access pack file {}: {e}", candidate.display()))
    })?;
    if !canonical.starts_with(root) {
        return Err(AssetError::UnsafePath(format!(
            "pack file {} resolves outside its pack root",
            normalized.display()
        )));
    }
    if !canonical.is_file() {
        return Err(AssetError::Io(format!(
            "pack file {} is not a regular file",
            candidate.display()
        )));
    }
    let bytes = std::fs::read(&canonical).map_err(|e| {
        AssetError::Io(format!("cannot read pack file {}: {e}", canonical.display()))
    })?;
    if bytes.len() > MAX_PACK_FILE_BYTES {
        return Err(AssetError::Io(format!(
            "pack file {} exceeds size cap ({MAX_PACK_FILE_BYTES} bytes)",
            canonical.display()
        )));
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn metadata_only_layer_read_is_an_error() {
        let layer = PackLayer::from_entries("meta", ["some/file.png"]).unwrap();
        let stack = PackStack::new(vec![layer]);
        assert!(matches!(
            stack.read("some/file.png"),
            Err(AssetError::Io(msg)) if msg.contains("no readable source")
        ));
        assert_eq!(stack.read("missing.png").unwrap(), None);
    }

    #[test]
    fn directory_layers_read_with_priority() {
        use crate::archive::test_zip::TestZipBuilder;

        let base_root = std::env::temp_dir().join(format!(
            "bol-stack-base-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base_root);
        std::fs::create_dir_all(base_root.join("textures/blocks")).expect("base dirs");
        std::fs::write(
            base_root.join("textures/terrain_texture.json"),
            br#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#,
        )
        .expect("base json");
        std::fs::write(base_root.join("textures/blocks/stone.png"), b"base-stone-png")
            .expect("base png");
        let base = PackLayer::from_directory("base", &base_root).expect("base layer");
        assert!(base.contains(Path::new("textures/blocks/stone.png")));

        let mut override_zip = TestZipBuilder::default();
        override_zip.add_file(
            "textures/blocks/stone.png",
            b"override-stone-png",
        );
        let override_layer =
            PackLayer::from_archive("override", override_zip.build()).expect("override layer");

        // Archive layer on top wins over the directory layer.
        let stack = PackStack::new(vec![override_layer.clone(), base.clone()]);
        assert_eq!(
            stack.read("textures/blocks/stone.png").expect("read"),
            Some(b"override-stone-png".to_vec())
        );
        assert_eq!(
            stack.read("textures/terrain_texture.json").expect("read"),
            Some(br#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#.to_vec())
        );
        // Flipping the order flips the winner.
        let flipped = PackStack::new(vec![base, override_layer]);
        assert_eq!(
            flipped.read("textures/blocks/stone.png").expect("read"),
            Some(b"base-stone-png".to_vec())
        );
        assert_eq!(flipped.layer_names(), vec!["base", "override"]);
        assert_eq!(flipped.layer_count(), 2);

        std::fs::remove_dir_all(&base_root).expect("cleanup base");
    }

    #[test]
    fn directory_layer_rejects_symlink_escape_on_read() {
        #[cfg(unix)]
        {
            let root = std::env::temp_dir().join(format!(
                "bol-stack-symlink-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("textures/blocks")).expect("dirs");
            std::fs::write(root.join("textures/blocks/stone.png"), b"inside").expect("file");
            let outside = std::env::temp_dir().join(format!(
                "bol-stack-outside-{}.png",
                std::process::id()
            ));
            std::fs::write(&outside, b"outside").expect("outside file");
            std::os::unix::fs::symlink(&outside, root.join("textures/blocks/escape.png"))
                .expect("symlink");

            let layer = PackLayer::from_directory("escape", &root).expect("layer builds");
            let stack = PackStack::new(vec![layer]);
            // The listed, in-root file reads fine.
            assert_eq!(
                stack.read("textures/blocks/stone.png").expect("read"),
                Some(b"inside".to_vec())
            );
            // The escape symlink was listed by the walk but must be rejected
            // at read time, not silently followed.
            assert!(matches!(
                stack.read("textures/blocks/escape.png"),
                Err(AssetError::UnsafePath(_))
            ));
            std::fs::remove_dir_all(&root).expect("cleanup root");
            std::fs::remove_file(&outside).expect("cleanup outside");
        }
    }
}
