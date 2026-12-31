//! Runtime discovery and layered loading of the user's own Bedrock Edition
//! game data (`M2-002`).
//!
//! BOL-rust never bundles Mojang assets. Instead, this module locates the
//! user's installed `1.21.51`/`1.21.50` game data directory, builds a lazy
//! [`PackStack`] from the base `vanilla` resource pack plus every versioned
//! `vanilla_<version>` overlay (highest version first), merges the layered
//! `textures/terrain_texture.json` and root `blocks.json` metadata, and
//! composes a dynamic `16x16`-tile terrain atlas from the PNG and TGA textures
//! referenced by the merged terrain map.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::fallback::{FALLBACK_TILE_SIZE, missing_texture_tile};
use crate::pack_stack::{PackLayer, PackStack, normalize_relative_asset_path};
use crate::png::{MAX_PNG_BYTES, PngImage, decode_png};
use crate::terrain::{
    BlockTextureSet, BlocksTextureMap, MAX_ASSET_JSON_BYTES, TerrainTextureAtlasMap,
};
use crate::tga::{MAX_TGA_BYTES, decode_tga};
use crate::{AssetError, Result};

/// Environment variable that overrides game-data discovery when set to a
/// valid Bedrock `data` directory.
pub const GAME_DATA_DIR_ENV: &str = "BOL_GAME_DATA_DIR";
/// Maximum number of vanilla pack layers (base + versioned overlays).
pub const MAX_GAME_PACK_LAYERS: usize = 64;
/// Edge length of one dynamic terrain-atlas tile in texels.
pub const GAME_ATLAS_TILE_SIZE: u32 = FALLBACK_TILE_SIZE as u32;
/// Number of tile columns in the dynamic game-data terrain atlas.
pub const GAME_ATLAS_COLUMNS: u32 = 64;
/// Maximum number of tiles (including the missing-texture tile) in the atlas.
pub const MAX_GAME_ATLAS_TILES: usize = 4096;
/// Maximum number of recorded atlas issues retained for diagnostics.
pub const MAX_GAME_ATLAS_ISSUES: usize = 128;

/// One alias/path that could not be loaded into the dynamic atlas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameAtlasIssue {
    /// First terrain alias referencing the failing texture path.
    pub alias: String,
    /// Normalized `.png` path requested from the pack stack.
    pub path: String,
    /// Human-readable failure reason.
    pub reason: String,
}

/// Dynamic terrain atlas assembled from the user's own resource packs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameTerrainAtlas {
    /// Atlas width in texels (always [`GAME_ATLAS_COLUMNS`] tiles wide).
    pub width: u32,
    /// Atlas height in texels (a multiple of [`GAME_ATLAS_TILE_SIZE`]).
    pub height: u32,
    /// Tightly-packed row-major RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    /// Number of allocated tiles, including tile `0` (missing texture).
    pub tile_count: usize,
    aliases: HashMap<String, Vec<u16>>,
    issues: Vec<GameAtlasIssue>,
    missing_tile_fallbacks: usize,
}

impl GameTerrainAtlas {
    /// Resolves a terrain alias to its tile index for variant `variant`
    /// (clamped to the alias's last available variant).
    #[must_use]
    pub fn tile_for_alias(&self, alias: &str, variant: usize) -> Option<u16> {
        let tiles = self.aliases.get(alias)?;
        if tiles.is_empty() {
            return None;
        }
        Some(tiles[variant.min(tiles.len() - 1)])
    }

    /// All tile indices for an alias's texture variants, in `terrain_texture.json`
    /// order.
    #[must_use]
    pub fn alias_tiles(&self, alias: &str) -> Option<&[u16]> {
        self.aliases.get(alias).map(Vec::as_slice)
    }

    /// Texture aliases that could not be loaded (bounded to
    /// [`MAX_GAME_ATLAS_ISSUES`]); failures fall back to tile `0`.
    #[must_use]
    pub fn issues(&self) -> &[GameAtlasIssue] {
        &self.issues
    }

    /// Number of alias variants that fell back to the missing-texture tile.
    #[must_use]
    pub const fn missing_tile_fallbacks(&self) -> usize {
        self.missing_tile_fallbacks
    }

    /// Tile index of the missing-texture checkerboard (always tile `0`).
    #[must_use]
    pub const fn missing_tile_index(&self) -> u16 {
        0
    }

    /// Returns the RGBA pixel at tile-local `(tx, ty)` inside `tile_index`.
    #[must_use]
    pub fn tile_pixel(&self, tile_index: u16, tx: u32, ty: u32) -> Option<[u8; 4]> {
        let slot = u32::from(tile_index);
        if usize::from(tile_index) >= self.tile_count
            || tx >= GAME_ATLAS_TILE_SIZE
            || ty >= GAME_ATLAS_TILE_SIZE
        {
            return None;
        }
        let col = slot % GAME_ATLAS_COLUMNS;
        let row = slot / GAME_ATLAS_COLUMNS;
        let x = col * GAME_ATLAS_TILE_SIZE + tx;
        let y = row * GAME_ATLAS_TILE_SIZE + ty;
        let offset = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let px = self.rgba.get(offset..offset.checked_add(4)?)?;
        Some([px[0], px[1], px[2], px[3]])
    }
}

/// Layered vanilla terrain assets loaded from a user's Bedrock game data.
#[derive(Debug, Clone)]
pub struct GameTerrainAssets {
    /// Lazy priority-ordered stack: optional user/server pack layers first,
    /// then newest `vanilla_*` overlay down to base `vanilla` last.
    pub stack: PackStack,
    /// Merged `textures/terrain_texture.json` metadata (higher layers override
    /// matching aliases).
    pub terrain: TerrainTextureAtlasMap,
    /// Merged root `blocks.json` metadata (higher layers override matching
    /// block entries).
    pub blocks: BlocksTextureMap,
    /// Dynamic terrain atlas built from the merged terrain aliases.
    pub atlas: GameTerrainAtlas,
    vanilla_layer_count: usize,
}

impl GameTerrainAssets {
    /// Loads and layers the vanilla resource pack plus versioned overlays from
    /// `game_data_dir` (the directory containing `resource_packs/`).
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::Io`] if the directory or required pack metadata is
    /// missing/unreadable, [`AssetError::Json`] for malformed metadata or an
    /// over-budget atlas, [`AssetError::UnsafePath`] for traversal/unsafe pack
    /// paths, and manifest errors for invalid pack manifests.
    pub fn load(game_data_dir: &Path) -> Result<Self> {
        let stack = vanilla_resource_pack_stack(game_data_dir)?;
        let vanilla_layer_count = stack.len();
        Self::from_stack(stack, vanilla_layer_count)
    }

    /// Rebuilds the merged metadata and dynamic atlas with `extra_layers`
    /// layered above the vanilla pack/overlays (first extra layer highest
    /// priority). Any extra layers already present from a previous call are
    /// replaced, so repeated server-pack updates stay idempotent.
    ///
    /// # Errors
    ///
    /// Returns the same metadata/atlas errors as [`Self::load`], plus an I/O
    /// error when the combined layer count exceeds [`MAX_GAME_PACK_LAYERS`].
    pub fn with_higher_priority_layers(&self, extra_layers: &[PackLayer]) -> Result<Self> {
        let vanilla_start = self
            .stack
            .len()
            .checked_sub(self.vanilla_layer_count)
            .ok_or_else(|| AssetError::Io("invalid game-data layer state".to_owned()))?;
        let vanilla_layers = &self.stack.layers()[vanilla_start..];
        let total_layers = extra_layers.len() + vanilla_layers.len();
        if total_layers > MAX_GAME_PACK_LAYERS {
            return Err(AssetError::Io(format!(
                "game-data pack layer count {total_layers} exceeds layer cap ({MAX_GAME_PACK_LAYERS})"
            )));
        }
        let mut layers = Vec::with_capacity(total_layers);
        layers.extend(extra_layers.iter().cloned());
        layers.extend(vanilla_layers.iter().cloned());
        let stack = PackStack::new(layers);
        Self::from_stack(stack, self.vanilla_layer_count)
    }

    fn from_stack(stack: PackStack, vanilla_layer_count: usize) -> Result<Self> {
        let terrain = merged_terrain_map(&stack)?;
        let blocks = merged_blocks_map(&stack)?;
        let atlas = build_game_atlas(&stack, &terrain)?;
        Ok(Self {
            stack,
            terrain,
            blocks,
            atlas,
            vanilla_layer_count,
        })
    }

    /// Resolves a block's six face tile indices (`Down`, `Up`, `North`,
    /// `South`, `West`, `East`) from the merged `blocks.json` mapping and
    /// dynamic atlas.
    ///
    /// Blocks without a `blocks.json` entry fall back to a uniform terrain
    /// alias matching the block identifier. Returns `None` when neither source
    /// knows the block.
    #[must_use]
    pub fn block_face_tiles(&self, block_name: &str, variant: usize) -> Option<[u16; 6]> {
        if let Some(set) = self.blocks.resolve(block_name) {
            return Some(self.face_tiles_for_set(set, variant));
        }
        let alias = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
        let tiles = self.atlas.alias_tiles(alias)?;
        if tiles.is_empty() {
            return None;
        }
        let tile = tiles[variant.min(tiles.len() - 1)];
        Some([tile; 6])
    }

    fn face_tiles_for_set(&self, set: &BlockTextureSet, variant: usize) -> [u16; 6] {
        let mut tiles = [0u16; 6];
        for (index, alias) in set.face_aliases().iter().enumerate() {
            if let Some(alias) = alias {
                tiles[index] = self.atlas.tile_for_alias(alias, variant).unwrap_or(0);
            }
        }
        tiles
    }
}

/// Returns the candidate `games/uwp` parent directories derived from the
/// environment (`XDG_DATA_HOME` and `HOME`).
#[must_use]
pub fn game_data_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            roots.push(PathBuf::from(xdg).join("bedrock-on-linux/games/uwp"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            let fallback = PathBuf::from(home).join(".local/share/bedrock-on-linux/games/uwp");
            if !roots.contains(&fallback) {
                roots.push(fallback);
            }
        }
    }
    roots
}

/// Discovers the best available Bedrock game `data` directory on this machine.
///
/// Honours `BOL_GAME_DATA_DIR` when it points at a valid data directory, then
/// scans [`game_data_search_roots`] for versioned `games/uwp/<version>/data`
/// directories containing `resource_packs/vanilla`. The highest semantic
/// version wins.
#[must_use]
pub fn discover_game_data_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(GAME_DATA_DIR_ENV) {
        if !explicit.is_empty() {
            let path = PathBuf::from(explicit);
            if is_game_data_dir(&path) {
                return Some(path);
            }
        }
    }
    discover_game_data_dir_in(&game_data_search_roots())
}

/// Pure discovery helper over candidate `games/uwp` parent directories.
#[must_use]
pub fn discover_game_data_dir_in(uwp_roots: &[PathBuf]) -> Option<PathBuf> {
    let mut best: Option<(Vec<u64>, String, PathBuf)> = None;
    for root in uwp_roots {
        if is_game_data_dir(root) {
            consider_candidate(&mut best, Vec::new(), String::new(), root.clone());
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let candidate = path.join("data");
            if !is_game_data_dir(&candidate) {
                continue;
            }
            let version = parse_version_key(&name).unwrap_or_default();
            consider_candidate(&mut best, version, name, candidate);
        }
    }
    best.map(|(_, _, path)| path)
}

fn consider_candidate(
    best: &mut Option<(Vec<u64>, String, PathBuf)>,
    version: Vec<u64>,
    name: String,
    path: PathBuf,
) {
    let replace = match best {
        None => true,
        Some((best_version, best_name, _)) => (&version, &name) > (best_version, best_name),
    };
    if replace {
        *best = Some((version, name, path));
    }
}

fn is_game_data_dir(dir: &Path) -> bool {
    dir.join("resource_packs/vanilla/textures/terrain_texture.json")
        .is_file()
        && dir.join("resource_packs/vanilla/blocks.json").is_file()
}

fn parse_version_key(name: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = name.split('.').collect();
    if parts.is_empty() {
        return None;
    }
    let mut version = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        version.push(part.parse::<u64>().ok()?);
    }
    Some(version)
}

/// Builds the priority-ordered vanilla [`PackStack`] for `game_data_dir`.
///
/// Layers are ordered highest priority first: versioned `vanilla_<version>`
/// overlays in descending semantic version order, then the base `vanilla`
/// pack. Non-versioned sibling packs (`vanilla_base`, `vanilla_music`,
/// `vanilla_trial`, `vanilla_vr`) are not terrain overlays and are skipped.
///
/// # Errors
///
/// Returns [`AssetError::Io`] if `resource_packs/vanilla` is missing/unreadable
/// or the layer count exceeds [`MAX_GAME_PACK_LAYERS`], plus per-layer
/// [`PackLayer::from_dir`] errors.
pub fn vanilla_resource_pack_stack(game_data_dir: &Path) -> Result<PackStack> {
    let packs_dir = game_data_dir.join("resource_packs");
    let vanilla_dir = packs_dir.join("vanilla");
    if !vanilla_dir.is_dir() {
        return Err(AssetError::Io(format!(
            "vanilla resource pack directory not found: {}",
            vanilla_dir.display()
        )));
    }
    let base = PackLayer::from_dir("vanilla", &vanilla_dir)?;
    let mut overlays: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(&packs_dir).map_err(|e| {
        AssetError::Io(format!(
            "cannot read resource_packs directory {}: {e}",
            packs_dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            AssetError::Io(format!(
                "cannot read resource_packs entry in {}: {e}",
                packs_dir.display()
            ))
        })?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(suffix) = name.strip_prefix("vanilla_") else {
            continue;
        };
        let Some(version) = parse_version_key(suffix) else {
            continue;
        };
        overlays.push((version, name, path));
    }
    overlays.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if overlays.len() + 1 > MAX_GAME_PACK_LAYERS {
        return Err(AssetError::Io(format!(
            "vanilla overlay count {} exceeds layer cap ({MAX_GAME_PACK_LAYERS})",
            overlays.len() + 1
        )));
    }
    let mut layers = Vec::with_capacity(overlays.len() + 1);
    for (_, name, path) in overlays.iter().rev() {
        layers.push(PackLayer::from_dir(name.clone(), path)?);
    }
    layers.push(base);
    Ok(PackStack::new(layers))
}

fn merged_terrain_map(stack: &PackStack) -> Result<TerrainTextureAtlasMap> {
    let mut merged = TerrainTextureAtlasMap::default();
    let mut found = false;
    for layer in stack.layers().iter().rev() {
        let Some(bytes) =
            layer.read_bounded("textures/terrain_texture.json", MAX_ASSET_JSON_BYTES)?
        else {
            continue;
        };
        found = true;
        let text = String::from_utf8(bytes)
            .map_err(|e| AssetError::Json(format!("terrain_texture.json is not UTF-8: {e}")))?;
        let map = TerrainTextureAtlasMap::parse_json(&text)?;
        merged.merge_higher(&map);
    }
    if !found {
        return Err(AssetError::Io(
            "required pack file textures/terrain_texture.json not found in any layer".to_owned(),
        ));
    }
    Ok(merged)
}

fn merged_blocks_map(stack: &PackStack) -> Result<BlocksTextureMap> {
    let mut merged = BlocksTextureMap::default();
    let mut found = false;
    for layer in stack.layers().iter().rev() {
        let Some(bytes) = layer.read_bounded("blocks.json", MAX_ASSET_JSON_BYTES)? else {
            continue;
        };
        found = true;
        let text = String::from_utf8(bytes)
            .map_err(|e| AssetError::Json(format!("blocks.json is not UTF-8: {e}")))?;
        let map = BlocksTextureMap::parse_json(&text)?;
        merged.merge_higher(&map);
    }
    if !found {
        return Err(AssetError::Io(
            "required pack file blocks.json not found in any layer".to_owned(),
        ));
    }
    Ok(merged)
}

fn build_game_atlas(
    stack: &PackStack,
    terrain: &TerrainTextureAtlasMap,
) -> Result<GameTerrainAtlas> {
    let missing = missing_texture_tile();
    let mut tiles: Vec<Vec<u8>> = vec![missing.pixels];
    let mut path_to_tile: HashMap<String, u16> = HashMap::new();
    let mut aliases: HashMap<String, Vec<u16>> = HashMap::new();
    let mut issues: Vec<GameAtlasIssue> = Vec::new();
    let mut missing_tile_fallbacks = 0usize;

    let sorted_aliases: BTreeMap<&String, &Vec<String>> = terrain.entries.iter().collect();
    for (alias, paths) in sorted_aliases {
        let mut alias_tiles = Vec::with_capacity(paths.len());
        for raw_path in paths {
            let candidates = texture_path_candidates(raw_path);
            let cache_key = candidates[0].clone();
            let mut safe_candidates = Vec::with_capacity(candidates.len());
            let mut unsafe_reason: Option<String> = None;
            for candidate in &candidates {
                match normalize_relative_asset_path(candidate) {
                    Ok(_) => safe_candidates.push(candidate.clone()),
                    Err(error) => {
                        if unsafe_reason.is_none() {
                            unsafe_reason = Some(format!("unsafe texture path: {error}"));
                        }
                    }
                }
            }
            if safe_candidates.is_empty() {
                missing_tile_fallbacks += 1;
                push_issue(
                    &mut issues,
                    alias,
                    &cache_key,
                    unsafe_reason.unwrap_or_else(|| "unsafe texture path".to_owned()),
                );
                continue;
            }
            if let Some(&tile) = path_to_tile.get(&cache_key) {
                alias_tiles.push(tile);
                if tile == 0 {
                    missing_tile_fallbacks += 1;
                }
                continue;
            }
            let tile_index = match load_texture_tile(stack, &safe_candidates) {
                Ok(tile) => {
                    if tiles.len() >= MAX_GAME_ATLAS_TILES {
                        return Err(AssetError::Json(format!(
                            "vanilla terrain atlas exceeds tile cap ({MAX_GAME_ATLAS_TILES})"
                        )));
                    }
                    let index = u16::try_from(tiles.len()).map_err(|_| {
                        AssetError::Json("vanilla terrain atlas tile index overflow".to_owned())
                    })?;
                    tiles.push(tile);
                    index
                }
                Err(reason) => {
                    missing_tile_fallbacks += 1;
                    push_issue(&mut issues, alias, &cache_key, reason);
                    0
                }
            };
            path_to_tile.insert(cache_key, tile_index);
            alias_tiles.push(tile_index);
        }
        if !alias_tiles.is_empty() {
            aliases.insert(alias.clone(), alias_tiles);
        }
    }

    let tile_count = tiles.len();
    let columns = usize::try_from(GAME_ATLAS_COLUMNS).unwrap_or(64);
    let rows = tile_count.div_ceil(columns).max(1);
    let width = GAME_ATLAS_COLUMNS * GAME_ATLAS_TILE_SIZE;
    let height = u32::try_from(rows)
        .map_err(|_| AssetError::Json("vanilla terrain atlas height overflow".to_owned()))?
        * GAME_ATLAS_TILE_SIZE;
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for (index, tile) in tiles.iter().enumerate() {
        let tile_index = u16::try_from(index).map_err(|_| {
            AssetError::Json("vanilla terrain atlas tile index overflow".to_owned())
        })?;
        blit_tile(&mut rgba, width, tile_index, tile);
    }

    Ok(GameTerrainAtlas {
        width,
        height,
        rgba,
        tile_count,
        aliases,
        issues,
        missing_tile_fallbacks,
    })
}

fn push_issue(issues: &mut Vec<GameAtlasIssue>, alias: &str, path: &str, reason: String) {
    if issues.len() < MAX_GAME_ATLAS_ISSUES {
        issues.push(GameAtlasIssue {
            alias: alias.to_owned(),
            path: path.to_owned(),
            reason,
        });
    }
}

fn texture_path_candidates(raw_path: &str) -> Vec<String> {
    let lower = raw_path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        let stem = &raw_path[..raw_path.len() - 4];
        return vec![raw_path.to_owned(), format!("{stem}.tga")];
    }
    if lower.ends_with(".tga") {
        let stem = &raw_path[..raw_path.len() - 4];
        return vec![raw_path.to_owned(), format!("{stem}.png")];
    }
    vec![format!("{raw_path}.png"), format!("{raw_path}.tga")]
}

fn load_texture_tile(
    stack: &PackStack,
    candidates: &[String],
) -> std::result::Result<Vec<u8>, String> {
    for layer in stack.layers() {
        for path in candidates {
            let is_tga = path.to_ascii_lowercase().ends_with(".tga");
            let max_bytes = if is_tga { MAX_TGA_BYTES } else { MAX_PNG_BYTES };
            let Some(bytes) = layer
                .read_bounded(path, max_bytes)
                .map_err(|e| format!("read failed: {e}"))?
            else {
                continue;
            };
            let image = if is_tga {
                let tga = decode_tga(&bytes).map_err(|e| format!("decode failed: {e}"))?;
                PngImage {
                    width: tga.width,
                    height: tga.height,
                    rgba: tga.rgba,
                }
            } else {
                decode_png(&bytes).map_err(|e| format!("decode failed: {e}"))?
            };
            return Ok(resample_tile(&image));
        }
    }
    Err(format!(
        "file not found in any layer (tried {})",
        candidates.join(", ")
    ))
}

fn resample_tile(image: &PngImage) -> Vec<u8> {
    let tile_size = GAME_ATLAS_TILE_SIZE;
    let mut tile = vec![0u8; (tile_size * tile_size * 4) as usize];
    let src_w = image.width;
    let src_h = image.height.min(image.width);
    if src_w == 0 || src_h == 0 {
        return tile;
    }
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
    tile
}

fn blit_tile(atlas: &mut [u8], atlas_width: u32, tile_index: u16, tile: &[u8]) {
    let tile_size = GAME_ATLAS_TILE_SIZE as usize;
    let atlas_width = atlas_width as usize;
    let col = usize::from(tile_index) % (GAME_ATLAS_COLUMNS as usize);
    let row = usize::from(tile_index) / (GAME_ATLAS_COLUMNS as usize);
    let origin_x = col * tile_size;
    let origin_y = row * tile_size;
    for y in 0..tile_size {
        let src_start = y * tile_size * 4;
        let dst_start = ((origin_y + y) * atlas_width + origin_x) * 4;
        atlas[dst_start..dst_start + tile_size * 4]
            .copy_from_slice(&tile[src_start..src_start + tile_size * 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png::crc32;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempData {
        root: PathBuf,
    }

    impl TempData {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "bol-assets-game-data-{name}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("create temp game data dir");
            Self { root }
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let path = self.root.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent dir");
            }
            std::fs::write(path, bytes).expect("write temp file");
        }
    }

    impl Drop for TempData {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn encode_solid_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut row = vec![0u8; 1 + width as usize * 4];
        for pixel in row[1..].chunks_exact_mut(4) {
            pixel.copy_from_slice(&color);
        }
        let mut raw = Vec::with_capacity(row.len() * height as usize);
        for _ in 0..height {
            raw.extend_from_slice(&row);
        }
        let mut zlib = vec![0x78, 0x01];
        let len = raw.len() as u16;
        zlib.push(0x01);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        let mut a: u32 = 1;
        let mut b: u32 = 0;
        for &byte in &raw {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut chunk = |kind: &[u8; 4], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            png.extend_from_slice(kind);
            png.extend_from_slice(data);
            let mut crc = crc32(kind);
            crc = crc32_continue(crc, data);
            png.extend_from_slice(&crc.to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &zlib);
        chunk(b"IEND", &[]);
        png
    }

    fn encode_solid_tga(width: u16, height: u16, color: [u8; 4]) -> Vec<u8> {
        let mut out = vec![0u8; 18];
        out[2] = 2;
        out[12..14].copy_from_slice(&width.to_le_bytes());
        out[14..16].copy_from_slice(&height.to_le_bytes());
        out[16] = 32;
        out[17] = 0x28;
        let pixel = [color[2], color[1], color[0], color[3]];
        for _ in 0..u32::from(width) * u32::from(height) {
            out.extend_from_slice(&pixel);
        }
        out
    }

    fn crc32_continue(crc: u32, data: &[u8]) -> u32 {
        let mut value = !crc;
        for &byte in data {
            value ^= u32::from(byte);
            for _ in 0..8 {
                value = if value & 1 != 0 {
                    (value >> 1) ^ 0xEDB8_8320
                } else {
                    value >> 1
                };
            }
        }
        !value
    }

    fn write_pack_files(data: &TempData) {
        let base = "resource_packs/vanilla";
        data.write(
            &format!("{base}/textures/terrain_texture.json"),
            br#"{
                "texture_name": "atlas.terrain",
                // base aliases
                "texture_data": {
                    "stone": {"textures": "textures/blocks/stone_base"},
                    "planks": {"textures": ["textures/blocks/planks_oak", "textures/blocks/planks_spruce"]},
                    "grass_top": {"textures": "textures/blocks/grass_top"},
                    "grass_side": {"textures": "textures/blocks/grass_side"},
                    "dirt": {"textures": "textures/blocks/dirt"},
                    "missing_alias": {"textures": "textures/blocks/not_there"}
                }
            }"#,
        );
        data.write(
            &format!("{base}/blocks.json"),
            br#"{
                "format_version": [1, 1, 0],
                // uniform stone + per-face grass
                "stone": {"textures": "stone"},
                "grass": {"textures": {"up": "grass_top", "down": "dirt", "side": "grass_side"}},
                "planks": {"textures": "planks"}
            }"#,
        );
        data.write(
            &format!("{base}/textures/blocks/stone_base.png"),
            &encode_solid_png(16, 16, [10, 10, 10, 255]),
        );
        data.write(
            &format!("{base}/textures/blocks/planks_oak.png"),
            &encode_solid_png(16, 16, [120, 80, 40, 255]),
        );
        data.write(
            &format!("{base}/textures/blocks/planks_spruce.png"),
            &encode_solid_png(16, 16, [80, 50, 20, 255]),
        );
        data.write(
            &format!("{base}/textures/blocks/grass_top.png"),
            &encode_solid_png(16, 16, [60, 160, 60, 255]),
        );
        data.write(
            &format!("{base}/textures/blocks/grass_side.png"),
            &encode_solid_png(16, 16, [90, 130, 60, 255]),
        );
        data.write(
            &format!("{base}/textures/blocks/dirt.png"),
            &encode_solid_png(16, 16, [100, 70, 50, 255]),
        );

        let overlay = "resource_packs/vanilla_1.21.50";
        data.write(
            &format!("{overlay}/textures/terrain_texture.json"),
            br#"{
                // overlay replaces stone and adds a new alias
                "texture_data": {
                    "stone": {"textures": "textures/blocks/stone_overlay"},
                    "new_block": {"textures": "textures/blocks/new_block"}
                }
            }"#,
        );
        data.write(
            &format!("{overlay}/blocks.json"),
            br#"{
                "minecraft:stone": {"textures": "stone"},
                "minecraft:pale_oak_planks": {"textures": "new_block"}
            }"#,
        );
        data.write(
            &format!("{overlay}/textures/blocks/stone_overlay.png"),
            &encode_solid_png(16, 16, [200, 200, 200, 255]),
        );
        data.write(
            &format!("{overlay}/textures/blocks/new_block.png"),
            &encode_solid_png(16, 16, [30, 60, 90, 255]),
        );
    }

    #[test]
    fn discovery_prefers_highest_semantic_version() {
        let root = TempData::new("discover");
        let uwp = root.root.join("uwp");
        for version in ["1.21.9.0", "1.21.51.1", "1.21.50.9"] {
            let data = uwp.join(version).join("data");
            std::fs::create_dir_all(data.join("resource_packs/vanilla/textures")).unwrap();
            std::fs::write(
                data.join("resource_packs/vanilla/textures/terrain_texture.json"),
                b"{}",
            )
            .unwrap();
            std::fs::write(data.join("resource_packs/vanilla/blocks.json"), b"{}").unwrap();
        }
        assert_eq!(
            discover_game_data_dir_in(&[uwp]),
            Some(root.root.join("uwp/1.21.51.1/data"))
        );
    }

    #[test]
    fn loads_layered_assets_merges_overlays_and_builds_dynamic_atlas() {
        let root = TempData::new("layers");
        write_pack_files(&root);
        let assets = GameTerrainAssets::load(&root.root).expect("load layered vanilla assets");
        assert_eq!(assets.stack.len(), 2);
        assert_eq!(assets.stack.layers()[0].name, "vanilla_1.21.50");
        assert_eq!(assets.stack.layers()[1].name, "vanilla");
        assert_eq!(
            assets.terrain.entries["stone"],
            vec!["textures/blocks/stone_overlay"]
        );
        assert_eq!(
            assets.terrain.entries["new_block"],
            vec!["textures/blocks/new_block"]
        );
        assert_eq!(
            assets
                .blocks
                .resolve("minecraft:grass")
                .unwrap()
                .up
                .as_deref(),
            Some("grass_top")
        );
        assert!(assets.blocks.resolve("minecraft:pale_oak_planks").is_some());

        let atlas = &assets.atlas;
        assert_eq!(atlas.width, GAME_ATLAS_COLUMNS * GAME_ATLAS_TILE_SIZE);
        assert_eq!(atlas.height % GAME_ATLAS_TILE_SIZE, 0);
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        assert!(atlas.tile_count > 1);

        let stone = atlas.tile_for_alias("stone", 0).unwrap();
        assert_eq!(atlas.tile_pixel(stone, 0, 0), Some([200, 200, 200, 255]));
        let planks = atlas.alias_tiles("planks").unwrap();
        assert_eq!(planks.len(), 2);
        assert_eq!(atlas.tile_pixel(planks[0], 0, 0), Some([120, 80, 40, 255]));
        assert_eq!(atlas.tile_pixel(planks[1], 0, 0), Some([80, 50, 20, 255]));
        assert_eq!(atlas.tile_for_alias("planks", 99), Some(planks[1]));

        let missing = atlas.tile_for_alias("missing_alias", 0).unwrap();
        assert_eq!(missing, 0);
        assert_eq!(atlas.missing_tile_fallbacks(), 1);
        assert_eq!(atlas.issues().len(), 1);
        assert_eq!(atlas.issues()[0].path, "textures/blocks/not_there.png");

        let grass = assets.block_face_tiles("minecraft:grass", 0).unwrap();
        let grass_top = atlas.tile_for_alias("grass_top", 0).unwrap();
        let grass_side = atlas.tile_for_alias("grass_side", 0).unwrap();
        let dirt = atlas.tile_for_alias("dirt", 0).unwrap();
        assert_eq!(
            grass,
            [
                dirt, grass_top, grass_side, grass_side, grass_side, grass_side
            ]
        );
        assert_eq!(atlas.tile_pixel(grass[1], 0, 0), Some([60, 160, 60, 255]));

        let pale = assets
            .block_face_tiles("minecraft:pale_oak_planks", 0)
            .unwrap();
        assert_eq!(pale, [pale[0]; 6]);
        assert_eq!(atlas.tile_pixel(pale[0], 0, 0), Some([30, 60, 90, 255]));

        let fallback = assets.block_face_tiles("new_block", 0).unwrap();
        assert_eq!(fallback, [pale[0]; 6]);
        assert!(
            assets
                .block_face_tiles("minecraft:not_a_block", 0)
                .is_none()
        );
    }

    #[test]
    fn resolves_tga_textures_with_png_first_fallback_and_caches_paths() {
        let root = TempData::new("tga");
        let base = "resource_packs/vanilla";
        root.write(
            &format!("{base}/textures/terrain_texture.json"),
            br#"{
                "texture_data": {
                    "fern": {"textures": "textures/blocks/fern"},
                    "fern_dup": {"textures": "textures/blocks/fern"},
                    "reeds": {"textures": "textures/blocks/reeds.png"},
                    "tallgrass": {"textures": "textures/blocks/tallgrass.tga"}
                }
            }"#,
        );
        root.write(&format!("{base}/blocks.json"), b"{}");
        root.write(
            &format!("{base}/textures/blocks/fern.tga"),
            &encode_solid_tga(16, 16, [20, 180, 40, 200]),
        );
        root.write(
            &format!("{base}/textures/blocks/reeds.tga"),
            &encode_solid_tga(16, 16, [120, 170, 30, 255]),
        );
        root.write(
            &format!("{base}/textures/blocks/tallgrass.tga"),
            &encode_solid_tga(16, 16, [60, 150, 50, 255]),
        );

        let assets = GameTerrainAssets::load(&root.root).expect("load TGA assets");
        let atlas = &assets.atlas;
        assert_eq!(atlas.missing_tile_fallbacks(), 0);
        assert!(atlas.issues().is_empty());
        assert_eq!(atlas.tile_count, 4);
        let fern = atlas.tile_for_alias("fern", 0).unwrap();
        assert_ne!(fern, 0);
        assert_eq!(atlas.tile_for_alias("fern_dup", 0), Some(fern));
        assert_eq!(atlas.tile_pixel(fern, 0, 0), Some([20, 180, 40, 200]));
        let reeds = atlas.tile_for_alias("reeds", 0).unwrap();
        assert_ne!(reeds, 0);
        assert_ne!(reeds, fern);
        assert_eq!(atlas.tile_pixel(reeds, 0, 0), Some([120, 170, 30, 255]));
        let tallgrass = atlas.tile_for_alias("tallgrass", 0).unwrap();
        assert_ne!(tallgrass, 0);
        assert_ne!(tallgrass, fern);
        assert_ne!(tallgrass, reeds);
        assert_eq!(atlas.tile_pixel(tallgrass, 0, 0), Some([60, 150, 50, 255]));
    }

    #[test]
    fn extensionless_unicode_texture_paths_do_not_panic() {
        let root = TempData::new("unicode");
        let base = "resource_packs/vanilla";
        root.write(
            &format!("{base}/textures/terrain_texture.json"),
            r#"{
                "texture_data": {"unicode": {"textures": "textures/blocks/石頭"}}
            }"#
            .as_bytes(),
        );
        root.write(&format!("{base}/blocks.json"), b"{}");
        let assets = GameTerrainAssets::load(&root.root).expect("load Unicode alias");
        assert_eq!(assets.atlas.missing_tile_fallbacks(), 1);
        assert_eq!(assets.atlas.issues().len(), 1);
        assert_eq!(assets.atlas.issues()[0].path, "textures/blocks/石頭.png");
    }

    #[test]
    fn higher_priority_tga_overrides_lower_priority_png() {
        let root = TempData::new("tga-override");
        write_pack_files(&root);
        let base = GameTerrainAssets::load(&root.root).expect("load base vanilla assets");
        let dirt = base.atlas.tile_for_alias("dirt", 0).unwrap();
        assert_eq!(base.atlas.tile_pixel(dirt, 0, 0), Some([100, 70, 50, 255]));

        let extra = "user_pack";
        root.write(
            &format!("{extra}/textures/blocks/dirt.tga"),
            &encode_solid_tga(16, 16, [42, 24, 12, 255]),
        );
        let layer = PackLayer::from_dir("user", &root.root.join(extra)).expect("open extra pack");
        let layered = base
            .with_higher_priority_layers(std::slice::from_ref(&layer))
            .expect("layer extra pack");
        let dirt = layered.atlas.tile_for_alias("dirt", 0).unwrap();
        assert_eq!(
            layered.atlas.tile_pixel(dirt, 0, 0),
            Some([42, 24, 12, 255])
        );
    }

    #[test]
    fn higher_priority_layers_override_metadata_and_textures_in_dynamic_atlas() {
        let root = TempData::new("extra-layers");
        write_pack_files(&root);
        let base = GameTerrainAssets::load(&root.root).expect("load base vanilla assets");
        assert_eq!(base.stack.len(), 2);

        let extra = "user_pack";
        root.write(
            &format!("{extra}/textures/terrain_texture.json"),
            br#"{
                "texture_data": {
                    "stone": {"textures": "textures/blocks/stone_extra"},
                    "extra_alias": {"textures": "textures/blocks/extra"}
                }
            }"#,
        );
        root.write(
            &format!("{extra}/blocks.json"),
            br#"{
                "minecraft:stone": {"textures": "stone"},
                "minecraft:grass": {"textures": "extra_alias"},
                "minecraft:extra_block": {"textures": "extra_alias"}
            }"#,
        );
        root.write(
            &format!("{extra}/textures/blocks/stone_extra.png"),
            &encode_solid_png(16, 16, [1, 2, 3, 255]),
        );
        root.write(
            &format!("{extra}/textures/blocks/extra.png"),
            &encode_solid_png(16, 16, [9, 8, 7, 255]),
        );
        // Same path as the vanilla alias, no metadata override: the layered
        // stack must still pick the higher-priority PNG bytes.
        root.write(
            &format!("{extra}/textures/blocks/dirt.png"),
            &encode_solid_png(16, 16, [42, 24, 12, 255]),
        );
        let layer = PackLayer::from_dir("user", &root.root.join(extra)).expect("open extra pack");
        let layered = base
            .with_higher_priority_layers(std::slice::from_ref(&layer))
            .expect("layer extra pack");

        assert_eq!(layered.stack.len(), 3);
        assert_eq!(layered.stack.layers()[0].name, "user");
        assert_eq!(layered.stack.layers()[1].name, "vanilla_1.21.50");
        assert_eq!(layered.stack.layers()[2].name, "vanilla");
        assert_eq!(
            layered.terrain.entries["stone"],
            vec!["textures/blocks/stone_extra"]
        );
        assert_eq!(
            layered.terrain.entries["extra_alias"],
            vec!["textures/blocks/extra"]
        );
        assert_eq!(
            base.terrain.entries["stone"],
            vec!["textures/blocks/stone_overlay"]
        );
        assert_eq!(
            layered
                .blocks
                .resolve("minecraft:grass")
                .unwrap()
                .up
                .as_deref(),
            Some("extra_alias")
        );
        assert!(layered.blocks.resolve("minecraft:extra_block").is_some());

        let atlas = &layered.atlas;
        let stone = atlas.tile_for_alias("stone", 0).unwrap();
        assert_eq!(atlas.tile_pixel(stone, 0, 0), Some([1, 2, 3, 255]));
        let dirt = atlas.tile_for_alias("dirt", 0).unwrap();
        assert_eq!(atlas.tile_pixel(dirt, 0, 0), Some([42, 24, 12, 255]));
        let extra_faces = layered
            .block_face_tiles("minecraft:extra_block", 0)
            .unwrap();
        assert_eq!(
            extra_faces,
            [atlas.tile_for_alias("extra_alias", 0).unwrap(); 6]
        );
        assert_eq!(atlas.tile_pixel(extra_faces[0], 0, 0), Some([9, 8, 7, 255]));

        // Re-layering with no extra packs restores the vanilla-only assets
        // instead of accumulating previous extra layers.
        let vanilla_again = layered
            .with_higher_priority_layers(&[])
            .expect("restore vanilla layers");
        assert_eq!(vanilla_again.stack.len(), 2);
        assert_eq!(
            vanilla_again.terrain.entries["stone"],
            vec!["textures/blocks/stone_overlay"]
        );
        let dirt = vanilla_again.atlas.tile_for_alias("dirt", 0).unwrap();
        assert_eq!(
            vanilla_again.atlas.tile_pixel(dirt, 0, 0),
            Some([100, 70, 50, 255])
        );
    }

    #[test]
    #[ignore = "requires local Bedrock game data (set BOL_GAME_DATA_DIR or install game files)"]
    fn local_bedrock_game_data_builds_vanilla_atlas() {
        let dir = std::env::var(GAME_DATA_DIR_ENV)
            .ok()
            .map(PathBuf::from)
            .or_else(discover_game_data_dir)
            .expect("local Bedrock game data directory");
        let assets = GameTerrainAssets::load(&dir).expect("load local Bedrock game data");
        println!(
            "game-data={} layers={} aliases={} blocks={} tiles={} issues={} atlas={}x{}",
            dir.display(),
            assets.stack.len(),
            assets.terrain.entries.len(),
            assets.blocks.blocks.len(),
            assets.atlas.tile_count,
            assets.atlas.issues().len(),
            assets.atlas.width,
            assets.atlas.height
        );
        assert!(assets.terrain.entries.len() > 500);
        assert!(assets.blocks.blocks.len() > 200);
        assert_eq!(assets.atlas.width % GAME_ATLAS_TILE_SIZE, 0);
        assert_eq!(assets.atlas.height % GAME_ATLAS_TILE_SIZE, 0);
        assert_eq!(
            assets.atlas.rgba.len(),
            (assets.atlas.width * assets.atlas.height * 4) as usize
        );
        for alias in ["fern", "reeds"] {
            let tile = assets
                .atlas
                .tile_for_alias(alias, 0)
                .unwrap_or_else(|| panic!("expected {alias} tile"));
            assert_ne!(tile, 0, "{alias} TGA should decode to a non-missing tile");
            assert!(assets.atlas.tile_pixel(tile, 0, 0).is_some());
        }
        for block in [
            "minecraft:stone",
            "minecraft:grass",
            "minecraft:dirt",
            "minecraft:planks",
        ] {
            let faces = assets
                .block_face_tiles(block, 0)
                .unwrap_or_else(|| panic!("expected {block} texture mapping"));
            assert_ne!(faces[1], 0, "{block} should resolve a non-missing tile");
            assert!(assets.atlas.tile_pixel(faces[1], 0, 0).is_some());
        }
    }

    #[test]
    fn tile_pixel_lookup_handles_huge_declared_dimensions_without_overflow() {
        let atlas = GameTerrainAtlas {
            width: u32::MAX,
            height: 64,
            rgba: Vec::new(),
            tile_count: 5,
            aliases: HashMap::new(),
            issues: Vec::new(),
            missing_tile_fallbacks: 0,
        };
        assert_eq!(atlas.tile_pixel(0, 0, 0), None);
        assert_eq!(atlas.tile_pixel(4, 0, 0), None);
    }
}
