//! Terrain texture atlas construction and coordinate mapping (`IMPL-013`).
//!
//! Builds one RGBA8 atlas image out of [`bol_assets::fallback::RgbaTile`]
//! tiles (the clean-room procedural fallbacks from ADR-0007 -- never
//! proprietary Minecraft art) and computes, per packed quad corner, the
//! atlas UV the chunk shader must sample. The tile grid layout and the
//! corner -> UV mapping implemented here are mirrored exactly by
//! `CHUNK_SHADER_SOURCE` in [`crate::shader`]; the two must stay in
//! lockstep.

use bol_assets::fallback::{FALLBACK_TILE_SIZE, RgbaTile, generate_fallback_tile};
use bol_assets::terrain::TerrainTextureAtlasMap;

/// Hard cap on atlas pixel width and height. Far above any plausible fallback
/// atlas (a 512-tile atlas of 16px tiles is 128px per side) and at or below
/// `wgpu`'s default 8192 max 2D texture dimension, so a bad tile size can
/// never allocate (or ask the GPU for) an unaddressable image.
pub const MAX_ATLAS_PIXELS_PER_SIDE: u32 = 8192;

/// Errors from packing a tile list into an atlas image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtlasError {
    /// The tile list was empty (an atlas with no tiles has no defined grid).
    EmptyTileList,
    /// A tile was larger than the requested tile size and would overwrite
    /// its neighbors in the grid.
    TileTooLarge {
        /// Index of the offending tile in the input slice.
        tile_index: usize,
        /// The tile's edge length in pixels.
        tile_size: usize,
        /// The atlas' requested uniform tile edge length in pixels.
        requested_tile_size: usize,
    },
    /// The requested grid would produce more pixels than a `u32` can
    /// address (wgpu texture extents are `u32`).
    AtlasDimensionOverflow {
        /// Total pixel count the requested grid would need.
        requested_pixels: u64,
    },
}

impl std::fmt::Display for AtlasError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyTileList => {
                write!(f, "cannot build an atlas from an empty tile list")
            }
            Self::TileTooLarge {
                tile_index,
                tile_size,
                requested_tile_size,
            } => write!(
                f,
                "tile {tile_index} is {tile_size}px wide but the atlas tile size is \
                 {requested_tile_size}px; it would overwrite neighboring tiles"
            ),
            Self::AtlasDimensionOverflow { requested_pixels } => write!(
                f,
                "requested atlas needs {requested_pixels} pixels, which exceeds the \
                 u32-addressable texture extent"
            ),
        }
    }
}

impl std::error::Error for AtlasError {}

/// A fully-packed atlas image plus the grid geometry the chunk shader needs
/// to map `texture_layer_id` onto it.
///
/// The grid is always a full `tiles_per_row x tiles_per_row` square of
/// `tile_size`-pixel tiles (`tiles_per_row == ceil(sqrt(tile_count))`), so
/// `width == height == tiles_per_row * tile_size` and the shader can divide
/// both UV axes by one constant. Slots beyond `tile_count` (when
/// `tile_count` is not a perfect square) stay fully transparent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedAtlas {
    /// Row-major RGBA8 pixels, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
    /// Atlas width in pixels (`tiles_per_row * tile_size`).
    pub width: u32,
    /// Atlas height in pixels (`tiles_per_row * tile_size`).
    pub height: u32,
    /// Tile grid columns (and rows); the shader divides `texture_layer_id`
    /// by this.
    pub tiles_per_row: u32,
    /// Uniform tile edge length in pixels (`16` for bol-assets fallbacks).
    pub tile_size: u32,
    /// Number of real (non-empty) tiles packed at the front of the grid.
    pub tile_count: u32,
}

impl PackedAtlas {
    /// The atlas' width and height in pixels, ready for an upload call.
    #[must_use]
    pub fn pixel_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Side length of the square tile grid needed to hold `tile_count` tiles:
/// the ceiling of the square root (`1 -> 1`, `4 -> 2`, `5 -> 3`, ...).
///
/// Returns `None` if the grid side does not fit in `u32` (so the resulting
/// pixel extent is not addressable either).
#[must_use]
pub fn atlas_dimension(tile_count: usize) -> Option<u32> {
    if tile_count == 0 {
        return None;
    }
    let side = (tile_count as f64).sqrt().ceil();
    if side > f64::from(u32::MAX) {
        return None;
    }
    let side = side as u32;
    debug_assert!(u64::from(side) * u64::from(side) >= tile_count as u64);
    Some(side)
}

/// Total atlas pixel width/height for a grid of `tiles_per_row` columns of
/// `tile_size`-pixel tiles. `None` if the extent overflows `u32`.
///
/// This mirrors [`PackedAtlas`]'s `width`/`height` and is used by
/// [`crate::renderer::Renderer::upload_terrain_atlas`] to validate uploads
/// against the declared grid before touching the GPU.
#[must_use]
pub fn atlas_pixel_size(tiles_per_row: u32, tile_size: u32) -> Option<u32> {
    tiles_per_row.checked_mul(tile_size)
}

/// Packs `tiles` (row-major, tile 0 first) into a square-grid atlas image
/// of `tile_size`-pixel tiles. A tile smaller than `tile_size` is placed at
/// the top-left of its slot; the remaining slots (when `tiles.len()` is not
/// a perfect square) stay fully transparent.
///
/// # Errors
///
/// Returns [`AtlasError`] if `tiles` is empty, any tile exceeds
/// `tile_size`, or the resulting grid exceeds
/// [`MAX_ATLAS_PIXELS_PER_SIDE`] pixels on either side.
pub fn pack_atlas_rgba8(tiles: &[RgbaTile], tile_size: usize) -> Result<PackedAtlas, AtlasError> {
    if tiles.is_empty() {
        return Err(AtlasError::EmptyTileList);
    }
    for (index, tile) in tiles.iter().enumerate() {
        let max_tile_bytes = (tile_size as u64)
            .checked_mul(tile_size as u64)
            .and_then(|px| px.checked_mul(4));
        let too_large = match max_tile_bytes {
            Some(max) => u64::try_from(tile.pixels.len()).is_ok_and(|len| len > max),
            // `tile_size * tile_size * 4` itself overflows u64/u32 space.
            None => true,
        };
        if too_large {
            let tile_px = tile.pixels.len() / 4;
            let side = (tile_px as f64).sqrt().round() as usize;
            return Err(AtlasError::TileTooLarge {
                tile_index: index,
                tile_size: side,
                requested_tile_size: tile_size,
            });
        }
    }

    let tile_count = tiles.len();
    let tiles_per_row = usize::from(atlas_dimension(tile_count).ok_or(
        AtlasError::AtlasDimensionOverflow {
            requested_pixels: u64::try_from(tile_count)
                .unwrap_or(u64::MAX)
                .saturating_mul(tile_size as u64),
        },
    )?);

    // Full square grid: one constant (tiles_per_row) drives both UV axes in
    // the shader; see PackedAtlas's docs and `tile_uv`.
    let width_u64 = u64::from(atlas_pixel_size(tiles_per_row as u32, tile_size as u32).ok_or(
        AtlasError::AtlasDimensionOverflow {
            requested_pixels: u64::from(tiles_per_row as u64)
                .saturating_mul(tile_size as u64)
                .saturating_mul(tile_size as u64),
        },
    )?);
    let height_u64 = width_u64;
    if width_u64 > u64::from(MAX_ATLAS_PIXELS_PER_SIDE)
        || height_u64 > u64::from(MAX_ATLAS_PIXELS_PER_SIDE)
    {
        return Err(AtlasError::AtlasDimensionOverflow {
            requested_pixels: width_u64.saturating_mul(height_u64),
        });
    }
    let width = width_u64 as usize;
    let height = height_u64 as usize;

    let mut rgba = vec![0u8; width * height * 4];
    for (index, tile) in tiles.iter().enumerate() {
        let col = index % tiles_per_row;
        let row = index / tiles_per_row;
        let base_x = col * tile_size;
        let base_y = row * tile_size;
        // Copy only the pixels the tile actually has (bol-assets RgbaTile is
        // always 16x16, but stay safe for any square tile), clipped to the
        // slot size.
        let tile_side = (tile.pixels.len() / 4).isqrt();
        let copy_px = tile_size.min(tile_side);
        for y in 0..copy_px {
            let src_off = y * tile_side * 4;
            let src = &tile.pixels[src_off..src_off + copy_px * 4];
            let dst_off = ((base_y + y) * width + base_x) * 4;
            rgba[dst_off..dst_off + copy_px * 4].copy_from_slice(src);
        }
    }

    Ok(PackedAtlas {
        rgba,
        width: width as u32,
        height: height as u32,
        tiles_per_row: tiles_per_row as u32,
        tile_size: tile_size as u32,
        tile_count: tile_count as u32,
    })
}

/// Builds the clean-room fallback terrain atlas for `block_ids` (e.g.
/// `"minecraft:stone"`): tile `i` of the returned atlas is the procedural
/// fallback tile for `block_ids[i]`, in order, so `texture_layer_id = i`
/// samples exactly that block's tile. Unknown block ids get the magenta/
/// black missing-texture checkerboard, never proprietary art.
///
/// # Errors
///
/// Returns [`AtlasError`] if the resulting grid exceeds
/// [`MAX_ATLAS_PIXELS_PER_SIDE`] pixels on either side (only possible for
/// absurd block-id counts).
pub fn build_fallback_atlas(block_ids: &[&str]) -> Result<PackedAtlas, AtlasError> {
    let tiles: Vec<RgbaTile> = block_ids.iter().copied().map(generate_fallback_tile).collect();
    pack_atlas_rgba8(&tiles, FALLBACK_TILE_SIZE)
}

/// Collects the alias names of a parsed [`TerrainTextureAtlasMap`] in sorted
/// order, so a fallback atlas built from them has a deterministic tile
/// layout across runs.
#[must_use]
pub fn terrain_atlas_map_aliases(map: &TerrainTextureAtlasMap) -> Vec<String> {
    let mut aliases: Vec<String> = map.entries.keys().cloned().collect();
    aliases.sort();
    aliases
}

/// Computes the atlas UV for one packed quad corner, mirroring the chunk
/// shader's vertex-side decode (`CHUNK_SHADER_SOURCE`) exactly.
///
/// Mapping (must stay in lockstep with the shader):
/// - `uv_corner & 1` selects left/right (`u`), `uv_corner >> 1` selects
///   top/bottom (`v`): corner `0` = bottom-left, `1` = bottom-right,
///   `2` = top-right, `3` = top-left of the tile in texture space (`v = 0`
///   is the top row of the RGBA image);
/// - the corner UV is inset by a half texel from the tile edge so nearest
///   filtering can never bleed across the atlas seam;
/// - `tile_index` maps row-major onto the `tiles_per_row`-column grid.
#[must_use]
pub fn tile_uv(tile_index: u32, corner: u32, tiles_per_row: u32, tile_size: u32) -> [f32; 2] {
    let half_texel = 0.5 / f32::from(tile_size);
    let um = f32::from(corner & 1);
    let vm = f32::from(corner >> 1);
    let local_u = half_texel + um * (1.0 - 2.0 * half_texel);
    let local_v = half_texel + vm * (1.0 - 2.0 * half_texel);
    let tile_x = f32::from(tile_index % tiles_per_row);
    let tile_y = f32::from(tile_index / tiles_per_row);
    [
        (tile_x + local_u) / f32::from(tiles_per_row),
        (tile_y + local_v) / f32::from(tiles_per_row),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_assets::fallback::missing_texture_tile;

    #[test]
    fn atlas_dimension_matches_the_square_grid_layout() {
        let expected: &[(usize, u32)] = &[
            (1, 1),
            (2, 2),
            (3, 2),
            (4, 2),
            (5, 3),
            (8, 3),
            (9, 3),
            (16, 4),
            (17, 5),
            (256, 16),
            (257, 17),
        ];
        for &(count, side) in expected {
            assert_eq!(atlas_dimension(count), Some(side), "tiles: {count}");
        }
        assert_eq!(atlas_dimension(0), None);
    }

    #[test]
    fn atlas_pixel_size_multiplies_tile_size_by_grid_side() {
        // 2 tiles of 16px -> 2x2 grid -> 32x32 pixels.
        assert_eq!(atlas_pixel_size(2, 16), Some(32));
        // 5 tiles of 16px -> 3x3 grid -> 48x48 pixels.
        assert_eq!(atlas_pixel_size(5, 16), Some(48));
        assert_eq!(atlas_pixel_size(1, 16), Some(16));
        assert_eq!(atlas_pixel_size(0, 16), Some(0));
        // Overflow is reported instead of wrapping.
        assert_eq!(atlas_pixel_size(u32::MAX, 2), None);
    }

    #[test]
    fn pack_atlas_places_tiles_row_major_with_empty_trailing_slots() {
        // Five distinct 16x16 tiles -> a 3x3-tile (48x48 px) grid; slots 5..9
        // are empty and must stay fully transparent.
        let colors: [[u8; 4]; 5] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
            [255, 0, 255, 255],
        ];
        let tiles: Vec<RgbaTile> = colors.iter().map(|&c| RgbaTile::solid(c)).collect();
        let atlas = pack_atlas_rgba8(&tiles, 16).expect("five solid tiles must pack");
        assert_eq!(atlas.width, 48);
        assert_eq!(atlas.height, 48);
        assert_eq!(atlas.tiles_per_row, 3);
        assert_eq!(atlas.tile_size, 16);
        assert_eq!(atlas.tile_count, 5);
        assert_eq!(atlas.rgba.len(), 48 * 48 * 4);

        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let off = ((y * atlas.width + x) * 4) as usize;
            [
                atlas.rgba[off],
                atlas.rgba[off + 1],
                atlas.rgba[off + 2],
                atlas.rgba[off + 3],
            ]
        };
        // Tile 0 occupies pixels 0..16 x 0..16 (top-left slot).
        assert_eq!(pixel(0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(15, 15), [255, 0, 0, 255]);
        // Tile 1 is the top-middle slot, tiles 3/4 fill the middle row.
        assert_eq!(pixel(16, 0), [0, 255, 0, 255]);
        assert_eq!(pixel(0, 16), [255, 255, 0, 255]);
        assert_eq!(pixel(16, 16), [255, 0, 255, 255]);
        // Slot 5 (third column of the middle row) and the whole bottom row
        // are empty and stay transparent.
        assert_eq!(pixel(32, 16), [0, 0, 0, 0]);
        assert_eq!(pixel(0, 32), [0, 0, 0, 0]);
        assert_eq!(pixel(47, 47), [0, 0, 0, 0]);
    }

    #[test]
    fn pack_atlas_rejects_an_empty_tile_list() {
        assert_eq!(pack_atlas_rgba8(&[], 16), Err(AtlasError::EmptyTileList));
    }

    #[test]
    fn pack_atlas_rejects_tiles_larger_than_the_requested_tile_size() {
        let big = RgbaTile {
            pixels: vec![9; 32 * 32 * 4],
        };
        assert_eq!(
            pack_atlas_rgba8(&[big], 16),
            Err(AtlasError::TileTooLarge {
                tile_index: 0,
                tile_size: 32,
                requested_tile_size: 16,
            })
        );
    }

    #[test]
    fn pack_atlas_rejects_atlases_beyond_the_max_pixel_side() {
        // Four real 16x16 tiles with an absurd tile size: the 2x2 grid would
        // need a 2^31-pixel-wide atlas, far beyond MAX_ATLAS_PIXELS_PER_SIDE
        // and any addressable GPU texture, and must be rejected before any
        // allocation happens.
        let tiles = vec![RgbaTile::solid([1, 2, 3, 4]); 4];
        let result = pack_atlas_rgba8(&tiles, 1usize << 30);
        assert!(
            matches!(result, Err(AtlasError::AtlasDimensionOverflow { .. })),
            "a 2^31-pixel-per-side atlas must be rejected: {result:?}"
        );
    }

    #[test]
    fn fallback_atlas_uses_generation_order_and_fills_every_slot() {
        let atlas = build_fallback_atlas(&["minecraft:stone", "minecraft:grass_block"])
            .expect("two fallback tiles must pack");
        // Two tiles -> a full 2x2 square grid of 16px tiles.
        assert_eq!((atlas.width, atlas.height), (32, 32));
        assert_eq!(atlas.tiles_per_row, 2);
        assert_eq!(atlas.tile_count, 2);

        let stone = generate_fallback_tile("minecraft:stone");
        let grass = generate_fallback_tile("minecraft:grass_block");
        assert_ne!(stone, grass);
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let off = ((y * atlas.width + x) * 4) as usize;
            [
                atlas.rgba[off],
                atlas.rgba[off + 1],
                atlas.rgba[off + 2],
                atlas.rgba[off + 3],
            ]
        };
        // Tile 0 (stone) is the top-left slot, tile 1 (grass) the top-right.
        assert_eq!(pixel(3, 5), stone.pixel(3, 5).expect("in-tile pixel"));
        assert_eq!(pixel(19, 5), grass.pixel(3, 5).expect("in-tile pixel"));
        // Slots 2..4 (bottom row of the 2x2 grid) stay transparent.
        assert_eq!(pixel(0, 20), [0, 0, 0, 0]);
        assert_eq!(pixel(31, 31), [0, 0, 0, 0]);

        // A single-tile atlas is exactly the tile image.
        let single = build_fallback_atlas(&["minecraft:stone"]).expect("one tile packs");
        assert_eq!((single.width, single.height), (16, 16));
        assert_eq!(single.rgba, stone.pixels);

        // Unknown ids get the missing-texture checkerboard, still 16x16.
        let missing = build_fallback_atlas(&["totally:unknown_block"]).expect("one tile packs");
        assert_eq!(missing.rgba, missing_texture_tile().pixels);
    }

    #[test]
    fn terrain_atlas_map_aliases_are_sorted() {
        let map = TerrainTextureAtlasMap {
            atlas_name: "atlas.terrain".into(),
            entries: [
                ("zinc_block".to_string(), vec!["textures/blocks/zinc".to_string()]),
                ("dirt".to_string(), vec!["textures/blocks/dirt".to_string()]),
                ("cobblestone".to_string(), vec!["textures/blocks/cobble".to_string()]),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            terrain_atlas_map_aliases(&map),
            vec!["cobblestone", "dirt", "zinc_block"]
        );
        assert!(terrain_atlas_map_aliases(&TerrainTextureAtlasMap::default()).is_empty());
    }

    #[test]
    fn tile_uv_maps_the_four_corners_to_the_half_texel_inset_tile_corners() {
        let hx = 0.5 / 16.0;
        // Corner 0 = bottom-left (v near 1), 1 = bottom-right, 2 = top-right,
        // 3 = top-left, for tile 0 of a 1-tile atlas.
        assert_eq!(tile_uv(0, 0, 1, 16), [hx, 1.0 - hx]);
        assert_eq!(tile_uv(0, 1, 1, 16), [1.0 - hx, 1.0 - hx]);
        assert_eq!(tile_uv(0, 2, 1, 16), [1.0 - hx, hx]);
        assert_eq!(tile_uv(0, 3, 1, 16), [hx, hx]);
    }

    #[test]
    fn tile_uv_places_higher_tile_indices_on_the_grid() {
        // Tile 5 of a 3-column grid: column 2, row 1.
        let hx = 0.5 / 16.0;
        let [u, v] = tile_uv(5, 0, 3, 16);
        assert_eq!(u, (2.0 + hx) / 3.0);
        assert_eq!(v, (1.0 + 1.0 - hx) / 3.0);
        // Every corner UV of every tile stays strictly inside the atlas.
        for tile in 0..9u32 {
            for corner in 0..4u32 {
                let [u, v] = tile_uv(tile, corner, 3, 16);
                assert!((0.0..1.0).contains(&u) && (0.0..1.0).contains(&v));
            }
        }
    }
}
