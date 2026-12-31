//! Clean-room Bedrock Edition (`1.21.50` / `1.21.51`) asset metadata parsers,
//! path-traversal-safe resource-pack layering, and built-in procedural `16x16`
//! fallback textures (`ADR-0007`).
//!
//! No proprietary Minecraft assets, fonts, or sounds are bundled in this crate.

pub mod archive;
pub mod fallback;
pub mod game_data;
pub mod manifest;
pub mod pack_atlas;
pub mod pack_cache;
pub mod pack_stack;
pub mod png;
pub mod terrain;
pub mod tga;

pub use archive::{
    MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_UNCOMPRESSED_BYTES, PackArchive,
};
pub use fallback::{FALLBACK_TILE_SIZE, RgbaTile, generate_fallback_tile, missing_texture_tile};
pub use game_data::{
    GAME_ATLAS_COLUMNS, GAME_ATLAS_TILE_SIZE, GAME_DATA_DIR_ENV, GameAtlasIssue, GameTerrainAssets,
    GameTerrainAtlas, MAX_GAME_ATLAS_ISSUES, MAX_GAME_ATLAS_TILES, MAX_GAME_PACK_LAYERS,
    discover_game_data_dir, discover_game_data_dir_in, game_data_search_roots,
    vanilla_resource_pack_stack,
};
pub use manifest::{PackHeader, PackManifest, PackModule};
pub use pack_atlas::{
    PACK_ATLAS_BLOCK_ALIASES, PACK_ATLAS_HEIGHT, PACK_ATLAS_WIDTH, PackAtlas, PackAtlasFallback,
    build_pack_atlas_from_dir, build_pack_atlas_from_stack,
};
pub use pack_cache::{
    CachedPackInfo, DEFAULT_MAX_CACHE_ENTRIES, DEFAULT_MAX_CACHE_ENTRY_BYTES,
    DEFAULT_MAX_CACHE_TOTAL_BYTES, PackCache,
};
pub use pack_stack::{MAX_PACK_LAYER_FILES, PackLayer, PackStack, normalize_relative_asset_path};
pub use png::{MAX_PNG_BYTES, MAX_PNG_DIMENSION, PngImage, decode_png};
pub use terrain::{
    BlockTextureSet, BlocksTextureMap, FlipbookEntry, TerrainTextureAtlasMap,
    parse_blocks_sound_map, strip_json_comments,
};
pub use tga::{MAX_TGA_BYTES, MAX_TGA_DIMENSION, TgaImage, decode_tga};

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
    /// Malformed, unsupported, or oversized PNG texture.
    Png(String),
    /// Malformed, unsupported, or oversized TGA texture.
    Tga(String),
    /// Filesystem I/O or pack-root validation error.
    Io(String),
    /// Malformed, oversized, encrypted, or unsupported resource-pack archive.
    Archive(String),
    /// On-disk resource-pack cache failure or bound violation.
    Cache(String),
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(msg) => write!(f, "asset JSON error: {msg}"),
            Self::UnsafePath(p) => write!(f, "unsafe asset path rejected: {p}"),
            Self::InvalidManifest(msg) => write!(f, "invalid pack manifest: {msg}"),
            Self::Png(msg) => write!(f, "PNG texture error: {msg}"),
            Self::Tga(msg) => write!(f, "TGA texture error: {msg}"),
            Self::Io(msg) => write!(f, "asset I/O error: {msg}"),
            Self::Archive(msg) => write!(f, "asset archive error: {msg}"),
            Self::Cache(msg) => write!(f, "asset pack cache error: {msg}"),
        }
    }
}

impl std::error::Error for AssetError {}
