//! Path-traversal-safe layered resource-pack resolver.

use crate::{AssetError, Result};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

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

/// One in-memory indexed pack layer (user-supplied directory or archive).
#[derive(Debug, Clone)]
pub struct PackLayer {
    /// Pack display name.
    pub name: String,
    /// Normalized relative asset paths present in this layer.
    files: HashSet<PathBuf>,
}

impl PackLayer {
    /// Creates a pack layer from an iterator of relative asset paths, validating each path.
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
        })
    }

    /// Returns `true` if this layer provides the normalized asset path.
    #[must_use]
    pub fn contains(&self, normalized: &Path) -> bool {
        self.files.contains(normalized)
    }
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
}
