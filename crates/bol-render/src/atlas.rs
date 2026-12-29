//! Clean-room terrain texture atlas assembled from `bol-assets` procedural
//! `16x16` fallback tiles (`IMPL-013`; `ADR-0007`).
//!
//! Layout is a row-major grid of `16x16` tiles: texture layer ID `N` maps to
//! column `N % columns`, row `N / columns`. The default fallback atlas is
//! `4 x 4` tiles (`64x64` RGBA8): tile `0` is the missing-texture checkerboard
//! and tiles `1..=10` are the clean-room fallback tiles for the known block
//! IDs (tile `10`, `minecraft:oak_leaves`, is an alpha-cutout tile with
//! transparent gaps). Unused slots contain the missing-texture tile so an out-of-catalog
//! layer never renders invisible.

use bol_assets::{
    RgbaTile, TerrainTileRequest, generate_fallback_tile, missing_texture_tile,
};

/// Edge length of one atlas tile in texels. Must match the chunk shader's
/// `ATLAS_TILE_SIZE = 16u` and [`bol_assets::FALLBACK_TILE_SIZE`].
pub const TILE_SIZE: u32 = 16;

/// Number of tile columns in the default fallback atlas.
pub const ATLAS_COLUMNS: u32 = 4;
/// Number of tile rows in the default fallback atlas.
pub const ATLAS_ROWS: u32 = 4;
/// Width of the default fallback atlas in texels.
pub const ATLAS_WIDTH: u32 = ATLAS_COLUMNS * TILE_SIZE;
/// Height of the default fallback atlas in texels.
pub const ATLAS_HEIGHT: u32 = ATLAS_ROWS * TILE_SIZE;

/// Layer index of the magenta/black missing-texture checkerboard tile.
pub const MISSING_TILE_INDEX: u16 = 0;
/// Layer index for `"minecraft:stone"`.
pub const TILE_STONE: u16 = 1;
/// Layer index for `"minecraft:cobblestone"`.
pub const TILE_COBBLESTONE: u16 = 2;
/// Layer index for `"minecraft:dirt"`.
pub const TILE_DIRT: u16 = 3;
/// Layer index for `"minecraft:grass_block"`.
pub const TILE_GRASS_BLOCK: u16 = 4;
/// Layer index for `"minecraft:oak_planks"`.
pub const TILE_OAK_PLANKS: u16 = 5;
/// Layer index for `"minecraft:pale_oak_planks"`.
pub const TILE_PALE_OAK_PLANKS: u16 = 6;
/// Layer index for `"minecraft:water"`.
pub const TILE_WATER: u16 = 7;
/// Layer index for `"minecraft:sand"`.
pub const TILE_SAND: u16 = 8;
/// Layer index for `"minecraft:bedrock"`.
pub const TILE_BEDROCK: u16 = 9;
/// Layer index for `"minecraft:oak_leaves"` (cutout tile with alpha holes).
pub const TILE_OAK_LEAVES: u16 = 10;

/// Block identifier -> fallback atlas tile index table.
pub const FALLBACK_TILE_BLOCKS: [(&str, u16); 10] = [
    ("minecraft:stone", TILE_STONE),
    ("minecraft:cobblestone", TILE_COBBLESTONE),
    ("minecraft:dirt", TILE_DIRT),
    ("minecraft:grass_block", TILE_GRASS_BLOCK),
    ("minecraft:oak_planks", TILE_OAK_PLANKS),
    ("minecraft:pale_oak_planks", TILE_PALE_OAK_PLANKS),
    ("minecraft:water", TILE_WATER),
    ("minecraft:sand", TILE_SAND),
    ("minecraft:bedrock", TILE_BEDROCK),
    ("minecraft:oak_leaves", TILE_OAK_LEAVES),
];

/// Clean-room `terrain_texture.json` alias candidates per catalog block,
/// tried in order when composing a pack-supplied atlas (`IMPL-017`).
///
/// Bedrock's real `terrain_texture.json` uses per-block aliases such as
/// `planks_oak`/`leaves_oak`; these are documented clean-room guesses and a
/// wrong guess degrades to the block's fallback tile rather than failing.
const TERRAIN_TEXTURE_ALIASES: [(&str, &[&str]); 10] = [
    ("minecraft:stone", &["minecraft:stone"]),
    ("minecraft:cobblestone", &["minecraft:cobblestone"]),
    ("minecraft:dirt", &["minecraft:dirt"]),
    (
        "minecraft:grass_block",
        &[
            // `carried` is the untinted inventory grass top; the biome-tinted
            // `grass_block_top` is preferred next, then the side texture.
            "minecraft:grass_block_carried",
            "minecraft:grass_block_top",
            "minecraft:grass_block_side",
        ],
    ),
    ("minecraft:oak_planks", &["minecraft:planks_oak"]),
    ("minecraft:pale_oak_planks", &["minecraft:planks_pale_oak"]),
    ("minecraft:water", &["minecraft:water"]),
    ("minecraft:sand", &["minecraft:sand"]),
    ("minecraft:bedrock", &["minecraft:bedrock"]),
    (
        "minecraft:oak_leaves",
        &["minecraft:leaves_oak", "minecraft:leaves"],
    ),
];

/// Builds the atlas tile requests [`bol_assets::atlas::build_terrain_atlas_from_dir`]
/// / `build_terrain_atlas_from_map` need to compose a pack atlas: one request
/// per [`FALLBACK_TILE_BLOCKS`] entry, pairing each block's tile slot with its
/// [`TERRAIN_TEXTURE_ALIASES`] candidates.
#[must_use]
pub fn terrain_tile_requests() -> Vec<TerrainTileRequest> {
    FALLBACK_TILE_BLOCKS
        .iter()
        .map(|(block_id, index)| {
            let aliases = TERRAIN_TEXTURE_ALIASES
                .iter()
                .find_map(|(id, aliases)| (*id == *block_id).then_some(*aliases))
                .unwrap_or(&[]);
            TerrainTileRequest::new(block_id, *index, aliases)
        })
        .collect()
}

/// Resolves a block identifier (e.g. `"minecraft:stone"`) to its fallback
/// atlas tile index, returning [`MISSING_TILE_INDEX`] for unknown IDs.
#[must_use]
pub fn tile_index_for_block(block_id: &str) -> u16 {
    FALLBACK_TILE_BLOCKS
        .iter()
        .find_map(|(id, index)| (*id == block_id).then_some(*index))
        .unwrap_or(MISSING_TILE_INDEX)
}

/// Builds the default `64x64` RGBA8 clean-room fallback atlas from
/// `bol-assets`'s procedural `16x16` tiles.
#[must_use]
pub fn fallback_atlas_rgba() -> Vec<u8> {
    let mut atlas = vec![0u8; (ATLAS_WIDTH as usize) * (ATLAS_HEIGHT as usize) * 4];
    let missing = missing_texture_tile();
    for slot in 0..(ATLAS_COLUMNS * ATLAS_ROWS) as u16 {
        let tile = FALLBACK_TILE_BLOCKS
            .iter()
            .find_map(|(block_id, index)| {
                (*index == slot).then(|| generate_fallback_tile(block_id))
            })
            .unwrap_or_else(|| missing.clone());
        blit_tile(&mut atlas, slot, &tile);
    }
    atlas
}

fn blit_tile(atlas: &mut [u8], tile_index: u16, tile: &RgbaTile) {
    let tile_size = TILE_SIZE as usize;
    let atlas_width = ATLAS_WIDTH as usize;
    let col = usize::from(tile_index) % (ATLAS_COLUMNS as usize);
    let row = usize::from(tile_index) / (ATLAS_COLUMNS as usize);
    debug_assert!(row < ATLAS_ROWS as usize);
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
fn atlas_pixel(atlas: &[u8], x: u32, y: u32) -> [u8; 4] {
    let off = ((y * ATLAS_WIDTH + x) * 4) as usize;
    [atlas[off], atlas[off + 1], atlas[off + 2], atlas[off + 3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_size_matches_bol_assets_fallback_tiles() {
        assert_eq!(TILE_SIZE as usize, bol_assets::FALLBACK_TILE_SIZE);
        assert_eq!(ATLAS_WIDTH, 64);
        assert_eq!(ATLAS_HEIGHT, 64);
    }

    #[test]
    fn fallback_atlas_places_missing_catalog_and_unused_tiles() {
        let atlas = fallback_atlas_rgba();
        assert_eq!(atlas.len(), 64 * 64 * 4);

        // Slot 0 (col 0, row 0): missing-texture tile, top-left pixel magenta.
        assert_eq!(atlas_pixel(&atlas, 0, 0), [0xF8, 0x00, 0xF8, 0xFF]);

        // Slot 1 (col 1, row 0): stone fallback tile matches bol-assets.
        let stone = generate_fallback_tile("minecraft:stone");
        let expected = stone.pixel(0, 0).expect("16x16 fallback tile has origin");
        assert_eq!(
            atlas_pixel(&atlas, TILE_SIZE, 0),
            expected,
            "slot 1 must contain the generated stone tile at col 1, row 0"
        );

        // Saturated/unused slot 15 (col 3, row 3): missing-texture tile.
        let x = 3 * TILE_SIZE;
        let y = 3 * TILE_SIZE;
        assert_eq!(atlas_pixel(&atlas, x, y), [0xF8, 0x00, 0xF8, 0xFF]);

        // Slot 10 (col 2, row 2): cutout leaves tile carries opaque leaf
        // texels and fully transparent gap texels.
        let leaves_origin_x = 2 * TILE_SIZE;
        let leaves_origin_y = 2 * TILE_SIZE;
        let mut transparent = 0;
        let mut opaque = 0;
        for ty in 0..TILE_SIZE {
            for tx in 0..TILE_SIZE {
                let px = atlas_pixel(&atlas, leaves_origin_x + tx, leaves_origin_y + ty);
                if px[3] == 0 {
                    transparent += 1;
                } else if px[3] == 0xFF {
                    opaque += 1;
                }
            }
        }
        assert!(
            transparent > 0,
            "leaves atlas slot must contain alpha-0 texels"
        );
        assert!(opaque > 0, "leaves atlas slot must contain opaque texels");
    }

    #[test]
    fn block_lookup_covers_catalog_and_falls_back_to_missing() {
        assert_eq!(tile_index_for_block("minecraft:stone"), TILE_STONE);
        assert_eq!(tile_index_for_block("minecraft:bedrock"), TILE_BEDROCK);
        assert_eq!(
            tile_index_for_block("minecraft:oak_leaves"),
            TILE_OAK_LEAVES
        );
        assert_eq!(
            tile_index_for_block("minecraft:unknown_block"),
            MISSING_TILE_INDEX
        );
        assert_eq!(tile_index_for_block(""), MISSING_TILE_INDEX);
        for (block_id, index) in FALLBACK_TILE_BLOCKS {
            assert_eq!(tile_index_for_block(block_id), index);
            assert_ne!(index, MISSING_TILE_INDEX);
            assert!(index < (ATLAS_COLUMNS * ATLAS_ROWS) as u16);
        }
    }

    #[test]
    fn terrain_tile_requests_match_the_catalog() {
        let requests = terrain_tile_requests();
        assert_eq!(requests.len(), FALLBACK_TILE_BLOCKS.len());
        for ((block_id, index), request) in FALLBACK_TILE_BLOCKS.iter().zip(&requests) {
            assert_eq!(request.block_id, *block_id);
            assert_eq!(request.tile_index, *index);
            assert!(
                !request.aliases.is_empty(),
                "every catalog block needs at least one alias: {block_id}"
            );
        }
    }
}
