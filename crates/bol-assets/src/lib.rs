//! Clean-room Bedrock Edition (`1.21.50` / `1.21.51`) asset metadata parsers,
//! path-traversal-safe resource-pack layering, and built-in procedural `16x16`
//! fallback textures (`ADR-0007`).
//!
//! No proprietary Minecraft assets, fonts, or sounds are bundled in this crate.

pub mod fallback;
pub mod manifest;
pub mod pack_stack;
pub mod terrain;

pub use fallback::{FALLBACK_TILE_SIZE, RgbaTile, generate_fallback_tile, missing_texture_tile};
pub use manifest::{PackHeader, PackManifest, PackModule};
pub use pack_stack::{PackLayer, PackStack, normalize_relative_asset_path};
pub use terrain::{FlipbookEntry, TerrainTextureAtlasMap, parse_blocks_sound_map};

use std::fmt;

/// Result alias for asset parsing and resolution operations.
pub type Result<T> = std::result::Result<T, AssetError>;

/// Errors produced when parsing pack metadata or resolving asset paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetError {
    /// Invalid JSON syntax or unexpected schema.
    Json(String),
    /// Unsafe or invalid relative asset path (e.g., `..` traversal or absolute path).
    UnsafePath(String),
    /// Unsupported or invalid pack manifest structure.
    InvalidManifest(&'static str),
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(msg) => write!(f, "asset JSON error: {msg}"),
            Self::UnsafePath(p) => write!(f, "unsafe asset path rejected: {p}"),
            Self::InvalidManifest(msg) => write!(f, "invalid pack manifest: {msg}"),
        }
    }
}

impl std::error::Error for AssetError {}
