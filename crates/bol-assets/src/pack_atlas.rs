//! Resource-pack terrain atlas builder (`IMPL-017`, layered resolution in
//! `IMPL-020`).
//!
//! Given a [`PackStack`] of user-supplied pack layers (directories and/or
//! in-memory `.mcpack`/`.zip` archives), resolves
//! `textures/terrain_texture.json` plus its referenced PNG textures through
//! the stack's priority order (bounded read sizes, pure-Rust PNG decode), and
//! composes a `4x4` grid of `16x16` tiles (`64x64` RGBA8) matching the
//! `bol-render` atlas slot layout: slot `0` and unused slots are the
//! clean-room missing-texture checkerboard, and each catalog block slot is
//! either the highest-priority pack PNG resampled with nearest-neighbor
//! filtering to `16x16` (top frame of an animated vertical strip, or the full
//! square resized when an HD pack uses larger textures) or the clean-room
//! procedural fallback tile for that block. Catalog entry `11`
//! (`minecraft:grass_block_side`, aliases `grass_side`/`grass_block_side`) is
//! the per-face side tile for `grass_block` (`IMPL-022`); top uses slot `4`
//! and bottom reuses dirt slot `3`. Catalog entry `12` (`minecraft:lava`,
//! aliases `lava`/`still_lava`/`lava_still`/`flowing_lava`) carries the
//! `M2-013` liquid tile. Every fallback is reported with a reason; path
//! traversal or symlink escapes are hard errors, never silently skipped.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use crate::fallback::{FALLBACK_TILE_SIZE, generate_fallback_tile, missing_texture_tile};
use crate::pack_stack::{PackLayer, PackStack, normalize_relative_asset_path};
use crate::png::{MAX_PNG_BYTES, PngImage, decode_png};
use crate::terrain::{MAX_ASSET_JSON_BYTES, TerrainTextureAtlasMap};
use crate::{AssetError, Result};

/// Edge length of one terrain atlas tile in texels.
pub const PACK_ATLAS_TILE_SIZE: u32 = FALLBACK_TILE_SIZE as u32;
/// Number of tile columns in the pack atlas (matches `bol-render`).
pub const PACK_ATLAS_COLUMNS: u32 = 4;
/// Number of tile rows in the pack atlas (matches `bol-render`).
pub const PACK_ATLAS_ROWS: u32 = 4;
/// Atlas width in texels (`4 * 16 = 64`).
pub const PACK_ATLAS_WIDTH: u32 = PACK_ATLAS_COLUMNS * PACK_ATLAS_TILE_SIZE;
/// Atlas height in texels (`4 * 16 = 64`).
pub const PACK_ATLAS_HEIGHT: u32 = PACK_ATLAS_ROWS * PACK_ATLAS_TILE_SIZE;

/// Catalog entries in atlas slot order with Bedrock `terrain_texture.json`
/// alias candidates checked from first to last.
///
/// Slot indices match `bol-render::atlas` (`TILE_STONE = 1`, ...,
/// `TILE_OAK_LEAVES = 10`, `TILE_GRASS_SIDE = 11`, `TILE_LAVA = 12`); slot
/// `0` is reserved for the missing-texture tile. Slots `1..=10` are
/// whole-block tiles; slot `11` (`minecraft:grass_block_side`) is the
/// side-face tile for `grass_block` whose top uses slot `4` and bottom reuses
/// dirt slot `3` (`IMPL-022`); slot `12` (`minecraft:lava`) is the lava tile
/// (`M2-013`).
pub const PACK_ATLAS_BLOCK_ALIASES: [(&str, u16, &[&str]); 12] = [
    ("minecraft:stone", 1, &["stone"]),
    ("minecraft:cobblestone", 2, &["cobblestone"]),
    ("minecraft:dirt", 3, &["dirt"]),
    (
        "minecraft:grass_block",
        4,
        &["grass_top", "grass_block_top", "grass"],
    ),
    (
        "minecraft:oak_planks",
        5,
        &["oak_planks", "planks_oak", "planks"],
    ),
    (
        "minecraft:pale_oak_planks",
        6,
        &["pale_oak_planks", "planks_pale_oak"],
    ),
    ("minecraft:water", 7, &["water", "water_still"]),
    ("minecraft:sand", 8, &["sand"]),
    ("minecraft:bedrock", 9, &["bedrock"]),
    ("minecraft:oak_leaves", 10, &["oak_leaves", "leaves_oak"]),
    (
        "minecraft:grass_block_side",
        11,
        &["grass_side", "grass_block_side"],
    ),
    (
        "minecraft:lava",
        12,
        &["lava", "still_lava", "lava_still", "flowing_lava"],
    ),
];

/// One catalog block that fell back to its clean-room procedural tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAtlasFallback {
    /// Block identifier (e.g. `"minecraft:pale_oak_planks"`).
    pub block_id: String,
    /// Human-readable reason (missing alias, missing file, or PNG error).
    pub reason: String,
}

/// Result of assembling a `64x64` RGBA8 terrain atlas from a resource pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAtlas {
    /// Atlas width in texels (`64`).
    pub width: u32,
    /// Atlas height in texels (`64`).
    pub height: u32,
    /// Tightly-packed row-major RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Block identifiers whose tile came from a decoded pack PNG.
    pub pack_blocks: Vec<String>,
    /// Block identifiers that used the clean-room fallback tile, with reasons.
    pub fallbacks: Vec<PackAtlasFallback>,
}

impl PackAtlas {
    /// Number of catalog blocks successfully loaded from pack PNGs.
    #[must_use]
    pub fn pack_tile_count(&self) -> usize {
        self.pack_blocks.len()
    }

    /// Number of catalog blocks that fell back to clean-room tiles.
    #[must_use]
    pub fn fallback_tile_count(&self) -> usize {
        self.fallbacks.len()
    }

    /// Returns the RGBA pixel at atlas coordinates `(x, y)`, or `None` when
    /// out of bounds.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let px = self.rgba.get(offset..offset.checked_add(4)?)?;
        Some([px[0], px[1], px[2], px[3]])
    }

    /// Returns the pixel at tile-local `(tx, ty)` inside `tile_index`.
    #[must_use]
    pub fn tile_pixel(&self, tile_index: u16, tx: u32, ty: u32) -> Option<[u8; 4]> {
        let slot = u32::from(tile_index);
        if slot >= PACK_ATLAS_COLUMNS * PACK_ATLAS_ROWS
            || tx >= PACK_ATLAS_TILE_SIZE
            || ty >= PACK_ATLAS_TILE_SIZE
        {
            return None;
        }
        let x = (slot % PACK_ATLAS_COLUMNS) * PACK_ATLAS_TILE_SIZE + tx;
        let y = (slot / PACK_ATLAS_COLUMNS) * PACK_ATLAS_TILE_SIZE + ty;
        self.pixel(x, y)
    }
}

/// Builds the terrain atlas from a single user-supplied resource-pack
/// directory.
///
/// Convenience wrapper equivalent to a one-layer [`build_pack_atlas_from_stack`]
/// with [`PackLayer::from_dir`].
///
/// # Errors
///
/// Same as [`build_pack_atlas_from_stack`], plus [`AssetError::Io`] if
/// `pack_dir` cannot be accessed or is not a directory.
pub fn build_pack_atlas_from_dir(pack_dir: &Path) -> Result<PackAtlas> {
    let name = pack_dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("pack")
        .to_owned();
    let layer = PackLayer::from_dir(name, pack_dir)?;
    build_pack_atlas_from_stack(&PackStack::new(vec![layer]))
}

/// Builds the terrain atlas from an ordered [`PackStack`] of directories
/// and/or in-memory archives (index `0` highest priority).
///
/// Reads `textures/terrain_texture.json` (bounded to [`MAX_ASSET_JSON_BYTES`])
/// from the highest-priority layer providing it, resolves the
/// [`PACK_ATLAS_BLOCK_ALIASES`] block aliases to their first texture path,
/// and loads each `*.png` (bounded to [`MAX_PNG_BYTES`]) through the stack so
/// an override layer's texture wins over a lower-priority base pack even when
/// the JSON itself came from the base pack. Each PNG is decoded with
/// [`decode_png`] and resampled with nearest-neighbor filtering to `16x16`
/// (animated vertical strips use their top square frame). Directory layers
/// enforce canonical root confinement; escapes return
/// [`AssetError::UnsafePath`]. Missing aliases, missing files, or malformed
/// PNGs fall back per block to [`generate_fallback_tile`] and are recorded in
/// [`PackAtlas::fallbacks`]; a missing/malformed `terrain_texture.json` or a
/// filesystem/permission error is returned as an error.
///
/// # Errors
///
/// Returns [`AssetError::Io`] if `textures/terrain_texture.json` is missing
/// or unreadable, [`AssetError::Json`] if the JSON is malformed,
/// [`AssetError::UnsafePath`] for traversal or root escapes, and
/// [`AssetError::Png`] only for internal invariant failures (per-texture
/// decode errors are recorded as per-block fallbacks).
pub fn build_pack_atlas_from_stack(stack: &PackStack) -> Result<PackAtlas> {
    let json_bytes = stack
        .read_bounded("textures/terrain_texture.json", MAX_ASSET_JSON_BYTES)?
        .ok_or_else(|| {
            AssetError::Io("required pack file textures/terrain_texture.json not found".to_owned())
        })?;
    let json_text = String::from_utf8(json_bytes)
        .map_err(|e| AssetError::Json(format!("terrain_texture.json is not UTF-8: {e}")))?;
    let terrain_map = TerrainTextureAtlasMap::parse_json(&json_text)?;
    build_atlas(stack, &terrain_map)
}

fn build_atlas(stack: &PackStack, terrain_map: &TerrainTextureAtlasMap) -> Result<PackAtlas> {
    let mut rgba = vec![0u8; (PACK_ATLAS_WIDTH * PACK_ATLAS_HEIGHT * 4) as usize];
    let missing = missing_texture_tile();
    for slot in 0..(PACK_ATLAS_COLUMNS * PACK_ATLAS_ROWS) as u16 {
        blit_tile(&mut rgba, slot, &missing.pixels);
    }

    let mut pack_blocks = Vec::new();
    let mut fallbacks = Vec::new();

    for (block_id, slot, aliases) in PACK_ATLAS_BLOCK_ALIASES {
        let mut failure_reason: Option<String> = None;
        let mut loaded = false;

        if let Some((alias, texture_path)) = find_alias_texture(terrain_map, aliases) {
            let png_path_str = if texture_path.to_ascii_lowercase().ends_with(".png") {
                texture_path.to_owned()
            } else {
                format!("{texture_path}.png")
            };
            match normalize_relative_asset_path(&png_path_str) {
                Ok(_) => match stack.read_bounded(&png_path_str, MAX_PNG_BYTES)? {
                    Some(bytes) => match decode_png(&bytes) {
                        Ok(image) => {
                            blit_resampled_tile(&mut rgba, slot, &image);
                            loaded = true;
                        }
                        Err(e) => {
                            failure_reason =
                                Some(format!("alias '{alias}' -> {}: {e}", png_path_str));
                        }
                    },
                    None => {
                        failure_reason = Some(format!(
                            "alias '{alias}' -> {}: file not found",
                            png_path_str
                        ));
                    }
                },
                Err(e) => {
                    failure_reason = Some(format!("alias '{alias}' -> {texture_path}: {e}"));
                }
            }
        } else {
            let joined = aliases.join(", ");
            failure_reason = Some(format!(
                "no terrain_texture.json entry for alias candidates [{joined}]"
            ));
        }

        if loaded {
            pack_blocks.push(block_id.to_owned());
        } else {
            let reason = failure_reason.unwrap_or_else(|| "unknown failure".to_owned());
            let fallback = generate_fallback_tile(block_id);
            blit_tile(&mut rgba, slot, &fallback.pixels);
            fallbacks.push(PackAtlasFallback {
                block_id: block_id.to_owned(),
                reason,
            });
        }
    }

    Ok(PackAtlas {
        width: PACK_ATLAS_WIDTH,
        height: PACK_ATLAS_HEIGHT,
        rgba,
        pack_blocks,
        fallbacks,
    })
}

fn find_alias_texture<'a>(
    terrain_map: &'a TerrainTextureAtlasMap,
    aliases: &'static [&'static str],
) -> Option<(&'static str, &'a str)> {
    for alias in aliases {
        if let Some(paths) = terrain_map.entries.get(*alias) {
            if let Some(first) = paths.first() {
                return Some((alias, first.as_str()));
            }
        }
    }
    None
}

fn blit_tile(atlas: &mut [u8], tile_index: u16, tile_rgba: &[u8]) {
    let tile_size = PACK_ATLAS_TILE_SIZE as usize;
    let atlas_width = PACK_ATLAS_WIDTH as usize;
    let col = usize::from(tile_index) % (PACK_ATLAS_COLUMNS as usize);
    let row = usize::from(tile_index) / (PACK_ATLAS_COLUMNS as usize);
    debug_assert!(row < PACK_ATLAS_ROWS as usize);
    let origin_x = col * tile_size;
    let origin_y = row * tile_size;
    for y in 0..tile_size {
        let src_start = y * tile_size * 4;
        let src = &tile_rgba[src_start..src_start + tile_size * 4];
        let dst_start = ((origin_y + y) * atlas_width + origin_x) * 4;
        atlas[dst_start..dst_start + tile_size * 4].copy_from_slice(src);
    }
}

fn blit_resampled_tile(atlas: &mut [u8], tile_index: u16, image: &PngImage) {
    let tile_size = PACK_ATLAS_TILE_SIZE;
    let mut tile = vec![0u8; (tile_size * tile_size * 4) as usize];
    // Animated Bedrock flipbook textures are vertical strips whose frame
    // width equals the texture width; sample only the top frame. Square HD
    // textures are resampled over the full image (nearest neighbor).
    let src_w = image.width;
    let src_h = image.height.min(image.width);
    for ty in 0..tile_size {
        let sy = ((ty * src_h) / tile_size).min(src_h - 1);
        for tx in 0..tile_size {
            let sx = ((tx * src_w) / tile_size).min(src_w - 1);
            let Some(px) = image.pixel(sx, sy) else {
                continue;
            };
            let offset = ((ty * tile_size + tx) * 4) as usize;
            tile[offset..offset + 4].copy_from_slice(&px);
        }
    }
    blit_tile(atlas, tile_index, &tile);
}

/// Minimal unique temp-directory helper used by tests in this module and
/// docs/examples don't run it. Keeps tests dependency-free.
#[cfg(test)]
struct TempPack {
    root: PathBuf,
}

#[cfg(test)]
impl TempPack {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-assets-pack-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("textures/blocks")).expect("create temp pack dirs");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, bytes).expect("write temp pack file");
    }
}

#[cfg(test)]
impl Drop for TempPack {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fallback::RgbaTile;
    use crate::png::encode_rgba_for_test;

    fn solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let rgba = color.repeat((width * height) as usize);
        encode_rgba_for_test(width, height, &rgba)
    }

    #[test]
    fn builds_atlas_from_pack_pngs_and_falls_back_per_block() {
        let pack = TempPack::new("build");
        let json = r#"{
            "texture_name": "atlas.terrain",
            "texture_data": {
                "stone": {"textures": "textures/blocks/stone"},
                "sand": {"textures": [{"path": "textures/blocks/sand"}]}
            }
        }"#;
        pack.write("textures/terrain_texture.json", json.as_bytes());
        let stone_color = [10, 20, 30, 255];
        let sand_color = [200, 180, 40, 255];
        pack.write("textures/blocks/stone.png", &solid_png(16, 16, stone_color));
        pack.write("textures/blocks/sand.png", &solid_png(16, 16, sand_color));

        let atlas = build_pack_atlas_from_dir(&pack.root).expect("valid pack builds");
        assert_eq!(atlas.width, 64);
        assert_eq!(atlas.height, 64);
        assert_eq!(atlas.rgba.len(), 64 * 64 * 4);
        assert_eq!(atlas.pack_blocks, vec!["minecraft:stone", "minecraft:sand"]);
        assert_eq!(atlas.pack_tile_count(), 2);
        assert_eq!(atlas.fallback_tile_count(), 10);

        // Pack slots match bol-render layout: stone=slot 1, sand=slot 8.
        for ty in 0..16 {
            for tx in 0..16 {
                assert_eq!(atlas.tile_pixel(1, tx, ty), Some(stone_color));
                assert_eq!(atlas.tile_pixel(8, tx, ty), Some(sand_color));
            }
        }

        // Missing-alias block uses the clean-room fallback tile at its slot.
        let dirt_fallback = generate_fallback_tile("minecraft:dirt");
        assert_eq!(atlas.tile_pixel(3, 0, 0), dirt_fallback.pixel(0, 0));
        let dirt_entry = atlas
            .fallbacks
            .iter()
            .find(|f| f.block_id == "minecraft:dirt")
            .expect("dirt recorded as fallback");
        assert!(dirt_entry.reason.contains("alias candidates"));

        // Slot 0 (missing checkerboard) is never replaced by a pack texture.
        let missing = missing_texture_tile();
        assert_eq!(atlas.tile_pixel(0, 0, 0), missing.pixel(0, 0));
        let fallback_slots: Vec<u16> = PACK_ATLAS_BLOCK_ALIASES
            .iter()
            .map(|(_, slot, _)| *slot)
            .collect();
        assert_eq!(fallback_slots, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn resamples_hd_texture_and_top_frame_of_animated_strip() {
        let pack = TempPack::new("resample");
        let json = r#"{
            "texture_data": {
                "water_still": {"textures": "textures/blocks/water_still"},
                "oak_leaves": {"textures": "textures/blocks/oak_leaves"}
            }
        }"#;
        pack.write("textures/terrain_texture.json", json.as_bytes());

        // 16x32 animated water strip: top 16x16 frame red, second frame blue.
        let mut strip = Vec::with_capacity(16 * 32 * 4);
        strip.extend(std::iter::repeat_n([255u8, 0, 0, 255], 16 * 16).flatten());
        strip.extend(std::iter::repeat_n([0u8, 0, 255, 255], 16 * 16).flatten());
        pack.write(
            "textures/blocks/water_still.png",
            &encode_rgba_for_test(16, 32, &strip),
        );

        // 32x32 HD leaves: top-left 16x16 green quadrant, bottom-right magenta.
        let mut hd = vec![[255u8, 0, 255, 255]; 32 * 32];
        for y in 0..16 {
            for x in 0..16 {
                hd[y * 32 + x] = [0, 255, 0, 255];
            }
        }
        let hd_flat: Vec<u8> = hd.iter().flatten().copied().collect();
        pack.write(
            "textures/blocks/oak_leaves.png",
            &encode_rgba_for_test(32, 32, &hd_flat),
        );

        let atlas = build_pack_atlas_from_dir(&pack.root).expect("pack builds");
        // Water alias "water_still" is the second candidate for water.
        assert_eq!(
            atlas.pack_blocks,
            vec!["minecraft:water", "minecraft:oak_leaves"]
        );
        for ty in 0..16 {
            for tx in 0..16 {
                assert_eq!(atlas.tile_pixel(7, tx, ty), Some([255, 0, 0, 255]));
            }
        }
        // 32x32 -> 16x16 nearest: local texels 0..8 map to source 0..16 (green),
        // 8..16 map to 16..32 (magenta).
        assert_eq!(atlas.tile_pixel(10, 0, 0), Some([0, 255, 0, 255]));
        assert_eq!(atlas.tile_pixel(10, 7, 7), Some([0, 255, 0, 255]));
        assert_eq!(atlas.tile_pixel(10, 8, 8), Some([255, 0, 255, 255]));
        assert_eq!(atlas.tile_pixel(10, 15, 15), Some([255, 0, 255, 255]));
    }

    #[test]
    fn malformed_png_falls_back_but_bad_json_is_an_error() {
        let pack = TempPack::new("badpng");
        let json = r#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#;
        pack.write("textures/terrain_texture.json", json.as_bytes());
        pack.write("textures/blocks/stone.png", b"definitely not a png");
        let atlas = build_pack_atlas_from_dir(&pack.root).expect("tile fallback");
        assert!(atlas.pack_blocks.is_empty());
        assert_eq!(atlas.fallback_tile_count(), 12);
        let stone = atlas
            .fallbacks
            .iter()
            .find(|f| f.block_id == "minecraft:stone")
            .unwrap();
        assert!(stone.reason.contains("PNG"));
        let fallback = generate_fallback_tile("minecraft:stone");
        assert_eq!(atlas.tile_pixel(1, 0, 0), fallback.pixel(0, 0));

        let bad = TempPack::new("badjson");
        bad.write("textures/terrain_texture.json", b"{not json");
        let err = build_pack_atlas_from_dir(&bad.root).unwrap_err();
        assert!(matches!(err, AssetError::Json(_)), "got {err:?}");

        let missing_json = TempPack::new("missingjson");
        let err = build_pack_atlas_from_dir(&missing_json.root).unwrap_err();
        assert!(matches!(err, AssetError::Io(_)), "got {err:?}");

        let missing_dir = TempPack::new("nonexistent");
        let missing_path = missing_dir.root.join("does-not-exist");
        std::fs::remove_dir_all(&missing_dir.root).unwrap();
        assert!(matches!(
            build_pack_atlas_from_dir(&missing_path).unwrap_err(),
            AssetError::Io(_)
        ));
    }

    #[test]
    fn rejects_terrain_traversal_and_symlink_escape() {
        let pack = TempPack::new("traversal");
        let json = r#"{"texture_data":{"stone":{"textures":"../secret"}}}"#;
        pack.write("textures/terrain_texture.json", json.as_bytes());
        let err = build_pack_atlas_from_dir(&pack.root).unwrap_err();
        assert!(matches!(err, AssetError::UnsafePath(_)), "got {err:?}");

        #[cfg(unix)]
        {
            let pack = TempPack::new("symlink");
            let json = r#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#;
            pack.write("textures/terrain_texture.json", json.as_bytes());
            let outside_dir = TempPack::new("outside");
            outside_dir.write("secret.png", &solid_png(16, 16, [1, 2, 3, 255]));
            let outside_file = outside_dir.root.join("secret.png");
            std::os::unix::fs::symlink(&outside_file, pack.root.join("textures/blocks/stone.png"))
                .expect("create symlink");
            let err = build_pack_atlas_from_dir(&pack.root).unwrap_err();
            assert!(matches!(err, AssetError::UnsafePath(_)), "got {err:?}");
        }
    }

    fn store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, contents) in entries {
            let offset = out.len() as u32;
            let crc = crate::png::crc32(contents);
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
    fn layered_stack_prefers_higher_priority_texture_and_json() {
        let base = TempPack::new("layer-base");
        let base_color = [200, 10, 10, 255];
        let base_sand = [40, 50, 60, 255];
        base.write(
            "textures/terrain_texture.json",
            br#"{"texture_data":{
                "stone":{"textures":"textures/blocks/stone"},
                "sand":{"textures":"textures/blocks/sand"}
            }}"#,
        );
        base.write("textures/blocks/stone.png", &solid_png(16, 16, base_color));
        base.write("textures/blocks/sand.png", &solid_png(16, 16, base_sand));

        // Override layer only provides the stone PNG (no JSON): the base
        // pack's terrain_texture.json still resolves, but the override
        // texture wins for stone while sand stays from base.
        let over = TempPack::new("layer-over");
        let over_color = [10, 220, 200, 255];
        over.write("textures/blocks/stone.png", &solid_png(16, 16, over_color));
        let stack = PackStack::new(vec![
            PackLayer::from_dir("override", &over.root).unwrap(),
            PackLayer::from_dir("base", &base.root).unwrap(),
        ]);
        let atlas = build_pack_atlas_from_stack(&stack).expect("layered stack builds");
        assert_eq!(atlas.pack_blocks, vec!["minecraft:stone", "minecraft:sand"]);
        assert_eq!(atlas.tile_pixel(1, 0, 0), Some(over_color));
        assert_eq!(atlas.tile_pixel(8, 0, 0), Some(base_sand));

        // Override JSON mapping stone to a different texture path wins as well.
        let over_json = TempPack::new("layer-over-json");
        over_json.write(
            "textures/terrain_texture.json",
            br#"{"texture_data":{"stone":{"textures":"textures/blocks/override_stone"}}}"#,
        );
        over_json.write(
            "textures/blocks/override_stone.png",
            &solid_png(16, 16, [1, 2, 3, 255]),
        );
        let stack = PackStack::new(vec![
            PackLayer::from_dir("override-of-json", &over_json.root).unwrap(),
            PackLayer::from_dir("base", &base.root).unwrap(),
        ]);
        let atlas = build_pack_atlas_from_stack(&stack).expect("json override builds");
        assert_eq!(atlas.tile_pixel(1, 0, 0), Some([1, 2, 3, 255]));
        // Base JSON aliases are not merged: sand falls back to procedural.
        assert_eq!(atlas.pack_blocks, vec!["minecraft:stone"]);
        assert_eq!(atlas.fallback_tile_count(), 11);
    }

    #[test]
    fn archive_layer_builds_atlas_in_memory() {
        let json = br#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#;
        let stone_color = [90, 180, 30, 255];
        let stone_png = solid_png(16, 16, stone_color);
        let zip = store_zip(&[
            ("textures/terrain_texture.json", json.as_slice()),
            ("textures/blocks/stone.png", stone_png.as_slice()),
        ]);
        let layer = PackLayer::from_archive_bytes("stone.mcpack", &zip).unwrap();
        let stack = PackStack::new(vec![layer]);
        let atlas = build_pack_atlas_from_stack(&stack).expect("archive pack builds");
        assert_eq!(atlas.pack_blocks, vec!["minecraft:stone"]);
        assert_eq!(atlas.tile_pixel(1, 5, 5), Some(stone_color));
        assert_eq!(atlas.fallback_tile_count(), 11);
    }

    #[test]
    fn grass_side_alias_resolves_to_slot_11_and_layers_override_it() {
        // Base pack supplies JSON aliases for grass_block and grass_side plus
        // PNGs; slot 4 gets grass_top, slot 3 dirt (bottom), slot 11 side.
        let base = TempPack::new("grass-side-base");
        base.write(
            "textures/terrain_texture.json",
            br#"{"texture_data":{
                "grass_top":{"textures":"textures/blocks/grass_top"},
                "dirt":{"textures":"textures/blocks/dirt"},
                "grass_side":{"textures":"textures/blocks/grass_side"}
            }}"#,
        );
        let top_color = [60, 170, 50, 255];
        let dirt_color = [120, 80, 50, 255];
        let side_color = [45, 150, 40, 255];
        base.write(
            "textures/blocks/grass_top.png",
            &solid_png(16, 16, top_color),
        );
        base.write("textures/blocks/dirt.png", &solid_png(16, 16, dirt_color));
        base.write(
            "textures/blocks/grass_side.png",
            &solid_png(16, 16, side_color),
        );
        let atlas = build_pack_atlas_from_dir(&base.root).expect("grass pack builds");
        assert_eq!(
            atlas.pack_blocks,
            vec![
                "minecraft:dirt",
                "minecraft:grass_block",
                "minecraft:grass_block_side"
            ]
        );
        assert_eq!(atlas.fallback_tile_count(), 9);
        assert_eq!(atlas.tile_pixel(3, 0, 0), Some(dirt_color));
        assert_eq!(atlas.tile_pixel(4, 0, 0), Some(top_color));
        assert_eq!(atlas.tile_pixel(11, 0, 0), Some(side_color));

        // Override layer provides only a different grass_side.png (no JSON):
        // the base JSON alias still resolves, but the override texture wins
        // for slot 11.
        let over = TempPack::new("grass-side-over");
        let over_color = [200, 230, 90, 255];
        over.write(
            "textures/blocks/grass_side.png",
            &solid_png(16, 16, over_color),
        );
        let stack = PackStack::new(vec![
            PackLayer::from_dir("override", &over.root).unwrap(),
            PackLayer::from_dir("base", &base.root).unwrap(),
        ]);
        let layered = build_pack_atlas_from_stack(&stack).expect("layered grass pack builds");
        assert_eq!(layered.tile_pixel(11, 0, 0), Some(over_color));
        assert_eq!(layered.tile_pixel(4, 0, 0), Some(top_color));
        assert_eq!(layered.pack_blocks, atlas.pack_blocks);

        // The secondary alias candidate "grass_block_side" also maps to
        // slot 11.
        let alt = TempPack::new("grass-side-alt");
        alt.write(
            "textures/terrain_texture.json",
            br#"{"texture_data":{"grass_block_side":{"textures":"textures/blocks/alt_side"}}}"#,
        );
        alt.write(
            "textures/blocks/alt_side.png",
            &solid_png(16, 16, over_color),
        );
        let alt_atlas = build_pack_atlas_from_dir(&alt.root).expect("alt alias builds");
        assert_eq!(alt_atlas.pack_blocks, vec!["minecraft:grass_block_side"]);
        assert_eq!(alt_atlas.tile_pixel(11, 0, 0), Some(over_color));
    }

    #[test]
    fn fallback_tiles_match_generated_tiles_for_untouched_blocks() {
        let pack = TempPack::new("fallbacktiles");
        let json = r#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#;
        pack.write("textures/terrain_texture.json", json.as_bytes());
        pack.write(
            "textures/blocks/stone.png",
            &solid_png(16, 16, [0, 0, 0, 255]),
        );
        let atlas = build_pack_atlas_from_dir(&pack.root).unwrap();
        for (block_id, slot, _) in PACK_ATLAS_BLOCK_ALIASES {
            if slot == 1 {
                continue;
            }
            let expected: RgbaTile = generate_fallback_tile(block_id);
            assert_eq!(atlas.tile_pixel(slot, 0, 0), expected.pixel(0, 0));
        }
        // Unused catalog slots 13..=15 stay on the missing-texture tile.
        let missing = missing_texture_tile();
        for slot in 13..=15 {
            assert_eq!(atlas.tile_pixel(slot, 0, 0), missing.pixel(0, 0));
        }
    }

    #[test]
    fn pixel_lookup_handles_huge_declared_dimensions_without_overflow() {
        let atlas = PackAtlas {
            width: u32::MAX,
            height: 2,
            rgba: Vec::new(),
            pack_blocks: Vec::new(),
            fallbacks: Vec::new(),
        };
        assert_eq!(atlas.pixel(0, 0), None);
        assert_eq!(atlas.pixel(1, 1), None);
    }
}
