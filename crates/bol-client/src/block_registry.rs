//! Runtime block palette registry for rendering streamed server chunks
//! (`M2-003`).
//!
//! Since 1.16.100 Bedrock no longer sends the full vanilla block palette in
//! `StartGame`: `StartGame.block_palette` carries custom block definitions only
//! (empty on an ordinary vanilla server). [`BlockVisuals`] therefore starts
//! from the built-in protocol-766 vanilla state list in
//! [`crate::vanilla_palette`], merges any custom definitions from `StartGame`
//! (ordered by the FNV-1 64-bit block-name hash, matching the client/server
//! palette), and precomputes a [`BlockRenderInfo`] per state from the layered
//! user game-data atlas (when available) or the clean-room fallback atlas.
//! Runtime IDs resolve either by palette index
//! (`block_network_ids_are_hashes == false`) or canonical FNV-1a block-state
//! hash (`block_network_ids_are_hashes == true`).

use std::collections::{BTreeMap, HashMap};

use bol_assets::GameTerrainAssets;
use bol_mesh::mesher::{BlockRenderInfo, BlockRenderLayer, FaceTintOverrides, FaceTintSpec};
use bol_render::atlas::{
    MISSING_TILE_INDEX, TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, tile_index_for_block,
};
use bol_session::{BlockPaletteEntry, StartGame, Tag, canonical_block_state_hash};
use bol_world::subchunk::PaletteEntry;

use crate::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB};
use crate::vanilla_palette::{parse_state_text, vanilla_palette};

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

/// Precomputed render descriptors for the merged vanilla + custom palette.
#[derive(Debug, Clone)]
pub(crate) struct BlockVisuals {
    entries: Vec<BlockRenderInfo>,
    by_hash: HashMap<i32, usize>,
    hashed_ids: bool,
    vanilla_entries: usize,
    custom_entries: usize,
    game_data_resolved: usize,
    fallback_resolved: usize,
    air_entries: usize,
    cutout_entries: usize,
    translucent_entries: usize,
}

#[derive(Debug, Default)]
struct VisualCounters {
    game_data_resolved: usize,
    fallback_resolved: usize,
    air_entries: usize,
    cutout_entries: usize,
    translucent_entries: usize,
}

#[derive(Debug)]
struct CustomPaletteState {
    name: String,
    states: BTreeMap<String, Tag>,
    network_hash: i32,
}

impl BlockVisuals {
    /// Builds render descriptors for the protocol-766 vanilla palette merged
    /// with any custom block definitions from `StartGame.block_palette`.
    ///
    /// `assets` is the runtime-loaded user game-data atlas; when absent (or
    /// when a block has no mapping there), clean-room fallback tiles are used.
    pub(crate) fn from_start_game(
        start_game: &StartGame,
        assets: Option<&GameTerrainAssets>,
    ) -> Self {
        let vanilla = vanilla_palette();
        let custom = expand_custom_palette(&start_game.block_palette);
        let custom_entries = custom.len();
        let vanilla_entries = vanilla.entries().len();
        let mut entries = Vec::with_capacity(vanilla_entries + custom_entries);
        let mut by_hash = HashMap::new();
        let mut counters = VisualCounters::default();
        if custom.is_empty() {
            for (index, record) in vanilla.entries().iter().enumerate() {
                let states = parse_state_text(record.states);
                let (info, from_game_data) = resolve_block_info(record.name, &states, assets);
                record_visual(&mut entries, info, from_game_data, &mut counters);
                if start_game.block_network_ids_are_hashes {
                    by_hash.insert(record.network_hash, index);
                }
            }
        } else {
            let mut merged: Vec<(String, BTreeMap<String, Tag>, i32, u64)> =
                Vec::with_capacity(vanilla_entries + custom_entries);
            for record in vanilla.entries() {
                let name = format!("minecraft:{}", record.name);
                let name_hash = fnv1_64_block_name(&name);
                merged.push((
                    name,
                    parse_state_text(record.states),
                    record.network_hash,
                    name_hash,
                ));
            }
            for state in custom {
                let name_hash = fnv1_64_block_name(&state.name);
                merged.push((state.name, state.states, state.network_hash, name_hash));
            }
            // Geyser BlockRegistryPopulator appends custom states and sorts the
            // merged list by unsigned FNV-1 64-bit name hash (EV-062), matching
            // the protocol-766 client/server runtime-ID ordering.
            merged.sort_by_key(|entry| entry.3);
            for (index, (name, states, network_hash, _)) in merged.iter().enumerate() {
                let (info, from_game_data) = resolve_block_info(name, states, assets);
                record_visual(&mut entries, info, from_game_data, &mut counters);
                if start_game.block_network_ids_are_hashes {
                    by_hash.insert(*network_hash, index);
                }
            }
        }
        Self {
            entries,
            by_hash,
            hashed_ids: start_game.block_network_ids_are_hashes,
            vanilla_entries,
            custom_entries,
            game_data_resolved: counters.game_data_resolved,
            fallback_resolved: counters.fallback_resolved,
            air_entries: counters.air_entries,
            cutout_entries: counters.cutout_entries,
            translucent_entries: counters.translucent_entries,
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
            "{} palette entries ({} vanilla, {} custom; hashed_ids={}; opaque={} cutout={} translucent={} air={}; game_data_tiles={} fallback_tiles={})",
            self.entries.len(),
            self.vanilla_entries,
            self.custom_entries,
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

fn record_visual(
    entries: &mut Vec<BlockRenderInfo>,
    info: BlockRenderInfo,
    from_game_data: bool,
    counters: &mut VisualCounters,
) {
    if from_game_data {
        counters.game_data_resolved += 1;
    } else if info.layer != BlockRenderLayer::Air {
        counters.fallback_resolved += 1;
    }
    match info.layer {
        BlockRenderLayer::Air => counters.air_entries += 1,
        BlockRenderLayer::Opaque => {}
        BlockRenderLayer::Cutout => counters.cutout_entries += 1,
        BlockRenderLayer::Translucent => counters.translucent_entries += 1,
    }
    entries.push(info);
}

/// Expands custom block definitions from `StartGame.block_palette` into
/// individual block states, bounded to prevent hostile definitions from
/// exhausting memory.
fn expand_custom_palette(palette: &[BlockPaletteEntry]) -> Vec<CustomPaletteState> {
    const MAX_CUSTOM_BLOCK_STATES: usize = 4_096;
    const MAX_TOTAL_CUSTOM_STATES: usize = 16_384;
    let mut out = Vec::new();
    for entry in palette {
        if out.len() >= MAX_TOTAL_CUSTOM_STATES {
            break;
        }
        let properties = custom_properties(&entry.states);
        let state_count = match &properties {
            Some(properties) if !properties.is_empty() => {
                let mut total = 1usize;
                for (_, values) in properties {
                    if values.is_empty() {
                        total = 0;
                        break;
                    }
                    total = total.saturating_mul(values.len());
                }
                total.min(MAX_CUSTOM_BLOCK_STATES)
            }
            _ => 1,
        };
        for index in 0..state_count {
            if out.len() >= MAX_TOTAL_CUSTOM_STATES {
                break;
            }
            let mut states = BTreeMap::new();
            if let Some(properties) = &properties {
                let mut permutation = index;
                for (name, values) in properties {
                    if values.is_empty() {
                        continue;
                    }
                    let value = values[permutation % values.len()].clone();
                    permutation /= values.len();
                    states.insert(name.clone(), value);
                }
            }
            let network_hash = canonical_block_state_hash(&entry.name, &states).unwrap_or(-2);
            out.push(CustomPaletteState {
                name: entry.name.clone(),
                states,
                network_hash,
            });
        }
    }
    out
}

fn custom_properties(states: &BTreeMap<String, Tag>) -> Option<Vec<(String, Vec<Tag>)>> {
    let Tag::List(properties) = states.get("properties")? else {
        return None;
    };
    let mut out = Vec::with_capacity(properties.len());
    for property in properties {
        let Tag::Compound(compound) = property else {
            return None;
        };
        let Some(Tag::String(name)) = compound.get("name") else {
            return None;
        };
        let values = match compound.get("enum").or_else(|| compound.get("values")) {
            Some(Tag::List(values)) => values.clone(),
            _ => return None,
        };
        out.push((name.clone(), values));
    }
    Some(out)
}

/// FNV-1 64-bit name hash used for the runtime-ID palette ordering (multiply
/// then xor, matching the protocol-766 palette ordering).
fn fnv1_64_block_name(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.as_bytes() {
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        hash ^= u64::from(*byte);
    }
    hash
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
        return ([assets.atlas.missing_tile_index(); 6], false);
    }
    (fallback_face_tiles(short), false)
}

/// Resolves a block name and empty state map to its render descriptor using
/// the active atlas (used by the clean-room demo streamer so its meshes stay
/// compatible with whichever atlas is uploaded).
pub(crate) fn resolve_named_block_info(
    name: &str,
    assets: Option<&GameTerrainAssets>,
) -> BlockRenderInfo {
    let states = BTreeMap::new();
    resolve_block_info(name, &states, assets).0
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

    const VANILLA_AIR: i32 = 11_996;
    const VANILLA_STONE: i32 = 2_403;
    const VANILLA_GRASS_BLOCK: i32 = 10_539;
    const VANILLA_WATER: i32 = 8_785;
    const VANILLA_OAK_LEAVES: i32 = 2_623;

    fn start_game(palette: Vec<BlockPaletteEntry>, hashed: bool) -> StartGame {
        StartGame {
            block_palette: palette,
            block_network_ids_are_hashes: hashed,
            ..StartGame::default()
        }
    }

    #[test]
    fn resolves_vanilla_indexed_runtime_ids_to_layers_and_face_tiles() {
        let game = StartGame::default();
        let visuals = BlockVisuals::from_start_game(&game, None);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(VANILLA_AIR)).layer,
            BlockRenderLayer::Air
        );
        let stone = visuals.resolve(&PaletteEntry::Runtime(VANILLA_STONE));
        assert_eq!(stone.layer, BlockRenderLayer::Opaque);
        assert_eq!(stone.face_texture_layers, [TILE_STONE; 6]);
        let grass = visuals.resolve(&PaletteEntry::Runtime(VANILLA_GRASS_BLOCK));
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
        let water = visuals.resolve(&PaletteEntry::Runtime(VANILLA_WATER));
        assert_eq!(water.layer, BlockRenderLayer::Translucent);
        assert!(water.tinted);
        let leaves = visuals.resolve(&PaletteEntry::Runtime(VANILLA_OAK_LEAVES));
        assert_eq!(leaves.layer, BlockRenderLayer::Cutout);
        assert!(leaves.tinted);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(99_999)).layer,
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
        let game = start_game(Vec::new(), true);
        let visuals = BlockVisuals::from_start_game(&game, None);
        let hash = canonical_block_state_hash("minecraft:stone", &BTreeMap::new()).unwrap();
        let info = visuals.resolve(&PaletteEntry::Runtime(hash));
        assert_eq!(info.layer, BlockRenderLayer::Opaque);
        assert_eq!(info.face_texture_layers, [TILE_STONE; 6]);
        assert_eq!(
            visuals.resolve(&PaletteEntry::Runtime(VANILLA_STONE)).layer,
            BlockRenderLayer::Air
        );
        let indexed = BlockVisuals::from_start_game(&start_game(Vec::new(), false), None);
        assert_eq!(
            indexed.resolve(&PaletteEntry::Runtime(VANILLA_STONE)).layer,
            BlockRenderLayer::Opaque
        );
        assert_eq!(
            indexed.resolve(&PaletteEntry::Runtime(hash)).layer,
            BlockRenderLayer::Air
        );
    }

    #[test]
    fn merges_custom_block_definition_states_into_palette() {
        let mut states = BTreeMap::new();
        let properties = vec![
            Tag::Compound(BTreeMap::from([
                ("name".to_owned(), Tag::String("facing".to_owned())),
                (
                    "enum".to_owned(),
                    Tag::List(vec![
                        Tag::String("north".to_owned()),
                        Tag::String("south".to_owned()),
                    ]),
                ),
            ])),
            Tag::Compound(BTreeMap::from([
                ("name".to_owned(), Tag::String("lit".to_owned())),
                (
                    "enum".to_owned(),
                    Tag::List(vec![Tag::Byte(0), Tag::Byte(1)]),
                ),
            ])),
        ];
        states.insert("properties".to_owned(), Tag::List(properties));
        let custom = BlockPaletteEntry {
            name: "minecraft:test_block".to_owned(),
            states,
        };
        let indexed = BlockVisuals::from_start_game(&start_game(vec![custom.clone()], false), None);
        assert_eq!(indexed.entries.len(), 15_162 + 4);
        assert_eq!(indexed.vanilla_entries, 15_162);
        assert_eq!(indexed.custom_entries, 4);
        let summary = indexed.summary();
        assert!(
            summary.contains("15166 palette entries (15162 vanilla, 4 custom; hashed_ids=false;")
        );

        // Custom states are merged by the unsigned FNV-1 64-bit name hash.
        let custom_hash = fnv1_64_block_name("minecraft:test_block");
        let insert_at = vanilla_palette()
            .entries()
            .iter()
            .filter(|record| {
                fnv1_64_block_name(&format!("minecraft:{}", record.name)) < custom_hash
            })
            .count();
        for offset in 0..4 {
            assert_eq!(
                indexed
                    .resolve(&PaletteEntry::Runtime((insert_at + offset) as i32))
                    .layer,
                BlockRenderLayer::Opaque
            );
        }

        let hashed = BlockVisuals::from_start_game(&start_game(vec![custom], true), None);
        assert_eq!(hashed.entries.len(), 15_162 + 4);
        for (facing, lit) in [("north", 0i8), ("south", 0), ("north", 1), ("south", 1)] {
            let mut state_map = BTreeMap::new();
            state_map.insert("facing".to_owned(), Tag::String(facing.to_owned()));
            state_map.insert("lit".to_owned(), Tag::Byte(lit));
            let hash = canonical_block_state_hash("minecraft:test_block", &state_map).unwrap();
            assert_eq!(
                hashed.resolve(&PaletteEntry::Runtime(hash)).layer,
                BlockRenderLayer::Opaque
            );
        }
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
    fn summary_reports_vanilla_palette_counts() {
        let visuals = BlockVisuals::from_start_game(&StartGame::default(), None);
        let summary = visuals.summary();
        assert!(
            summary.contains("15162 palette entries (15162 vanilla, 0 custom; hashed_ids=false;")
        );
        assert!(summary.contains("fallback_tiles="));
        assert_eq!(
            fnv1_64_block_name("minecraft:cyan_terracotta"),
            35_106_087_384_923_613
        );
    }
}
