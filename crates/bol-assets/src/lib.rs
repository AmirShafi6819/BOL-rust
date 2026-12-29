//! Clean-room Bedrock Edition (`1.21.50` / `1.21.51`) asset metadata parsers,
//! path-traversal-safe resource-pack layering, built-in procedural `16x16`
//! fallback textures (`ADR-0007`), and a pure-Rust PNG decoder plus pack
//! terrain-atlas composition for user-supplied resource packs (`IMPL-017`).
//!
//! No proprietary Minecraft assets, fonts, or sounds are bundled in this crate.

pub mod atlas;
pub mod fallback;
pub mod manifest;
pub mod pack_stack;
pub mod png;
pub mod terrain;

pub use atlas::{
    PackTerrainAtlas, PACK_ATLAS_SIZE, PACK_ATLAS_TILE_COUNT, PACK_ATLAS_TILES_PER_ROW,
    TileSource, TerrainTileRequest, build_terrain_atlas_from_dir, build_terrain_atlas_from_map,
};
pub use fallback::{FALLBACK_TILE_SIZE, RgbaTile, generate_fallback_tile, missing_texture_tile};
pub use manifest::{PackHeader, PackManifest, PackModule};
pub use pack_stack::{PackLayer, PackStack, normalize_relative_asset_path};
pub use png::{PngImage, decode_png, encode_rgba_png};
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
    /// Malformed, unsupported, or over-cap PNG data (`IMPL-017`).
    Png(String),
    /// Filesystem failure while reading a pack directory or file.
    Io(String),
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(msg) => write!(f, "asset JSON error: {msg}"),
            Self::UnsafePath(p) => write!(f, "unsafe asset path rejected: {p}"),
            Self::InvalidManifest(msg) => write!(f, "invalid pack manifest: {msg}"),
            Self::Png(msg) => write!(f, "PNG error: {msg}"),
            Self::Io(msg) => write!(f, "asset I/O error: {msg}"),
        }
    }
}

impl std::error::Error for AssetError {}
