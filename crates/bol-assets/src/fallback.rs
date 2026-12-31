//! Built-in clean-room procedural `16x16` RGBA fallback tiles used when no
//! user-supplied Bedrock resource pack is configured (`ADR-0007`).

/// Standard fallback tile width and height in pixels.
pub const FALLBACK_TILE_SIZE: usize = 16;

/// `16x16` RGBA8 pixel buffer (`1024` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaTile {
    /// Row-major RGBA8 pixels (`16 * 16 * 4` bytes).
    pub pixels: Vec<u8>,
}

impl RgbaTile {
    /// Creates a solid-color tile.
    #[must_use]
    pub fn solid(rgba: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity(FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE * 4);
        for _ in 0..(FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE) {
            pixels.extend_from_slice(&rgba);
        }
        Self { pixels }
    }

    /// Reads the RGBA pixel at `(x, y)`.
    #[must_use]
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= FALLBACK_TILE_SIZE || y >= FALLBACK_TILE_SIZE {
            return None;
        }
        let off = (y * FALLBACK_TILE_SIZE + x) * 4;
        let px = self.pixels.get(off..off + 4)?;
        Some([px[0], px[1], px[2], px[3]])
    }
}

/// Generates the classic clean-room magenta/black checkerboard missing-texture tile.
#[must_use]
pub fn missing_texture_tile() -> RgbaTile {
    let mut pixels = Vec::with_capacity(FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE * 4);
    for y in 0..FALLBACK_TILE_SIZE {
        for x in 0..FALLBACK_TILE_SIZE {
            let magenta = ((x / 8) ^ (y / 8)) == 0;
            let color = if magenta {
                [0xF8, 0x00, 0xF8, 0xFF]
            } else {
                [0x10, 0x10, 0x10, 0xFF]
            };
            pixels.extend_from_slice(&color);
        }
    }
    RgbaTile { pixels }
}

/// Generates a deterministic, subtly textured clean-room placeholder tile for a
/// block identifier (e.g. `"minecraft:stone"`, `"minecraft:grass_block"`).
///
/// `"minecraft:grass_block_side"` is the per-face side tile used by
/// `grass_block` (`IMPL-022`): a dirt base with a jagged green top band so
/// the top/side/bottom face mapping is visible with fallback art alone.
#[must_use]
pub fn generate_fallback_tile(block_id: &str) -> RgbaTile {
    let dirt: [u8; 4] = [0x86, 0x60, 0x43, 0xFF];
    let grass: [u8; 4] = [0x5B, 0x9A, 0x3D, 0xFF];
    let base: [u8; 4] = match block_id {
        "minecraft:stone" | "minecraft:cobblestone" => [0x7D, 0x7D, 0x7D, 0xFF],
        "minecraft:dirt" => dirt,
        "minecraft:grass_block" => grass,
        "minecraft:grass_block_side" => dirt,
        "minecraft:oak_planks" | "minecraft:pale_oak_planks" => [0xB4, 0x93, 0x5E, 0xFF],
        "minecraft:water" => [0x2C, 0x6E, 0xC8, 0xCC],
        "minecraft:lava" => [0xE0, 0x6A, 0x1A, 0xFF],
        "minecraft:sand" => [0xDB, 0xCF, 0x9E, 0xFF],
        "minecraft:oak_leaves" => [0x4E, 0x8F, 0x31, 0xFF],
        "minecraft:bedrock" => [0x45, 0x45, 0x45, 0xFF],
        _ => return missing_texture_tile(),
    };
    // Cutout foliage: deterministic transparent gaps (alpha 0) between opaque
    // leaf pixels so the cutout pipeline's alpha test produces visible holes.
    let cutout = block_id == "minecraft:oak_leaves";
    let grass_side = block_id == "minecraft:grass_block_side";
    let mut pixels = Vec::with_capacity(FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE * 4);
    for y in 0..FALLBACK_TILE_SIZE {
        for x in 0..FALLBACK_TILE_SIZE {
            if cutout && ((x * 3 + y * 5) % 11) < 3 {
                pixels.extend_from_slice(&[base[0], base[1], base[2], 0]);
                continue;
            }
            // Side faces keep a jagged green turf band along the top edge
            // (direction-free tile: low atlas-texel y is the tile's top edge).
            let pixel_base = if grass_side {
                let turf = y < 3 || (y == 3 && ((x * 5 + 1) % 7) < 4);
                if turf { grass } else { base }
            } else {
                base
            };
            // Subtle deterministic bevel/grain pattern (zero proprietary art).
            let edge = x == 0 || y == 0 || x == 15 || y == 15;
            let grain = (((x * 37) ^ (y * 17)) & 0x07) as i16 - 4;
            let delta = if edge { -12 } else { grain * 2 };
            let adj = |c: u8| (i16::from(c) + delta).clamp(0, 255) as u8;
            pixels.extend_from_slice(&[
                adj(pixel_base[0]),
                adj(pixel_base[1]),
                adj(pixel_base[2]),
                pixel_base[3],
            ]);
        }
    }
    RgbaTile { pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_tiles_have_exact_size_and_checker_pattern() {
        let miss = missing_texture_tile();
        assert_eq!(miss.pixels.len(), 1024);
        assert_eq!(miss.pixel(0, 0), Some([0xF8, 0x00, 0xF8, 0xFF]));
        assert_eq!(miss.pixel(8, 0), Some([0x10, 0x10, 0x10, 0xFF]));
        let stone = generate_fallback_tile("minecraft:stone");
        assert_eq!(stone.pixels.len(), 1024);
        assert_ne!(stone.pixel(0, 0), stone.pixel(7, 7));
    }

    #[test]
    fn lava_tile_is_opaque_orange() {
        let lava = generate_fallback_tile("minecraft:lava");
        assert_eq!(lava.pixels.len(), 1024);
        assert_ne!(lava, missing_texture_tile());
        for y in 0..FALLBACK_TILE_SIZE {
            for x in 0..FALLBACK_TILE_SIZE {
                let px = lava.pixel(x, y).expect("in-bounds pixel");
                assert_eq!(px[3], 0xFF);
                assert!(px[0] > px[1] && px[1] > px[2], "not orange: {px:?}");
            }
        }
    }

    #[test]
    fn leaves_tile_has_transparent_gaps_and_opaque_pixels() {
        let leaves = generate_fallback_tile("minecraft:oak_leaves");
        assert_eq!(leaves.pixels.len(), 1024);
        let mut transparent = 0usize;
        let mut opaque = 0usize;
        for y in 0..FALLBACK_TILE_SIZE {
            for x in 0..FALLBACK_TILE_SIZE {
                let px = leaves.pixel(x, y).expect("in-bounds pixel");
                match px[3] {
                    0 => transparent += 1,
                    0xFF => opaque += 1,
                    other => panic!("unexpected alpha {other} at ({x}, {y})"),
                }
            }
        }
        assert!(transparent > 0, "leaves tile must have transparent gaps");
        assert!(opaque > 0, "leaves tile must have opaque leaf pixels");
        assert_eq!(
            transparent + opaque,
            FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE
        );
    }
    #[test]
    fn grass_side_tile_has_green_turf_band_over_dirt() {
        let side = generate_fallback_tile("minecraft:grass_block_side");
        assert_eq!(
            side.pixels.len(),
            FALLBACK_TILE_SIZE * FALLBACK_TILE_SIZE * 4
        );
        let top = side.pixel(7, 0).expect("in-bounds top pixel");
        let middle = side.pixel(7, 7).expect("in-bounds middle pixel");
        let bottom = side.pixel(7, 15).expect("in-bounds bottom pixel");
        // Turf band is green-dominant; dirt body is red/brown-dominant.
        assert!(
            top[1] > top[0] && top[1] > top[2],
            "top must be turf: {top:?}"
        );
        assert!(
            middle[0] > middle[1] && middle[1] > middle[2],
            "middle must be dirt: {middle:?}"
        );
        assert!(
            bottom[0] > bottom[1] && bottom[1] > bottom[2],
            "bottom must be dirt: {bottom:?}"
        );
        assert_eq!(top[3], 0xFF);
        assert_eq!(bottom[3], 0xFF);
        assert_ne!(top, bottom);
    }

    #[test]
    fn pixel_lookup_returns_none_for_short_pixel_buffer() {
        let tile = RgbaTile { pixels: Vec::new() };
        assert_eq!(tile.pixel(0, 0), None);
    }
}
