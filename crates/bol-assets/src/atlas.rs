//! Terrain atlas composition from a user-supplied Bedrock resource pack
//! (`IMPL-017`).
//!
//! The builder reads `textures/terrain_texture.json` through the existing
//! [`TerrainTextureAtlasMap`] parser, resolves each catalog block's texture
//! aliases to a `16x16` PNG inside the pack, decodes it with the pure-Rust
//! [`crate::png`] decoder, and composes the same `4x4` (`64x64`) RGBA8 atlas
//! layout `bol-render`'s clean-room fallback uses: tile slot `N` maps to
//! column `N % 4`, row `N / 4`; slot `0` stays the missing-texture
//! checkerboard and every slot without a successfully decoded pack texture
//! falls back to [`generate_fallback_tile`] for its block.
//!
//! Path safety: relative paths from the JSON are re-validated with
//! [`normalize_relative_asset_path`], and on-disk reads additionally verify
//! canonical root containment, so a symlink (or directory junction) escaping
//! the pack directory is rejected as [`AssetError::UnsafePath`].
//!
//! Individual bad textures (missing alias, missing file, non-`16x16` PNG,
//! decode error) degrade to the clean-room fallback tile for that block with
//! a recorded warning; structural failures (missing/invalid
//! `terrain_texture.json`, unreadable pack directory, unsafe path) abort with
//! an error. No proprietary assets are required: tests synthesize packs from
//! [`crate::png::encode_rgba_png`] output.

use std::collections::BTreeMap;
use std::path::Path;

use crate::fallback::{FALLBACK_TILE_SIZE, RgbaTile, generate_fallback_tile, missing_texture_tile};
use crate::pack_stack::normalize_relative_asset_path;
use crate::png::decode_png;
use crate::terrain::{MAX_ASSET_JSON_BYTES, TerrainTextureAtlasMap};
use crate::{AssetError, Result};

/// Tiles per atlas row/column. Matches `bol-render::atlas`'s `4 x 4` default
/// layout so the shader's `textureDimensions`-derived grid is identical.
pub const PACK_ATLAS_TILES_PER_ROW: u32 = 4;

/// Width and height of the composed atlas in texels (`64`).
pub const PACK_ATLAS_SIZE: u32 = PACK_ATLAS_TILES_PER_ROW * FALLBACK_TILE_SIZE as u32;

/// Number of tile slots in the composed atlas (`16`).
pub const PACK_ATLAS_TILE_COUNT: u32 = PACK_ATLAS_TILES_PER_ROW * PACK_ATLAS_TILES_PER_ROW;

/// Relative pack path of the terrain texture mapping JSON.
const TERRAIN_TEXTURE_JSON_PATH: &str = "textures/terrain_texture.json";

/// One catalog block to resolve while composing the atlas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerrainTileRequest {
    /// Block identifier, e.g. `"minecraft:stone"` (used for fallback tiles).
    pub block_id: String,
    /// Atlas tile slot (`1..16`; slot `0` is reserved for the
    /// missing-texture checkerboard).
    pub tile_index: u16,
    /// `terrain_texture.json` aliases tried in order; the first alias with a
    /// readable `16x16` PNG wins.
    pub aliases: Vec<String>,
}

impl TerrainTileRequest {
    /// Creates a tile request from a block id, slot, and alias list.
    #[must_use]
    pub fn new(block_id: &str, tile_index: u16, aliases: &[&str]) -> Self {
        Self {
            block_id: block_id.to_owned(),
            tile_index,
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
        }
    }
}

/// Where one atlas tile slot's pixels came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileSource {
    /// Slot is unused by any request: missing-texture checkerboard.
    Missing,
    /// The pack texture was missing/invalid: clean-room fallback tile
    /// (the `reason` is also recorded in [`PackTerrainAtlas::warnings`]).
    Fallback { reason: String },
    /// Successfully decoded from this relative pack path (`.png` included).
    Pack { path: String },
}

/// The composed `4x4` terrain atlas plus per-tile provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackTerrainAtlas {
    /// Atlas width in texels (always [`PACK_ATLAS_SIZE`]).
    pub width: u32,
    /// Atlas height in texels (always [`PACK_ATLAS_SIZE`]).
    pub height: u32,
    /// Row-major RGBA8 pixels (`width * height * 4` bytes), ready for
    /// `Renderer::upload_terrain_atlas`.
    pub rgba: Vec<u8>,
    /// Provenance per tile slot, indexed by tile index.
    pub tiles: Vec<TileSource>,
    /// Human-readable reasons for every per-tile fallback, in request order.
    pub warnings: Vec<String>,
}

impl PackTerrainAtlas {
    /// Number of tile slots successfully decoded from the pack.
    #[must_use]
    pub fn tiles_from_pack(&self) -> usize {
        self.tiles
            .iter()
            .filter(|source| matches!(source, TileSource::Pack { .. }))
            .count()
    }

    /// Number of tile slots served by the clean-room fallback tiles
    /// (requests that fell back; unused `Missing` slots are not counted).
    #[must_use]
    pub fn fallback_tiles(&self) -> usize {
        self.tiles
            .iter()
            .filter(|source| matches!(source, TileSource::Fallback { .. }))
            .count()
    }
}

/// Builds the terrain atlas from an in-memory pack: keys are pack-relative
/// file paths (`textures/terrain_texture.json`, `textures/blocks/stone.png`,
/// ...) and values are raw file bytes.
///
/// # Errors
///
/// Mirrors [`build_terrain_atlas_from_dir`]: structural failures abort,
/// per-tile failures fall back to the clean-room tile.
pub fn build_terrain_atlas_from_map(
    files: &BTreeMap<String, Vec<u8>>,
    requests: &[TerrainTileRequest],
) -> Result<PackTerrainAtlas> {
    build_terrain_atlas(
        |relative| Ok(files.get(relative).cloned()),
        requests,
    )
}

/// Builds the terrain atlas from a resource-pack directory on disk.
///
/// Every read is confined to `pack_dir`: paths are normalized (rejecting
/// `..` and absolute components) and canonicalized files must stay inside
/// the canonicalized directory, so symlink escapes are rejected.
///
/// # Errors
///
/// Returns [`AssetError::Io`] when the directory (or
/// `textures/terrain_texture.json`) is missing/unreadable, [`AssetError::Json`]
/// when the mapping JSON is invalid, [`AssetError::UnsafePath`] on traversal
/// or symlink escape, and per-tile fallbacks with warnings otherwise.
pub fn build_terrain_atlas_from_dir(
    pack_dir: &Path,
    requests: &[TerrainTileRequest],
) -> Result<PackTerrainAtlas> {
    let canonical_root = pack_dir.canonicalize().map_err(|error| {
        AssetError::Io(format!(
            "pack directory {} is unreadable: {error}",
            pack_dir.display()
        ))
    })?;
    if !canonical_root.is_dir() {
        return Err(AssetError::Io(format!(
            "{} is not a directory",
            pack_dir.display()
        )));
    }
    build_terrain_atlas(|relative| read_pack_file(&canonical_root, relative), requests)
}

/// Reads one pack-relative file with path-traversal and symlink protection.
///
/// `Ok(None)` means "not present"; an existing file that canonicalizes
/// outside the pack root is a hard [`AssetError::UnsafePath`] error.
fn read_pack_file(canonical_root: &Path, relative: &str) -> Result<Option<Vec<u8>>> {
    let normalized = normalize_relative_asset_path(relative)?;
    let path = canonical_root.join(&normalized);
    let Ok(canonical_file) = path.canonicalize() else {
        // Missing file (or dangling symlink): treated as absent.
        return Ok(None);
    };
    if !canonical_file.starts_with(canonical_root) {
        return Err(AssetError::UnsafePath(relative.to_owned()));
    }
    let bytes = std::fs::read(&canonical_file)
        .map_err(|error| AssetError::Io(format!("{relative}: {error}")))?;
    Ok(Some(bytes))
}

/// Shared composition core: `load_file` resolves a pack-relative path
/// (`textures/...`) to its raw bytes, `None` when absent.
fn build_terrain_atlas(
    load_file: impl Fn(&str) -> Result<Option<Vec<u8>>>,
    requests: &[TerrainTileRequest],
) -> Result<PackTerrainAtlas> {
    validate_requests(requests)?;

    let json_bytes = load_file(TERRAIN_TEXTURE_JSON_PATH)?.ok_or_else(|| {
        AssetError::Io(format!("{TERRAIN_TEXTURE_JSON_PATH} not found in pack"))
    })?;
    if json_bytes.len() > MAX_ASSET_JSON_BYTES {
        return Err(AssetError::Json(
            "terrain_texture.json exceeds size cap".into(),
        ));
    }
    let json_str = String::from_utf8(json_bytes).map_err(|_| {
        AssetError::Json("terrain_texture.json is not valid UTF-8".into())
    })?;
    let map = TerrainTextureAtlasMap::parse_json(&json_str)?;

    // Start from the clean-room baseline: every slot shows the missing-texture
    // checkerboard until a request fills it.
    let mut atlas = vec![0u8; (PACK_ATLAS_SIZE * PACK_ATLAS_SIZE * 4) as usize];
    let mut tiles = vec![TileSource::Missing; PACK_ATLAS_TILE_COUNT as usize];
    let missing = missing_texture_tile();
    for slot in 0..PACK_ATLAS_TILE_COUNT as u16 {
        blit_tile(&mut atlas, slot, &missing);
    }

    let mut warnings = Vec::new();
    for request in requests {
        let slot = usize::from(request.tile_index);
        let source = resolve_request(&map, request, &load_file, &mut warnings);
        match source {
            Some((path, tile)) => {
                blit_tile(&mut atlas, request.tile_index, &tile);
                tiles[slot] = TileSource::Pack { path };
            }
            None => {
                let fallback = generate_fallback_tile(&request.block_id);
                blit_tile(&mut atlas, request.tile_index, &fallback);
                let reason = warnings
                    .last()
                    .cloned()
                    .unwrap_or_else(|| format!("{}: no pack texture", request.block_id));
                tiles[slot] = TileSource::Fallback { reason };
            }
        }
    }

    Ok(PackTerrainAtlas {
        width: PACK_ATLAS_SIZE,
        height: PACK_ATLAS_SIZE,
        rgba: atlas,
        tiles,
        warnings,
    })
}

/// Validates tile slots: slot `0` is reserved, slots must be inside the
/// `4 x 4` grid, and duplicate slots would silently overwrite each other.
fn validate_requests(requests: &[TerrainTileRequest]) -> Result<()> {
    let mut seen = Vec::new();
    for request in requests {
        if request.tile_index == 0 {
            return Err(AssetError::InvalidManifest(
                "tile slot 0 is reserved for the missing-texture checkerboard",
            ));
        }
        if usize::from(request.tile_index) >= PACK_ATLAS_TILE_COUNT as usize {
            return Err(AssetError::InvalidManifest(
                "atlas tile request slot is outside the 16-slot grid",
            ));
        }
        if seen.contains(&request.tile_index) {
            return Err(AssetError::InvalidManifest(
                "duplicate atlas tile slot in tile requests",
            ));
        }
        seen.push(request.tile_index);
    }
    Ok(())
}

/// Finds the first alias whose referenced PNG decodes into a `16x16` tile.
///
/// Failures are appended to `warnings` (alias-not-found collapses into one
/// final warning per request) and return `None` so the caller falls back.
fn resolve_request(
    map: &TerrainTextureAtlasMap,
    request: &TerrainTileRequest,
    load_file: &impl Fn(&str) -> Result<Option<Vec<u8>>>,
    warnings: &mut Vec<String>,
) -> Option<(String, RgbaTile)> {
    let mut reported = false;
    for alias in &request.aliases {
        let Some(paths) = map.entries.get(alias) else {
            continue;
        };
        for path in paths {
            let file_relative = format!("{path}.png");
            match load_file(&file_relative) {
                Ok(Some(bytes)) => match decode_png(&bytes) {
                    Ok(image) => match tile_from_image(&image) {
                        Ok(tile) => return Some((file_relative, tile)),
                        Err(error) => {
                            warnings.push(format!("{alias} ({file_relative}): {error}"));
                            reported = true;
                        }
                    },
                    Err(error) => {
                        warnings.push(format!("{alias} ({file_relative}): {error}"));
                        reported = true;
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    warnings.push(format!("{alias} ({file_relative}): {error}"));
                    reported = true;
                }
            }
        }
    }
    if !reported {
        warnings.push(format!(
            "{}: no pack texture found for aliases {:?}",
            request.block_id, request.aliases
        ));
    }
    None
}

/// Converts a decoded PNG into a `16x16` [`RgbaTile`].
fn tile_from_image(image: &crate::png::PngImage) -> Result<RgbaTile> {
    if image.width != FALLBACK_TILE_SIZE as u32 || image.height != FALLBACK_TILE_SIZE as u32 {
        return Err(AssetError::Png(format!(
            "terrain tile must be {FALLBACK_TILE_SIZE}x{FALLBACK_TILE_SIZE}, got {}x{}",
            image.width, image.height
        )));
    }
    Ok(RgbaTile {
        pixels: image.rgba.clone(),
    })
}

/// Blits one `16x16` tile into slot `tile_index` of the row-major atlas.
fn blit_tile(atlas: &mut [u8], tile_index: u16, tile: &RgbaTile) {
    let tile_size = FALLBACK_TILE_SIZE;
    let atlas_width = PACK_ATLAS_SIZE as usize;
    let col = usize::from(tile_index) % PACK_ATLAS_TILES_PER_ROW as usize;
    let row = usize::from(tile_index) / PACK_ATLAS_TILES_PER_ROW as usize;
    let origin_x = col * tile_size;
    let origin_y = row * tile_size;
    for y in 0..tile_size {
        let src_start = y * tile_size * 4;
        let src = &tile.pixels[src_start..src_start + tile_size * 4];
        let dst_start = ((origin_y + y) * atlas_width + origin_x) * 4;
        atlas[dst_start..dst_start + tile_size * 4].copy_from_slice(src);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png::encode_rgba_png;

    /// Alias under test in most scenarios.
    const STONE_ALIAS: &str = "minecraft:stone";

    fn stone_request() -> TerrainTileRequest {
        TerrainTileRequest::new("minecraft:stone", 1, &[STONE_ALIAS])
    }

    fn terrain_json(alias: &str, path: &str) -> String {
        // Minimal terrain_texture.json with a single alias entry.
        let entry = format!(r#""{alias}":{{"textures":"{path}"}}"#);
        format!(r#"{{"texture_name":"atlas.terrain","texture_data":{{{entry}}}}}"#)
    }

    fn pack_png(rgba: [u8; 4]) -> Vec<u8> {
        encode_rgba_png(16, 16, &rgba.repeat(FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE))
            .expect("solid tile encodes")
    }

    fn files_with(json: String, texture_path: &str, png: Vec<u8>) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        files.insert(
            TERRAIN_TEXTURE_JSON_PATH.to_owned(),
            json.into_bytes(),
        );
        files.insert(texture_path.to_owned(), png);
        files
    }

    #[test]
    fn pack_tile_wins_over_fallback() {
        let files = files_with(
            terrain_json(STONE_ALIAS, "textures/blocks/pack_stone"),
            "textures/blocks/pack_stone.png",
            pack_png([10, 200, 30, 255]),
        );
        let atlas =
            build_terrain_atlas_from_map(&files, &[stone_request()]).expect("atlas builds");
        assert_eq!(atlas.width, PACK_ATLAS_SIZE);
        assert_eq!(atlas.height, PACK_ATLAS_SIZE);
        assert_eq!(atlas.rgba.len(), (PACK_ATLAS_SIZE * PACK_ATLAS_SIZE * 4) as usize);
        assert_eq!(atlas.tiles_from_pack(), 1);
        assert_eq!(atlas.fallback_tiles(), 0);
        assert!(atlas.warnings.is_empty());
        assert_eq!(
            atlas.tiles[1],
            TileSource::Pack {
                path: "textures/blocks/pack_stone.png".to_owned()
            }
        );
        // Slot 1 (x 16..32, y 0..16) carries the pack color mid-tile; slot 2
        // keeps missing-texture provenance and never shows pack pixels.
        let slot1 = (8 * 64 + 16) * 4;
        assert_eq!(&atlas.rgba[slot1..slot1 + 4], &[10, 200, 30, 255]);
        assert_eq!(atlas.tiles[2], TileSource::Missing);
    }

    #[test]
    fn missing_alias_falls_back_with_warning() {
        let mut files = BTreeMap::new();
        files.insert(
            TERRAIN_TEXTURE_JSON_PATH.to_owned(),
            terrain_json("minecraft:dirt", "textures/blocks/dirt").into_bytes(),
        );
        let atlas =
            build_terrain_atlas_from_map(&files, &[stone_request()]).expect("atlas builds");
        assert_eq!(atlas.tiles_from_pack(), 0);
        assert_eq!(atlas.fallback_tiles(), 1);
        assert!(matches!(&atlas.tiles[1], TileSource::Fallback { reason }
            if reason.contains("no pack texture")));
        assert_eq!(atlas.warnings.len(), 1);
    }

    #[test]
    fn wrong_size_png_falls_back_with_warning() {
        let mut files = files_with(
            terrain_json(STONE_ALIAS, "textures/blocks/big_stone"),
            "textures/blocks/big_stone.png",
            encode_rgba_png(32, 32, &[1, 2, 3, 255].repeat(32 * 32)).expect("encodes"),
        );
        let atlas = build_terrain_atlas_from_map(&files, &[stone_request()]).expect("atlas");
        assert_eq!(atlas.fallback_tiles(), 1);
        assert!(matches!(&atlas.tiles[1], TileSource::Fallback { reason }
            if reason.contains("terrain tile must be")));
    }

    #[test]
    fn corrupt_png_falls_back_with_warning() {
        let mut png = pack_png([9, 9, 9, 255]);
        let last = png.len() - 4;
        png[last] ^= 0xFF; // break IEND CRC
        let files = files_with(
            terrain_json(STONE_ALIAS, "textures/blocks/broken"),
            "textures/blocks/broken.png",
            png,
        );
        let atlas = build_terrain_atlas_from_map(&files, &[stone_request()]).expect("atlas");
        assert_eq!(atlas.fallback_tiles(), 1);
        assert!(matches!(&atlas.tiles[1], TileSource::Fallback { reason }
            if reason.contains("CRC")));
    }

    #[test]
    fn alias_order_and_variants_are_tried() {
        // First alias missing, second alias present with two variant paths;
        // the second path (first variant) must win.
        let json = concat!(
            r#"{"texture_name":"atlas.terrain","texture_data":{"minecraft:water":{"#,
            r#""textures":["textures/blocks/water_still","textures/blocks/water_flow"]}}}"#,
        );
        let mut files = BTreeMap::new();
        files.insert(TERRAIN_TEXTURE_JSON_PATH.to_owned(), json.as_bytes().to_vec());
        files.insert(
            "textures/blocks/water_flow.png".to_owned(),
            pack_png([3, 4, 5, 255]),
        );
        let request = TerrainTileRequest::new("minecraft:water", 7, &[
            "minecraft:water_missing",
            "minecraft:water",
        ]);
        let atlas = build_terrain_atlas_from_map(&files, &[request]).expect("atlas");
        assert_eq!(atlas.tiles_from_pack(), 1);
        assert_eq!(
            atlas.tiles[7],
            TileSource::Pack {
                path: "textures/blocks/water_flow.png".to_owned()
            }
        );
    }

    #[test]
    fn rejects_missing_terrain_json_and_bad_slots() {
        let empty = BTreeMap::new();
        assert!(matches!(
            build_terrain_atlas_from_map(&empty, &[stone_request()]),
            Err(AssetError::Io(msg)) if msg.contains("terrain_texture.json")
        ));

        let mut files = BTreeMap::new();
        files.insert(
            TERRAIN_TEXTURE_JSON_PATH.to_owned(),
            terrain_json(STONE_ALIAS, "textures/blocks/stone").into_bytes(),
        );
        assert!(matches!(
            build_terrain_atlas_from_map(
                &files,
                &[TerrainTileRequest::new("minecraft:stone", 0, &[STONE_ALIAS])]
            ),
            Err(AssetError::InvalidManifest(msg)) if msg.contains("reserved")
        ));
        assert!(matches!(
            build_terrain_atlas_from_map(
                &files,
                &[TerrainTileRequest::new("minecraft:stone", 16, &[STONE_ALIAS])]
            ),
            Err(AssetError::InvalidManifest(msg)) if msg.contains("outside")
        ));
        assert!(matches!(
            build_terrain_atlas_from_map(
                &files,
                &[
                    stone_request(),
                    TerrainTileRequest::new("minecraft:stone", 1, &[STONE_ALIAS]),
                ]
            ),
            Err(AssetError::InvalidManifest(msg)) if msg.contains("duplicate")
        ));
    }

    #[test]
    fn dir_pack_builds_and_symlink_escape_is_rejected() {
        let root = std::env::temp_dir().join(format!("bol-pack-test-{}", std::process::id()));
        let textures = root.join("textures/blocks");
        std::fs::create_dir_all(&textures).expect("temp pack dirs");
        std::fs::write(
            root.join(TERRAIN_TEXTURE_JSON_PATH),
            terrain_json(STONE_ALIAS, "textures/blocks/pack_stone"),
        )
        .expect("write json");
        std::fs::write(
            textures.join("pack_stone.png"),
            pack_png([80, 10, 200, 255]),
        )
        .expect("write png");

        let atlas =
            build_terrain_atlas_from_dir(&root, &[stone_request()]).expect("dir atlas builds");
        assert_eq!(atlas.tiles_from_pack(), 1);
        let slot1 = (8 * 64 + 16) * 4;
        assert_eq!(&atlas.rgba[slot1..slot1 + 4], &[80, 10, 200, 255]);

        // A symlink pointing outside the pack root must be rejected as unsafe
        // (not silently skipped).
        let outside = std::env::temp_dir()
            .join(format!("bol-pack-escape-{}.png", std::process::id()));
        std::fs::write(&outside, pack_png([1, 2, 3, 255])).expect("outside file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, textures.join("escape.png")).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, textures.join("escape.png"))
            .expect("symlink");
        std::fs::write(
            root.join(TERRAIN_TEXTURE_JSON_PATH),
            terrain_json(STONE_ALIAS, "textures/blocks/escape"),
        )
        .expect("write json");
        let result = build_terrain_atlas_from_dir(&root, &[stone_request()]);
        assert!(matches!(result, Err(AssetError::UnsafePath(_))));

        // Missing directory is a clear Io error.
        assert!(matches!(
            build_terrain_atlas_from_dir(
                Path::new("/nonexistent-bol-pack-dir"),
                &[stone_request()]
            ),
            Err(AssetError::Io(_))
        ));

        std::fs::remove_dir_all(&root).expect("cleanup root");
        std::fs::remove_file(&outside).expect("cleanup outside");
    }
}
