//! Runtime block palette registry for rendering streamed server chunks
//! (`M2-003`).
//!
//! `StartGame.block_palette` maps network block runtime IDs to block names and
//! state compounds. [`BlockVisuals`] precomputes a [`BlockRenderInfo`] per
//! palette entry from the layered user game-data atlas (when available) or the
//! clean-room fallback atlas, and resolves either palette indices
//! (`block_network_ids_are_hashes == false`) or canonical FNV-1a block-state
//! hashes (`block_network_ids_are_hashes == true`).

use std::collections::{BTreeMap, HashMap};

use bol_assets::GameTerrainAssets;
use bol_mesh::mesher::{BlockRenderInfo, BlockRenderLayer, FaceTintOverrides, FaceTintSpec};
use bol_render::atlas::{
    MISSING_TILE_INDEX, TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, tile_index_for_block,
};
use bol_session::{StartGame, Tag, canonical_block_state_hash};
use bol_world::subchunk::PaletteEntry;

use crate::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB};

/// Block state keys whose string values select a texture variant index in the
/// merged `terrain_texture.json` alias arrays (e.g. `planks` variants 0..5).
const VARIANT_STATE_VALUES: &[(&str, &[&str])] = &[
    (
        "wood_type",
        &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"],
    ),
    (
        "old_log_type",
        &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"],
    ),
    (
        "new_log_type",
        &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"],
    ),
    (
        "old_leaf_type",
        &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"],
    ),
    (
        "new_leaf_type",
        &["oak", "spruce", "birch", "jungle", "acacia", "dark_oak"],
    ),
    (
        "stone_type",
        &[
            "stone",
            "granite",
            "granite_smooth",
            "diorite",
            "diorite_smooth",
            "andesite",
            "andesite_smooth",
        ],
    ),
    ("sand_type", &["normal", "red"]),
    ("dirt_type", &["normal", "coarse"]),
];

/// Precomputed render descriptors for one `StartGame` block palette.
#[derive(Debug, Clone)]
pub(crate) struct BlockVisuals {
    entries: Vec<BlockRenderInfo>,
    by_hash: HashMap<i32, usize>,
    hashed_ids: bool,
    game_data_resolved: usize,
    fallback_resolved: usize,
    air_entries: usize,
    cutout_entries: usize,
    translucent_entries: usize,
}

impl BlockVisuals {
    /// Builds render descriptors for every `StartGame.block_palette` entry.
    ///
    /// `assets` is the runtime-loaded user game-data atlas; when absent (or
    /// when a block has no mapping there), clean-room fallback tiles are used.
    pub(crate) fn from_start_game(
        start_game: &StartGame,
        assets: Option<&GameTerrainAssets>,
    ) -> Self {
        let palette = &start_game.block_palette;
        let mut entries = Vec::with_capacity(palette.len());
        let mut by_hash = HashMap::new();
        let mut game_data_resolved = 0usize;
        let mut fallback_resolved = 0usize;
        let mut air_entries = 0usize;
        let mut cutout_entries = 0usize;
        let mut translucent_entries = 0usize;
        for (index, palette_entry) in palette.iter().enumerate() {
            let (info, from_game_data) =
                resolve_block_info(&palette_entry.name, &palette_entry.states, assets);
            if from_game_data {
                game_data_resolved += 1;
            } else if info.layer != BlockRenderLayer::Air {
                fallback_resolved += 1;
            }
            match info.layer {
                BlockRenderLayer::Air => air_entries += 1,
                BlockRenderLayer::Opaque => {}
                BlockRenderLayer::Cutout => cutout_entries += 1,
                BlockRenderLayer::Translucent => translucent_entries += 1,
            }
            entries.push(info);
            if start_game.block_network_ids_are_hashes
                && let Ok(hash) =
                    canonical_block_state_hash(&palette_entry.name, &palette_entry.states)
            {
                by_hash.insert(hash, index);
            }
        }
        Self {
            entries,
            by_hash,
            hashed_ids: start_game.block_network_ids_are_hashes,
            game_data_resolved,
            fallback_resolved,
            air_entries,
            cutout_entries,
            translucent_entries,
        }
    }

    /// Resolves one runtime palette entry to its render descriptor.
    pub(crate) fn resolve(&self, entry: &PaletteEntry) -> BlockRenderInfo {
        let PaletteEntry::Runtime(runtime_id) = entry else {
            return BlockRenderInfo::AIR;
        };
        let index = if self.hashed_ids {
            self.by_hash.get(runtime_id).copied()
        } else {
            usize::try_from(*runtime_id).ok()
        };
        index
            .and_then(|index| self.entries.get(index))
            .copied()
            .unwrap_or(BlockRenderInfo::AIR)
    }

    pub(crate) fn summary(&self) -> String {
        let opaque = self
            .entries
            .len()
            .saturating_sub(self.air_entries + self.cutout_entries + self.translucent_entries);
        format!(
            "{} palette entries (hashed_ids={}; opaque={} cutout={} translucent={} air={}; game_data_tiles={} fallback_tiles={})",
            self.entries.len(),
            self.hashed_ids,
            opaque,
            self.cutout_entries,
            self.translucent_entries,
            self.air_entries,
            self.game_data_resolved,
            self.fallback_resolved
        )
    }
}

fn resolve_block_info(
    name: &str,
    states: &BTreeMap<String, Tag>,
    assets: Option<&GameTerrainAssets>,
) -> (BlockRenderInfo, bool) {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    if is_air_block(short) {
        return (BlockRenderInfo::AIR, false);
    }
    let layer = if is_translucent_block(short) {
        BlockRenderLayer::Translucent
    } else if is_cutout_block(short) {
        BlockRenderLayer::Cutout
    } else {
        BlockRenderLayer::Opaque
    };
    let (face_texture_layers, from_game_data) = resolve_face_tiles(name, short, states, assets);
    let mut info = BlockRenderInfo {
        layer,
        face_texture_layers,
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
        face_tint_overrides: FaceTintOverrides::default(),
    };
    if matches!(short, "grass" | "grass_block") {
        info.face_tint_overrides = FaceTintOverrides {
            top: Some(FaceTintSpec {
                tint_rgb: GRASS_TINT_RGB,
                tinted: true,
            }),
            bottom: None,
            sides: None,
        };
    } else if short.contains("leaves") {
        info.tint_rgb = LEAVES_TINT_RGB;
        info.tinted = true;
    } else if matches!(short, "water" | "flowing_water") {
        info.tint_rgb = WATER_TINT_RGB;
        info.tinted = true;
    }
    (info, from_game_data)
}

fn resolve_face_tiles(
    name: &str,
    short: &str,
    states: &BTreeMap<String, Tag>,
    assets: Option<&GameTerrainAssets>,
) -> ([u16; 6], bool) {
    let variant = variant_index(states);
    if let Some(assets) = assets {
        for (candidate, candidate_variant) in candidate_blocks(name, short, variant) {
            if let Some(tiles) = assets.block_face_tiles(&candidate, candidate_variant) {
                return (tiles, true);
            }
        }
    }
    (fallback_face_tiles(short), false)
}

fn candidate_blocks(name: &str, short: &str, variant: usize) -> Vec<(String, usize)> {
    let mut out = vec![(name.to_owned(), variant)];
    let mut push = |key: &str, candidate_variant: usize| {
        let key = key.to_owned();
        if !out.iter().any(|(existing, existing_variant)| {
            *existing == key && *existing_variant == candidate_variant
        }) {
            out.push((key, candidate_variant));
        }
    };
    if short == "grass_block" {
        push("grass", variant);
    }
    if let Some(stem) = short.strip_suffix("_planks") {
        if let Some(index) = wood_variant(stem) {
            push("planks", index);
        }
    } else if let Some(stem) = short.strip_suffix("_log") {
        if let Some(index) = wood_variant(stem) {
            if index < 4 {
                push("log", index);
            } else {
                push("log2", index - 4);
            }
        }
    } else if let Some(stem) = short.strip_suffix("_leaves") {
        if let Some(index) = wood_variant(stem) {
            if index < 4 {
                push("leaves", index);
            } else {
                push("leaves2", index - 4);
            }
        }
    }
    out
}

fn wood_variant(stem: &str) -> Option<usize> {
    match stem {
        "oak" => Some(0),
        "spruce" => Some(1),
        "birch" => Some(2),
        "jungle" => Some(3),
        "acacia" => Some(4),
        "dark_oak" => Some(5),
        _ => None,
    }
}

fn variant_index(states: &BTreeMap<String, Tag>) -> usize {
    for (key, values) in VARIANT_STATE_VALUES {
        let Some(tag) = states.get(*key) else {
            continue;
        };
        let Some(text) = state_as_text(tag) else {
            continue;
        };
        if let Some(index) = values.iter().position(|value| *value == text) {
            return index;
        }
        if let Ok(index) = text.parse::<usize>() {
            if index < values.len() {
                return index;
            }
        }
    }
    0
}

fn state_as_text(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(text) => Some(text.clone()),
        Tag::RawString(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        Tag::Byte(value) => Some(value.to_string()),
        Tag::Short(value) => Some(value.to_string()),
        Tag::Int(value) => Some(value.to_string()),
        Tag::Long(value) => Some(value.to_string()),
        _ => None,
    }
}

fn is_air_block(short: &str) -> bool {
    matches!(
        short,
        "air"
            | "void_air"
            | "cave_air"
            | "structure_void"
            | "barrier"
            | "light_block"
            | "client_request_placeholder_block"
    ) || short.starts_with("light_block_")
}

fn is_translucent_block(short: &str) -> bool {
    matches!(
        short,
        "water"
            | "flowing_water"
            | "ice"
            | "packed_ice"
            | "blue_ice"
            | "slime"
            | "slime_block"
            | "honey_block"
            | "portal"
            | "nether_portal"
            | "end_portal"
            | "end_gateway"
    ) || short.contains("glass")
}

fn is_cutout_block(short: &str) -> bool {
    short.contains("leaves")
        || short.contains("sapling")
        || short.contains("_tulip")
        || short.contains("coral")
        || matches!(
            short,
            "short_grass"
                | "tall_grass"
                | "fern"
                | "large_fern"
                | "deadbush"
                | "dead_bush"
                | "vine"
                | "cave_vines"
                | "twisting_vines"
                | "weeping_vines"
                | "waterlily"
                | "lily_pad"
                | "dandelion"
                | "poppy"
                | "blue_orchid"
                | "allium"
                | "azure_bluet"
                | "oxeye_daisy"
                | "cornflower"
                | "lily_of_the_valley"
                | "sunflower"
                | "lilac"
                | "rose_bush"
                | "peony"
                | "brown_mushroom"
                | "red_mushroom"
                | "kelp"
                | "seagrass"
                | "bamboo"
                | "sugar_cane"
                | "wheat"
                | "carrots"
                | "potatoes"
                | "beetroot"
                | "melon_stem"
                | "pumpkin_stem"
                | "nether_wart"
                | "chorus_flower"
                | "spore_blossom"
                | "glow_lichen"
                | "hanging_roots"
        )
}

fn fallback_face_tiles(short: &str) -> [u16; 6] {
    if matches!(short, "grass" | "grass_block") {
        return [
            TILE_DIRT,
            TILE_GRASS_BLOCK,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
        ];
    }
    let block_id = match short {
        "stone" => "minecraft:stone",
        "cobblestone" => "minecraft:cobblestone",
        "dirt" => "minecraft:dirt",
        "planks" | "oak_planks" => "minecraft:oak_planks",
        "pale_oak_planks" => "minecraft:pale_oak_planks",
        "water" | "flowing_water" => "minecraft:water",
        "sand" => "minecraft:sand",
        "bedrock" => "minecraft:bedrock",
        "leaves" | "oak_leaves" => "minecraft:oak_leaves",
        _ => return [MISSING_TILE_INDEX; 6],
    };
    [tile_index_for_block(block_id); 6]
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_render::atlas::TILE_STONE;
    use bol_session::BlockPaletteEntry;

    fn entry(name: &str) -> BlockPaletteEntry {
        BlockPaletteEntry {
            name: name.to_owned(),
            states: BTreeMap::new(),
        }
    }

    fn start_game(palette: Vec<BlockPaletteEntry>, hashed: bool) -> StartGame {
        StartGame {
            block_palette: palette,
            block_network_ids_are_hashes: hashed,
            ..StartGame::default()
        }
    }

    #[test]
    fn resolves_indexed_runtime_ids_to_layers_and_face_tiles() {
        let game = start_game(
            vec![
                entry("minecraft:air"),
                entry("minecraft:stone"),
                entry("minecraft:grass"),
                entry("minecraft:water"),
                entry("minecraft:leaves"),
            ],
            false,
        );
        let visuals = BlockVisuals::from_start_game(&game, None);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(0)).layer,
            BlockRenderLayer::Air
        );
        let stone = visuals.resolve(&PaletteEntry::Runtime(1));
        assert_eq!(stone.layer, BlockRenderLayer::Opaque);
        assert_eq!(stone.face_texture_layers, [TILE_STONE; 6]);
        let grass = visuals.resolve(&PaletteEntry::Runtime(2));
        assert_eq!(
            grass.face_texture_layers,
            [
                TILE_DIRT,
                TILE_GRASS_BLOCK,
                TILE_GRASS_SIDE,
                TILE_GRASS_SIDE,
                TILE_GRASS_SIDE,
                TILE_GRASS_SIDE
            ]
        );
        assert_eq!(
            grass.face_tint_overrides.top,
            Some(FaceTintSpec {
                tint_rgb: GRASS_TINT_RGB,
                tinted: true
            })
        );
        let water = visuals.resolve(&PaletteEntry::Runtime(3));
        assert_eq!(water.layer, BlockRenderLayer::Translucent);
        assert!(water.tinted);
        let leaves = visuals.resolve(&PaletteEntry::Runtime(4));
        assert_eq!(leaves.layer, BlockRenderLayer::Cutout);
        assert!(leaves.tinted);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(99)).layer,
            BlockRenderLayer::Air
        );
        assert_eq!(
            visuals
                .resolve(&PaletteEntry::Persistent(BTreeMap::new()))
                .layer,
            BlockRenderLayer::Air
        );
    }

    #[test]
    fn resolves_hashed_runtime_ids_only_when_flag_set() {
        let game = start_game(vec![entry("minecraft:stone")], true);
        let visuals = BlockVisuals::from_start_game(&game, None);
        let hash = canonical_block_state_hash("minecraft:stone", &BTreeMap::new()).unwrap();
        let info = visuals.resolve(&PaletteEntry::Runtime(hash));
        assert_eq!(info.layer, BlockRenderLayer::Opaque);
        assert_eq!(info.face_texture_layers, [TILE_STONE; 6]);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(0)).layer,
            BlockRenderLayer::Air
        );
        let indexed =
            BlockVisuals::from_start_game(&start_game(vec![entry("minecraft:stone")], false), None);
        assert_eq!(
            indexed.resolve(&PaletteEntry::Runtime(0)).layer,
            BlockRenderLayer::Opaque
        );
        assert_eq!(
            indexed.resolve(&PaletteEntry::Runtime(hash)).layer,
            BlockRenderLayer::Air
        );
    }

    #[test]
    fn variant_index_reads_common_block_state_values() {
        let mut states = BTreeMap::new();
        states.insert("wood_type".to_owned(), Tag::String("spruce".to_owned()));
        assert_eq!(variant_index(&states), 1);
        let mut states = BTreeMap::new();
        states.insert("stone_type".to_owned(), Tag::String("diorite".to_owned()));
        assert_eq!(variant_index(&states), 3);
        let mut states = BTreeMap::new();
        states.insert("sand_type".to_owned(), Tag::Int(1));
        assert_eq!(variant_index(&states), 1);
        let mut states = BTreeMap::new();
        states.insert("wood_type".to_owned(), Tag::String("dark_oak".to_owned()));
        assert_eq!(variant_index(&states), 5);
        assert_eq!(variant_index(&BTreeMap::new()), 0);
    }

    #[test]
    fn modern_wood_names_map_to_legacy_planks_and_log_candidates() {
        let candidates = candidate_blocks("minecraft:spruce_planks", "spruce_planks", 0);
        assert!(
            candidates
                .iter()
                .any(|(name, variant)| name == "planks" && *variant == 1)
        );
        let candidates = candidate_blocks("minecraft:dark_oak_log", "dark_oak_log", 0);
        assert!(
            candidates
                .iter()
                .any(|(name, variant)| name == "log2" && *variant == 1)
        );
        let candidates = candidate_blocks("minecraft:grass_block", "grass_block", 0);
        assert!(
            candidates
                .iter()
                .any(|(name, variant)| name == "grass" && *variant == 0)
        );
    }

    #[test]
    fn summary_reports_layer_counts() {
        let game = start_game(
            vec![
                entry("minecraft:air"),
                entry("minecraft:stone"),
                entry("minecraft:water"),
                entry("minecraft:leaves"),
            ],
            false,
        );
        let visuals = BlockVisuals::from_start_game(&game, None);
        let summary = visuals.summary();
        assert!(summary.contains("4 palette entries"));
        assert!(summary.contains("opaque=1 cutout=1 translucent=1 air=1"));
        assert!(summary.contains("fallback_tiles=3"));
    }
}
