//! Clean-room biome tint palette for grass, foliage, and water (`M2-012`).
//!
//! Chunk `Data3D` biome sections carry numeric Bedrock biome IDs. This module
//! maps common legacy IDs (`0..=44`, `48..=49`) to approximate clean-room
//! grass/foliage/water RGB swatches; unknown IDs and columns without `Data3D`
//! fall back to the default [`GRASS_TINT_RGB`] / [`LEAVES_TINT_RGB`] /
//! [`WATER_TINT_RGB`] palette from `IMPL-037`.

use crate::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB};

/// Grass, foliage, and water tint colors for one biome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BiomeColors {
    pub(crate) grass: [u8; 3],
    pub(crate) foliage: [u8; 3],
    pub(crate) water: [u8; 3],
}

impl BiomeColors {
    const fn new(grass: [u8; 3], foliage: [u8; 3], water: [u8; 3]) -> Self {
        Self {
            grass,
            foliage,
            water,
        }
    }
}

/// Default clean-room palette used for plains, rivers, beaches, and as the
/// fallback for unknown biome IDs or missing `Data3D` records.
pub(crate) const DEFAULT_BIOME_COLORS: BiomeColors =
    BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB);

/// Resolves clean-room grass/foliage/water tint colors for a Bedrock biome ID.
///
/// Values are approximate clean-room swatches, not official client lookup
/// tables. Unsupported/newer biome IDs fall back to [`DEFAULT_BIOME_COLORS`].
#[must_use]
pub(crate) fn biome_colors(biome_id: i32) -> BiomeColors {
    match biome_id {
        // ocean
        0 => DEFAULT_BIOME_COLORS,
        // plains
        1 => DEFAULT_BIOME_COLORS,
        // desert / desert_hills (17)
        2 | 17 => BiomeColors::new([191, 183, 85], [174, 164, 42], WATER_TINT_RGB),
        // extreme_hills (3) / extreme_hills_edge (20) / extreme_hills_plus_trees (33)
        3 | 20 | 33 => BiomeColors::new([141, 183, 134], [106, 160, 84], WATER_TINT_RGB),
        // forest (4) / forest_hills (18)
        4 | 18 => BiomeColors::new([121, 185, 101], [89, 160, 70], WATER_TINT_RGB),
        // taiga (5) / taiga_hills (19)
        5 | 19 => BiomeColors::new([134, 183, 131], [104, 150, 120], WATER_TINT_RGB),
        // swampland
        6 => BiomeColors::new([106, 112, 63], [106, 112, 63], [97, 119, 58]),
        // river
        7 => DEFAULT_BIOME_COLORS,
        // nether wastes (hell)
        8 => BiomeColors::new([126, 90, 60], [126, 90, 60], [110, 70, 52]),
        // the_end
        9 => BiomeColors::new([168, 178, 132], [142, 152, 112], [76, 86, 170]),
        // frozen_ocean (10) / frozen_river (11)
        10 | 11 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [66, 76, 176]),
        // ice_plains (12) / ice_mountains (13) / cold_taiga (29) / cold_taiga_hills (30)
        12 | 13 | 29 | 30 => BiomeColors::new([128, 180, 151], [108, 156, 132], WATER_TINT_RGB),
        // mushroom_fields (14) / mushroom_field_shore (15)
        14 | 15 => BiomeColors::new([130, 123, 119], [130, 123, 119], WATER_TINT_RGB),
        // beach
        16 => BiomeColors::new([145, 189, 97], [107, 160, 68], WATER_TINT_RGB),
        // jungle (21) / bamboo_jungle (48)
        21 | 48 => BiomeColors::new([83, 182, 63], [48, 158, 48], WATER_TINT_RGB),
        // jungle_hills (22) / jungle_edge (23) / bamboo_jungle_hills (49)
        22 | 23 | 49 => BiomeColors::new([92, 180, 68], [62, 158, 52], WATER_TINT_RGB),
        // stone_beach
        24 => DEFAULT_BIOME_COLORS,
        // cold_beach
        25 => BiomeColors::new([128, 180, 151], [108, 156, 132], WATER_TINT_RGB),
        // birch_forest (26) / birch_forest_hills (27)
        26 | 27 => BiomeColors::new([136, 183, 119], [104, 160, 96], WATER_TINT_RGB),
        // roofed_forest (dark forest)
        28 => BiomeColors::new([89, 165, 89], [72, 140, 64], WATER_TINT_RGB),
        // redwood_taiga (31) / redwood_taiga_hills (32)
        31 | 32 => BiomeColors::new([120, 170, 110], [96, 140, 90], WATER_TINT_RGB),
        // savanna (34) / savanna_plateau (35)
        34 | 35 => BiomeColors::new([191, 183, 85], [174, 164, 42], WATER_TINT_RGB),
        // badlands/mesa (36) / wooded_badlands_plateau (37) / badlands_plateau (38)
        36..=38 => BiomeColors::new([144, 129, 77], [126, 112, 70], WATER_TINT_RGB),
        // warm_ocean
        39 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [64, 200, 214]),
        // lukewarm_ocean
        40 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [72, 170, 210]),
        // deep_ocean
        41 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [36, 92, 180]),
        // cold_ocean
        42 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [52, 112, 196]),
        // deep_cold_ocean
        43 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [44, 96, 180]),
        // frozen_deep_ocean
        44 => BiomeColors::new(GRASS_TINT_RGB, LEAVES_TINT_RGB, [66, 76, 176]),
        _ => DEFAULT_BIOME_COLORS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_uses_default_tint_constants() {
        for id in [-1, 45, 100, 999, i32::MAX] {
            assert_eq!(biome_colors(id), DEFAULT_BIOME_COLORS, "biome {id}");
        }
        assert_eq!(DEFAULT_BIOME_COLORS.grass, GRASS_TINT_RGB);
        assert_eq!(DEFAULT_BIOME_COLORS.foliage, LEAVES_TINT_RGB);
        assert_eq!(DEFAULT_BIOME_COLORS.water, WATER_TINT_RGB);
        assert_eq!(biome_colors(1), DEFAULT_BIOME_COLORS);
    }

    #[test]
    fn common_biomes_have_distinct_clean_room_colors() {
        let desert = biome_colors(2);
        assert_eq!(desert.grass, [191, 183, 85]);
        assert_ne!(desert.grass, DEFAULT_BIOME_COLORS.grass);

        let swamp = biome_colors(6);
        assert_eq!(swamp.water, [97, 119, 58]);
        assert_ne!(swamp.water, DEFAULT_BIOME_COLORS.water);
        assert_ne!(swamp.grass, DEFAULT_BIOME_COLORS.grass);

        let swamp_grass = biome_colors(6).grass;
        assert_eq!(biome_colors(0).grass, DEFAULT_BIOME_COLORS.grass);
        assert_ne!(swamp_grass, biome_colors(4).grass);

        assert_eq!(biome_colors(39).water, [64, 200, 214]);
        assert_eq!(biome_colors(44).water, [66, 76, 176]);
        assert_eq!(biome_colors(21).foliage, [48, 158, 48]);
        assert_eq!(biome_colors(48).foliage, [48, 158, 48]);
        assert_eq!(biome_colors(49).foliage, [62, 158, 52]);
        assert_eq!(biome_colors(36).grass, [144, 129, 77]);
        assert_eq!(biome_colors(38).grass, [144, 129, 77]);
        assert_eq!(biome_colors(4).foliage, [89, 160, 70]);
        assert_eq!(biome_colors(28).foliage, [72, 140, 64]);
    }
}
