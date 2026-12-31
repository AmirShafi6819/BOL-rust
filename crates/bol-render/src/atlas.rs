//! Clean-room terrain texture atlas assembled from `bol-assets` procedural
//! `16x16` fallback tiles (`IMPL-013`; `ADR-0007`), plus tile-safe mipmap
//! chain generation (`IMPL-021`).
//!
//! Layout is a row-major grid of `16x16` tiles: texture layer ID `N` maps to
//! column `N % columns`, row `N / columns`. The default fallback atlas is
//! `4 x 4` tiles (`64x64` RGBA8): tile `0` is the missing-texture checkerboard
//! and tiles `1..=12` are the clean-room fallback tiles for the known block
//! IDs and the `grass_block` side face (tile `10`, `minecraft:oak_leaves`, is
//! an alpha-cutout tile with transparent gaps; tile `11`,
//! `minecraft:grass_block_side`, is the dirt-plus-turf side tile introduced
//! in `IMPL-022`; tile `12`, `minecraft:lava`, is the opaque lava tile
//! introduced in `M2-013`). Unused slots contain the missing-texture tile so
//! an out-of-catalog layer never renders invisible.
//!
//! Mipmaps are generated **per tile independently** by
//! [`generate_tile_mip_chain`]: each level halves both atlas dimensions until
//! every tile is `1x1` texel ([`TILE_MIP_LEVELS`] = `5` levels for `16x16`
//! tiles). Because averaging never crosses a tile boundary, adjacent tile
//! colors cannot bleed into each other at lower mip levels.
//!
//! Binary cutout tiles (base alpha values only `0`/`255` with both present,
//! e.g. `minecraft:oak_leaves`) are mipmapped as cutout masks so the shader's
//! `< 0.5` alpha test keeps the same coverage at distance: each lower-level
//! texel alpha is thresholded back to `0` or `255` (majority of the 2x2
//! sources) and its RGB is averaged only over opaque source texels, avoiding
//! transparent-fringe color bleed. Fully opaque and translucent tiles (e.g.
//! water alpha `0xCC`) keep the plain rounded RGBA box average.

use bol_assets::{RgbaTile, generate_fallback_tile, missing_texture_tile};

/// Edge length of one atlas tile in texels. Must match the chunk shader's
/// `ATLAS_TILE_SIZE = 16u` and [`bol_assets::FALLBACK_TILE_SIZE`].
pub const TILE_SIZE: u32 = 16;

/// Number of tile columns in the default fallback atlas.
pub const ATLAS_COLUMNS: u32 = 4;
/// Number of tile rows in the default fallback atlas.
pub const ATLAS_ROWS: u32 = 4;
/// Number of mip levels in a complete tile pyramid: level `0` is `16x16` per
/// tile and level `4` is `1x1` per tile.
pub const TILE_MIP_LEVELS: u32 = TILE_SIZE.trailing_zeros() + 1;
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
/// Layer index for `"minecraft:grass_block_side"` (the `grass_block` side
/// face tile; top uses [`TILE_GRASS_BLOCK`], bottom reuses [`TILE_DIRT`]).
pub const TILE_GRASS_SIDE: u16 = 11;
/// Layer index for `"minecraft:lava"` (`M2-013`).
pub const TILE_LAVA: u16 = 12;

/// Block/face identifier -> fallback atlas tile index table.
pub const FALLBACK_TILE_BLOCKS: [(&str, u16); 12] = [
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
    ("minecraft:grass_block_side", TILE_GRASS_SIDE),
    ("minecraft:lava", TILE_LAVA),
];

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

/// Errors from [`generate_tile_mip_chain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtlasMipError {
    /// Atlas width or height was zero.
    ZeroSized,
    /// Atlas width or height was not a multiple of [`TILE_SIZE`].
    NotTileAligned {
        /// Width supplied by the caller, in texels.
        width: u32,
        /// Height supplied by the caller, in texels.
        height: u32,
    },
    /// `rgba.len()` did not equal `width * height * 4`.
    SizeMismatch {
        /// Length actually supplied.
        got: usize,
        /// Length required for `width * height` RGBA8 texels.
        expected: usize,
    },
}

impl std::fmt::Display for AtlasMipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ZeroSized => write!(f, "atlas width and height must both be non-zero"),
            Self::NotTileAligned { width, height } => write!(
                f,
                "atlas dimensions {width}x{height} must be multiples of {}",
                TILE_SIZE
            ),
            Self::SizeMismatch { got, expected } => write!(
                f,
                "RGBA byte buffer length {got} does not match width*height*4 ({expected})"
            ),
        }
    }
}

impl std::error::Error for AtlasMipError {}

/// Generates a complete, tile-safe mipmap chain for an RGBA8 terrain atlas.
///
/// `width` and `height` must be non-zero multiples of [`TILE_SIZE`] and
/// `rgba.len()` must equal `width * height * 4`. The returned vector contains
/// [`TILE_MIP_LEVELS`] levels ordered finest-first:
///
/// - level `0` is `(width, height, rgba.to_vec())`;
/// - each following level halves both dimensions (`width >> k`, `height >> k`),
///   so a tile occupies `TILE_SIZE >> k` texels per side and the final level
///   is one texel per tile;
/// - every texel in level `k + 1` is the rounded 2x2 box average of the four
///   texels in the same tile of level `k`,
///   `(a + b + c + d + 2) / 4` per RGBA channel. Averaging is performed
///   **per tile**, never across tile boundaries, so adjacent tile colors
///   cannot bleed into each other at lower mip levels.
///
/// Tiles whose base level contains only binary alpha (`0`/`255`) with at
/// least one of each — cutout tiles like `minecraft:oak_leaves` — use
/// cutout-aware averaging instead: lower-level alpha is thresholded back to
/// `0`/`255` (2 or more opaque sources out of 4 produce `255`, otherwise `0`,
/// matching the cutout shader's `< 0.5` coverage boundary), and RGB is
/// averaged only over opaque (`alpha == 255`) source texels. All other tiles
/// (opaque, water-style translucent, or non-binary alpha) are byte-for-byte
/// identical to the plain rounded box average.
///
/// # Errors
///
/// Returns [`AtlasMipError`] if the dimensions are zero, not multiples of
/// [`TILE_SIZE`], or `rgba` has the wrong length.
pub fn generate_tile_mip_chain(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<(u32, u32, Vec<u8>)>, AtlasMipError> {
    if width == 0 || height == 0 {
        return Err(AtlasMipError::ZeroSized);
    }
    if width % TILE_SIZE != 0 || height % TILE_SIZE != 0 {
        return Err(AtlasMipError::NotTileAligned { width, height });
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|texels| texels.checked_mul(4))
        .ok_or(AtlasMipError::SizeMismatch {
            got: rgba.len(),
            expected: usize::MAX,
        })?;
    if rgba.len() != expected {
        return Err(AtlasMipError::SizeMismatch {
            got: rgba.len(),
            expected,
        });
    }

    let cols = width / TILE_SIZE;
    let rows = height / TILE_SIZE;
    let cutout_tiles: Vec<bool> = (0..rows)
        .flat_map(|tile_row| {
            (0..cols).map(move |tile_col| is_binary_cutout_tile(rgba, width, tile_col, tile_row))
        })
        .collect();
    let mut levels: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(TILE_MIP_LEVELS as usize);
    levels.push((width, height, rgba.to_vec()));

    for level in 1..TILE_MIP_LEVELS {
        let (prev_w, prev_h, prev_data) = {
            let (pw, ph, data) = &levels[levels.len() - 1];
            (*pw, *ph, data.as_slice())
        };
        let prev_tile_edge = TILE_SIZE >> (level - 1);
        let tile_edge = TILE_SIZE >> level;
        let next_w = prev_w / 2;
        let next_h = prev_h / 2;
        let mut next = vec![0u8; (next_w as usize) * (next_h as usize) * 4];

        for tile_row in 0..rows {
            for tile_col in 0..cols {
                let cutout = cutout_tiles[(tile_row * cols + tile_col) as usize];
                let src_origin_x = tile_col * prev_tile_edge;
                let src_origin_y = tile_row * prev_tile_edge;
                let dst_origin_x = tile_col * tile_edge;
                let dst_origin_y = tile_row * tile_edge;
                for ty in 0..tile_edge {
                    for tx in 0..tile_edge {
                        let sx = src_origin_x + tx * 2;
                        let sy = src_origin_y + ty * 2;
                        let dst_offset =
                            (((dst_origin_y + ty) * next_w + (dst_origin_x + tx)) * 4) as usize;
                        if cutout {
                            let mut opaque_count = 0u32;
                            let mut rgb = [0u32; 3];
                            for dy in 0..2 {
                                for dx in 0..2 {
                                    let offset = (((sy + dy) * prev_w + (sx + dx)) * 4) as usize;
                                    if prev_data[offset + 3] == 0xFF {
                                        opaque_count += 1;
                                        rgb[0] += u32::from(prev_data[offset]);
                                        rgb[1] += u32::from(prev_data[offset + 1]);
                                        rgb[2] += u32::from(prev_data[offset + 2]);
                                    }
                                }
                            }
                            for (channel, sum) in rgb.into_iter().enumerate() {
                                let average = (sum + opaque_count / 2)
                                    .checked_div(opaque_count)
                                    .unwrap_or(0);
                                next[dst_offset + channel] = average as u8;
                            }
                            // Majority coverage keeps binary alpha: >= 2 of 4
                            // opaque texels survives the shader's < 0.5 cutout
                            // discard as opaque (255); all others become 0.
                            next[dst_offset + 3] = if opaque_count >= 2 { 0xFF } else { 0 };
                        } else {
                            for channel in 0..4u32 {
                                let sample = |dx: u32, dy: u32| -> u32 {
                                    let offset = (((sy + dy) * prev_w + (sx + dx)) * 4) as usize
                                        + channel as usize;
                                    u32::from(prev_data[offset])
                                };
                                let sum = sample(0, 0) + sample(1, 0) + sample(0, 1) + sample(1, 1);
                                next[dst_offset + channel as usize] = ((sum + 2) / 4) as u8;
                            }
                        }
                    }
                }
            }
        }
        levels.push((next_w, next_h, next));
    }
    Ok(levels)
}

/// Returns true when a base-level tile uses only binary cutout alpha
/// (`0`/`255`) and contains both fully transparent and fully opaque texels.
fn is_binary_cutout_tile(data: &[u8], atlas_width: u32, tile_col: u32, tile_row: u32) -> bool {
    let mut has_transparent = false;
    let mut has_opaque = false;
    let origin_x = tile_col * TILE_SIZE;
    let origin_y = tile_row * TILE_SIZE;
    for ty in 0..TILE_SIZE {
        for tx in 0..TILE_SIZE {
            let offset = (((origin_y + ty) * atlas_width + (origin_x + tx)) * 4) as usize + 3;
            match data[offset] {
                0 => has_transparent = true,
                0xFF => has_opaque = true,
                _ => return false,
            }
        }
    }
    has_transparent && has_opaque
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

        // Slot 11 (col 3, row 2): grass side fallback matches bol-assets.
        let side = generate_fallback_tile("minecraft:grass_block_side");
        let side_expected = side.pixel(0, 0).expect("16x16 fallback tile has origin");
        assert_eq!(
            atlas_pixel(&atlas, 3 * TILE_SIZE, 2 * TILE_SIZE),
            side_expected,
            "slot 11 must contain the generated grass side tile at col 3, row 2"
        );

        // Slot 12 (col 0, row 3): lava fallback matches bol-assets.
        let lava = generate_fallback_tile("minecraft:lava");
        let lava_expected = lava.pixel(0, 0).expect("16x16 fallback tile has origin");
        assert_eq!(
            atlas_pixel(&atlas, 0, 3 * TILE_SIZE),
            lava_expected,
            "slot 12 must contain the generated lava tile at col 0, row 3"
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
            tile_index_for_block("minecraft:grass_block_side"),
            TILE_GRASS_SIDE
        );
        assert_eq!(TILE_GRASS_SIDE, 11);
        assert_eq!(TILE_LAVA, 12);
        assert_eq!(tile_index_for_block("minecraft:lava"), TILE_LAVA);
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
    fn tile_mip_chain_has_five_levels_and_halves_dimensions() {
        assert_eq!(TILE_MIP_LEVELS, 5);
        let input = vec![0u8; 64 * 64 * 4];
        let chain = generate_tile_mip_chain(64, 64, &input).expect("valid 64x64 atlas");
        let dims: Vec<(u32, u32)> = chain.iter().map(|(w, h, _)| (*w, *h)).collect();
        assert_eq!(dims, vec![(64, 64), (32, 32), (16, 16), (8, 8), (4, 4)]);
        assert_eq!(chain.len(), TILE_MIP_LEVELS as usize);
        assert_eq!(chain[0].2, input);
        for (w, h, data) in &chain {
            assert_eq!(data.len(), (*w as usize) * (*h as usize) * 4);
        }

        // Non-square multiple-of-16 atlas ends with one texel per tile.
        let input = vec![0u8; 32 * 64 * 4];
        let chain = generate_tile_mip_chain(32, 64, &input).expect("valid 32x64 atlas");
        let dims: Vec<(u32, u32)> = chain.iter().map(|(w, h, _)| (*w, *h)).collect();
        assert_eq!(dims, vec![(32, 64), (16, 32), (8, 16), (4, 8), (2, 4)]);
    }

    #[test]
    fn tile_mip_chain_averages_per_tile_without_cross_tile_bleed() {
        let width = 64usize;
        let height = 64usize;
        let mut rgba = vec![0u8; width * height * 4];
        let mut set_px = |x: usize, y: usize, px: [u8; 4]| {
            let off = (y * width + x) * 4;
            rgba[off..off + 4].copy_from_slice(&px);
        };

        // Tile 0 (col 0, row 0): known 2x2 block at its top-left with values
        // exercising rounding on every channel.
        set_px(0, 0, [1, 2, 3, 4]);
        set_px(1, 0, [5, 6, 7, 8]);
        set_px(0, 1, [9, 10, 11, 12]);
        set_px(1, 1, [13, 14, 15, 16]);

        // Tile 2 (col 2, row 0): red channel stays 254 (255 would clamp/overflow
        // if the average were not computed in u32) and alpha [1,1,1,2] rounds
        // to (5 + 2) / 4 = 1.
        set_px(32, 0, [254, 0, 0, 1]);
        set_px(33, 0, [254, 0, 0, 1]);
        set_px(32, 1, [254, 0, 0, 1]);
        set_px(33, 1, [254, 0, 0, 2]);

        // Tile 1 (col 1, row 0): pure red; tile 4 (col 0, row 1): pure blue.
        for y in 0..16 {
            for x in 16..32 {
                set_px(x, y, [255, 0, 0, 255]);
            }
            for x in 0..16 {
                set_px(x, 16 + y, [0, 0, 255, 255]);
            }
        }

        let chain = generate_tile_mip_chain(64, 64, &rgba).expect("valid atlas");
        let px = |level: usize, x: u32, y: u32| -> [u8; 4] {
            let (w, _, data) = &chain[level];
            let off = ((y * *w + x) * 4) as usize;
            [data[off], data[off + 1], data[off + 2], data[off + 3]]
        };

        // (1+5+9+13+2)/4=7, (2+6+10+14+2)/4=8, (3+7+11+15+2)/4=9,
        // (4+8+12+16+2)/4=10.
        assert_eq!(px(1, 0, 0), [7, 8, 9, 10]);
        // Rounding check on tile 2 (col 2, row 0 -> level-1 origin x=16, y=0).
        assert_eq!(px(1, 16, 0), [254, 0, 0, 1]);

        // At every mip level, tile 1 (red) and tile 4 (blue) stay pure and
        // adjacent tiles do not bleed into one another.
        for level in 1..chain.len() {
            let tile_edge = TILE_SIZE >> level;
            let red_x = tile_edge; // col 1 origin
            let blue_y = tile_edge; // row 1 origin
            assert_eq!(px(level, red_x, 0), [255, 0, 0, 255], "level {level} red");
            assert_eq!(px(level, 0, blue_y), [0, 0, 255, 255], "level {level} blue");
            // Tile 0 starts dark and never picks up neighbor red/blue.
            let dark = px(level, 0, 0);
            assert!(
                dark[0] < 30 && dark[1] < 30 && dark[2] < 30,
                "level {level} tile 0: {dark:?}"
            );
        }
    }

    #[test]
    fn tile_mip_chain_preserves_cutout_alpha_and_ignores_transparent_rgb() {
        let width = 64usize;
        let height = 64usize;
        let mut rgba = vec![0u8; width * height * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[96, 96, 96, 255]);
        }
        let set_px = |rgba: &mut [u8], x: usize, y: usize, px: [u8; 4]| {
            let off = (y * width + x) * 4;
            rgba[off..off + 4].copy_from_slice(&px);
        };

        // Tile 10 (col 2, row 2; origin 32,32): binary-alpha cutout tile.
        // 2x2 block (0,0): one opaque red + three transparent green pixels;
        // transparent RGB must never contribute to the mip RGB.
        set_px(&mut rgba, 32, 32, [200, 40, 20, 255]);
        for (x, y) in [(33, 32), (32, 33), (33, 33)] {
            set_px(&mut rgba, x, y, [0, 255, 0, 0]);
        }
        // Block (1,0): two opaque texels + two transparent wild colors.
        set_px(&mut rgba, 34, 32, [100, 50, 20, 255]);
        set_px(&mut rgba, 35, 32, [200, 100, 60, 255]);
        set_px(&mut rgba, 34, 33, [255, 0, 255, 0]);
        set_px(&mut rgba, 35, 33, [0, 255, 0, 0]);
        // Block (2,0): three opaque texels + one transparent texel.
        set_px(&mut rgba, 36, 32, [10, 20, 30, 255]);
        set_px(&mut rgba, 37, 32, [20, 30, 40, 255]);
        set_px(&mut rgba, 36, 33, [30, 40, 50, 255]);
        set_px(&mut rgba, 37, 33, [250, 250, 250, 0]);

        // Tile 7 (col 3, row 1; origin 48,16): water-style translucent alpha
        // 0xCC is non-binary and must keep the plain linear box average.
        for y in 16..32 {
            for x in 48..64 {
                set_px(&mut rgba, x, y, [44, 110, 200, 204]);
            }
        }

        let chain = generate_tile_mip_chain(64, 64, &rgba).expect("valid atlas");
        let px = |level: usize, x: u32, y: u32| -> [u8; 4] {
            let (w, _, data) = &chain[level];
            let off = ((y * *w + x) * 4) as usize;
            [data[off], data[off + 1], data[off + 2], data[off + 3]]
        };

        // Level 1 tile 10 origin is (2*8, 2*8) = (16,16).
        // One opaque of four -> transparent alpha, but RGB still averaged
        // from opaque texels only (no green fringe).
        assert_eq!(px(1, 16, 16), [200, 40, 20, 0]);
        // Two opaque of four -> opaque alpha, average of opaque RGB only.
        assert_eq!(px(1, 17, 16), [150, 75, 40, 255]);
        // Three opaque of four -> opaque alpha, average of opaque RGB only.
        assert_eq!(px(1, 18, 16), [20, 30, 40, 255]);
        // Four untouched opaque gray texels keep the normal rounded average.
        assert_eq!(px(1, 19, 16), [96, 96, 96, 255]);

        // Water tile 7 level-1 origin (3*8, 1*8) = (24,8) stays byte-identical
        // to the plain rounded average (alpha remains 204, not 0/255).
        assert_eq!(px(1, 24, 8), [44, 110, 200, 204]);

        // Alpha stays strictly binary for the cutout tile at every level.
        for level in 0..chain.len() {
            let tile_edge = TILE_SIZE >> level as u32;
            let origin_x = 2 * tile_edge;
            let origin_y = 2 * tile_edge;
            for y in 0..tile_edge {
                for x in 0..tile_edge {
                    let alpha = px(level, origin_x + x, origin_y + y)[3];
                    assert!(
                        alpha == 0 || alpha == 255,
                        "level {level} ({x},{y}) alpha {alpha} must stay binary"
                    );
                }
            }
        }
    }

    #[test]
    fn fallback_leaves_mips_keep_binary_alpha() {
        let atlas = fallback_atlas_rgba();
        let chain =
            generate_tile_mip_chain(ATLAS_WIDTH, ATLAS_HEIGHT, &atlas).expect("valid fallback");
        for (level, (w, _, data)) in chain.iter().enumerate() {
            let tile_edge = TILE_SIZE >> level as u32;
            let origin_x = u32::from(TILE_OAK_LEAVES % ATLAS_COLUMNS as u16) * tile_edge;
            let origin_y = u32::from(TILE_OAK_LEAVES / ATLAS_COLUMNS as u16) * tile_edge;
            let mut transparent = 0usize;
            let mut opaque = 0usize;
            for y in 0..tile_edge {
                for x in 0..tile_edge {
                    let off = (((origin_y + y) * *w + origin_x + x) * 4) as usize + 3;
                    match data[off] {
                        0 => transparent += 1,
                        255 => opaque += 1,
                        other => {
                            panic!("level {level} leaves ({x},{y}) alpha {other} must stay binary")
                        }
                    }
                }
            }
            if level == 0 {
                assert!(transparent > 0, "base leaves tile needs transparent gaps");
                assert!(opaque > 0, "base leaves tile needs opaque leaf texels");
            }
            assert!(
                opaque > 0,
                "level {level} leaves tile loses opaque coverage"
            );
        }
    }

    #[test]
    fn tile_mip_chain_rejects_bad_dimensions_and_lengths() {
        assert_eq!(
            generate_tile_mip_chain(0, 64, &[]).unwrap_err(),
            AtlasMipError::ZeroSized
        );
        assert_eq!(
            generate_tile_mip_chain(64, 0, &[]).unwrap_err(),
            AtlasMipError::ZeroSized
        );
        assert_eq!(
            generate_tile_mip_chain(30, 64, &[]).unwrap_err(),
            AtlasMipError::NotTileAligned {
                width: 30,
                height: 64
            }
        );
        assert_eq!(
            generate_tile_mip_chain(64, 18, &[]).unwrap_err(),
            AtlasMipError::NotTileAligned {
                width: 64,
                height: 18
            }
        );
        let too_short = vec![0u8; 64 * 64 * 4 - 4];
        assert_eq!(
            generate_tile_mip_chain(64, 64, &too_short).unwrap_err(),
            AtlasMipError::SizeMismatch {
                got: too_short.len(),
                expected: 64 * 64 * 4
            }
        );
    }
}
