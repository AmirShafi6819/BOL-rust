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
use bol_mesh::mesher::{
    BlockRenderInfo, BlockRenderLayer, BlockShape, BoxModel, FaceTintOverrides, FaceTintSpec,
    ModelBox,
};
use bol_render::atlas::{
    MISSING_TILE_INDEX, TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, tile_index_for_block,
};
use bol_session::{BlockPaletteEntry, StartGame, Tag, canonical_block_state_hash};
use bol_world::subchunk::PaletteEntry;

use crate::biome_tint::BiomeColors;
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

/// Block classes whose tint is supplied per biome (`M2-012`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BiomeTintKind {
    #[default]
    None,
    Grass,
    Foliage,
    Water,
}

/// Precomputed render descriptors for the merged vanilla + custom palette.
#[derive(Debug, Clone)]
pub(crate) struct BlockVisuals {
    entries: Vec<BlockRenderInfo>,
    tint_kinds: Vec<BiomeTintKind>,
    names: Vec<String>,
    runtime_ids: Vec<i32>,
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
        let mut names = Vec::with_capacity(vanilla_entries + custom_entries);
        let mut runtime_ids = Vec::with_capacity(vanilla_entries + custom_entries);
        let mut by_hash = HashMap::new();
        let mut counters = VisualCounters::default();
        let hashed_ids = start_game.block_network_ids_are_hashes;
        if custom.is_empty() {
            for (index, record) in vanilla.entries().iter().enumerate() {
                let states = parse_state_text(record.states);
                let (info, from_game_data) = resolve_block_info(record.name, &states, assets);
                record_visual(&mut entries, info, from_game_data, &mut counters);
                names.push(format!("minecraft:{}", record.name));
                let runtime_id = if hashed_ids {
                    record.network_hash
                } else {
                    i32::try_from(index).unwrap_or(i32::MAX)
                };
                runtime_ids.push(runtime_id);
                if hashed_ids {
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
                names.push(name.clone());
                let runtime_id = if hashed_ids {
                    *network_hash
                } else {
                    i32::try_from(index).unwrap_or(i32::MAX)
                };
                runtime_ids.push(runtime_id);
                if hashed_ids {
                    by_hash.insert(*network_hash, index);
                }
            }
        }
        let tint_kinds = names.iter().map(|name| biome_tint_kind(name)).collect();
        Self {
            entries,
            tint_kinds,
            names,
            runtime_ids,
            by_hash,
            hashed_ids,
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
        self.index_for_runtime(*runtime_id)
            .and_then(|index| self.entries.get(index))
            .copied()
            .unwrap_or(BlockRenderInfo::AIR)
    }

    fn index_for_runtime(&self, runtime_id: i32) -> Option<usize> {
        if self.hashed_ids {
            self.by_hash.get(&runtime_id).copied()
        } else {
            usize::try_from(runtime_id).ok()
        }
    }

    /// Applies a biome's grass/foliage/water tint colors to a resolved block
    /// descriptor (`M2-012`). Grass blocks retint only their top-face
    /// override; leaves and water retint every face. Other blocks, including
    /// unknown runtime IDs, are returned unchanged.
    pub(crate) fn apply_biome_tint(
        &self,
        entry: &PaletteEntry,
        mut info: BlockRenderInfo,
        colors: BiomeColors,
    ) -> BlockRenderInfo {
        let PaletteEntry::Runtime(runtime_id) = entry else {
            return info;
        };
        let kind = self
            .index_for_runtime(*runtime_id)
            .and_then(|index| self.tint_kinds.get(index).copied())
            .unwrap_or_default();
        match kind {
            BiomeTintKind::None => {}
            BiomeTintKind::Grass => {
                if let Some(top) = info.face_tint_overrides.top.as_mut() {
                    if top.tinted {
                        top.tint_rgb = colors.grass;
                    }
                }
            }
            BiomeTintKind::Foliage => {
                if info.tinted {
                    info.tint_rgb = colors.foliage;
                }
            }
            BiomeTintKind::Water => {
                if info.tinted {
                    info.tint_rgb = colors.water;
                }
            }
        }
        info
    }

    /// Resolves a storage palette entry to its canonical block identifier
    /// (with `minecraft:` namespace for runtime entries).
    pub(crate) fn block_name<'a>(&'a self, entry: &'a PaletteEntry) -> Option<&'a str> {
        match entry {
            PaletteEntry::Runtime(runtime_id) => self
                .index_for_runtime(*runtime_id)
                .and_then(|index| self.names.get(index))
                .map(String::as_str),
            PaletteEntry::Persistent(map) => match map.get("name") {
                Some(Tag::String(name)) => Some(name.as_str()),
                _ => None,
            },
        }
    }

    /// Returns the runtime block ID used for air in this palette, when known.
    pub(crate) fn air_runtime_id(&self) -> Option<i32> {
        let index = self.names.iter().position(|name| {
            matches!(
                name.strip_prefix("minecraft:").unwrap_or(name),
                "air" | "cave_air" | "void_air"
            )
        })?;
        self.runtime_ids.get(index).copied()
    }

    /// Whether a storage palette entry is an air block.
    pub(crate) fn is_air(&self, entry: &PaletteEntry) -> bool {
        self.block_name(entry).is_some_and(|name| {
            matches!(
                name.strip_prefix("minecraft:").unwrap_or(name),
                "air" | "cave_air" | "void_air"
            )
        })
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
    let shape = resolve_block_shape(short, states);
    let cutout_shape = shape == BlockShape::Cross
        || is_door_block(short)
        || is_trapdoor_block(short)
        || is_torch_block(short)
        || matches!(short, "ladder" | "lever");
    let layer = if is_translucent_block(short) {
        BlockRenderLayer::Translucent
    } else if is_cutout_block(short) || cutout_shape {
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
        emissive_light: emissive_light_for(short, states),
        face_tint_overrides: FaceTintOverrides::default(),
        shape,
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

/// Clean-room block light emission (0..=15) for the bounded mesher light
/// solver (`M2-014`).
///
/// Values follow public Bedrock block-light mechanics. State-dependent
/// emitters (campfires, candles, glow lichen, sea pickles, copper bulbs,
/// respawn anchors) are resolved from the block's state map; unlit or dead
/// variants stay at zero.
fn emissive_light_for(short: &str, states: &BTreeMap<String, Tag>) -> u8 {
    let lit = |flag: &str| state_flag_any(states, flag);
    let has_lit_state = states.contains_key("lit") || states.contains_key("minecraft:lit");
    match short {
        "torch"
        | "underwater_torch"
        | "colored_torch_red"
        | "colored_torch_green"
        | "colored_torch_blue"
        | "colored_torch_purple" => 14,
        "soul_torch" => 10,
        "redstone_torch" => 7,
        "unlit_redstone_torch" => 0,
        "lantern" => 15,
        "soul_lantern" => 10,
        "glowstone"
        | "sea_lantern"
        | "shroomlight"
        | "lit_pumpkin"
        | "beacon"
        | "conduit"
        | "ochre_froglight"
        | "verdant_froglight"
        | "pearlescent_froglight" => 15,
        "lit_redstone_lamp" => 15,
        "redstone_lamp" => 0,
        "lava" | "flowing_lava" => 15,
        "fire" => 15,
        "soul_fire" => 10,
        "campfire" => {
            if lit("extinguished") {
                0
            } else {
                15
            }
        }
        "soul_campfire" => {
            if lit("extinguished") {
                0
            } else {
                10
            }
        }
        "magma" => 3,
        "crying_obsidian" => 10,
        "end_rod" => 14,
        "brewing_stand" => 1,
        "enchanting_table" | "ender_chest" => 7,
        "portal" => 11,
        "end_portal" | "end_gateway" => 15,
        "sculk_sensor" => 1,
        "calibrated_sculk_sensor" => 2,
        "glow_lichen" => {
            if state_u8_any(states, "multi_face_direction_bits").unwrap_or(0) != 0 {
                7
            } else {
                0
            }
        }
        "sea_pickle" => {
            if lit("dead_bit") {
                0
            } else {
                let count = state_u8_any(states, "cluster_count").unwrap_or(0);
                if count == 0 {
                    0
                } else {
                    6 + 3 * (count.min(4) - 1)
                }
            }
        }
        "candle_cake"
        | "white_candle_cake"
        | "orange_candle_cake"
        | "magenta_candle_cake"
        | "light_blue_candle_cake"
        | "yellow_candle_cake"
        | "lime_candle_cake"
        | "pink_candle_cake"
        | "gray_candle_cake"
        | "light_gray_candle_cake"
        | "cyan_candle_cake"
        | "purple_candle_cake"
        | "blue_candle_cake"
        | "brown_candle_cake"
        | "green_candle_cake"
        | "red_candle_cake"
        | "black_candle_cake" => {
            if lit("lit") {
                3
            } else {
                0
            }
        }
        "respawn_anchor" => {
            let charge = state_u8_any(states, "respawn_anchor_charge").unwrap_or(0);
            if charge == 0 {
                0
            } else {
                3 + 4 * (charge.min(4) - 1)
            }
        }
        _ => {
            if short == "candle" || short.ends_with("_candle") {
                if lit("lit") {
                    let count = state_u8_any(states, "candles").unwrap_or(1).clamp(1, 4);
                    count * 3
                } else {
                    0
                }
            } else if short.ends_with("_copper_bulb") || short == "copper_bulb" {
                if has_lit_state && lit("lit") { 15 } else { 0 }
            } else {
                0
            }
        }
    }
}

fn biome_tint_kind(name: &str) -> BiomeTintKind {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(short, "grass" | "grass_block") {
        BiomeTintKind::Grass
    } else if short.contains("leaves") {
        BiomeTintKind::Foliage
    } else if matches!(short, "water" | "flowing_water") {
        BiomeTintKind::Water
    } else {
        BiomeTintKind::None
    }
}

fn state_text(states: &BTreeMap<String, Tag>, key: &str) -> Option<String> {
    state_as_text(states.get(key)?)
}

fn state_u8(states: &BTreeMap<String, Tag>, key: &str) -> Option<u8> {
    state_text(states, key)?.parse::<u8>().ok()
}

fn state_flag(states: &BTreeMap<String, Tag>, key: &str) -> bool {
    state_text(states, key).is_some_and(|text| matches!(text.as_str(), "1" | "true"))
}

fn state_text_any(states: &BTreeMap<String, Tag>, key: &str) -> Option<String> {
    state_text(states, key).or_else(|| {
        let prefixed = format!("minecraft:{key}");
        state_text(states, &prefixed)
    })
}

fn state_u8_any(states: &BTreeMap<String, Tag>, key: &str) -> Option<u8> {
    state_text_any(states, key)?.parse::<u8>().ok()
}

fn state_flag_any(states: &BTreeMap<String, Tag>, key: &str) -> bool {
    state_text_any(states, key).is_some_and(|text| matches!(text.as_str(), "1" | "true"))
}

fn single_box(shape_box: ModelBox) -> BlockShape {
    let mut model = BoxModel::new();
    model.push(shape_box);
    BlockShape::Boxes(model)
}

fn boxes_shape(boxes: impl IntoIterator<Item = ModelBox>) -> BlockShape {
    boxes_shape_with_uv_crop(boxes, None)
}

fn boxes_shape_with_uv_crop(
    boxes: impl IntoIterator<Item = ModelBox>,
    uv_crop: Option<(u8, u8)>,
) -> BlockShape {
    let mut model = match uv_crop {
        Some((u_crop, v_crop)) => BoxModel::new().with_uv_crop(u_crop, v_crop),
        None => BoxModel::new(),
    };
    for model_box in boxes {
        if !model.push(model_box) {
            break;
        }
    }
    BlockShape::Boxes(model)
}

/// Torch and lever textures draw their opaque glyph at tile columns 7..9 and
/// rows 6..16; sample that sub-rectangle on every box face.
const FIXTURE_GLYPH_UV_CROP: (u8, u8) = (8, 7);

fn mirror_box(model_box: ModelBox, axis: usize) -> ModelBox {
    let mut mirrored = model_box;
    mirrored.min[axis] = 16u8.saturating_sub(model_box.max[axis]);
    mirrored.max[axis] = 16u8.saturating_sub(model_box.min[axis]);
    mirrored
}

fn resolve_block_shape(short: &str, states: &BTreeMap<String, Tag>) -> BlockShape {
    if matches!(short, "water" | "flowing_water" | "lava" | "flowing_lava") {
        return liquid_shape(states);
    }
    if short.ends_with("_double_slab") || short.ends_with("double_cut_copper_slab") {
        return BlockShape::Cube;
    }
    if short.ends_with("_slab") {
        let top = state_text(states, "minecraft:vertical_half")
            .or_else(|| state_text(states, "vertical_half"))
            .is_some_and(|half| half == "top");
        return single_box(if top {
            ModelBox::from_bounds(0, 8, 0, 16, 16, 16)
        } else {
            ModelBox::from_bounds(0, 0, 0, 16, 8, 16)
        });
    }
    if short.ends_with("_stairs") {
        let upside_down = state_flag(states, "upside_down_bit");
        let direction = state_u8(states, "weirdo_direction").unwrap_or(0) & 0x03;
        let (base_y0, base_y1, step_y0, step_y1) = if upside_down {
            (8, 16, 0, 8)
        } else {
            (0, 8, 8, 16)
        };
        // Bedrock `weirdo_direction`: 0=East, 1=West, 2=South, 3=North —
        // the direction the stairs' full-block side faces, so the half-width
        // step sits on that half of the block.
        let step = match direction {
            0 => ModelBox::from_bounds(8, step_y0, 0, 16, step_y1, 16),
            1 => ModelBox::from_bounds(0, step_y0, 0, 8, step_y1, 16),
            2 => ModelBox::from_bounds(0, step_y0, 8, 16, step_y1, 16),
            _ => ModelBox::from_bounds(0, step_y0, 0, 16, step_y1, 8),
        };
        let mut model = BoxModel::new();
        model.push(ModelBox::from_bounds(0, base_y0, 0, 16, base_y1, 16));
        model.push(step);
        return BlockShape::Boxes(model);
    }
    if is_cross_plant(short) {
        return BlockShape::Cross;
    }
    if short.ends_with("_carpet") || matches!(short, "moss_carpet" | "pale_moss_carpet") {
        return single_box(ModelBox::from_bounds(0, 0, 0, 16, 1, 16));
    }
    if short == "snow_layer" {
        let height = state_u8(states, "height").unwrap_or(0).min(7);
        let top = (height + 1) * 2;
        if top >= 16 {
            return BlockShape::Cube;
        }
        return single_box(ModelBox::from_bounds(0, 0, 0, 16, top, 16));
    }
    if is_torch_block(short) {
        return torch_shape(states);
    }
    if short.ends_with("_button") {
        return button_shape(states);
    }
    if short == "lever" {
        return lever_shape(states);
    }
    if short == "ladder" {
        return ladder_shape(states);
    }
    if short == "fence_gate" || short.ends_with("_fence_gate") {
        return fence_gate_shape(states);
    }
    if short == "fence" || short.ends_with("_fence") {
        return BlockShape::Fence;
    }
    if short == "iron_bars" || short.ends_with("_pane") {
        return BlockShape::Pane;
    }
    if short.ends_with("_wall") {
        return wall_shape(states);
    }
    if is_door_block(short) {
        let direction = state_u8(states, "direction").unwrap_or(0) & 0x03;
        let open = state_flag(states, "open_bit");
        let hinge = state_flag(states, "door_hinge_bit");
        if !open {
            // Closed door panel sits on the edge opposite the door's "inside"
            // facing: direction 0=South, 1=West, 2=North, 3=East. The hinge
            // only chooses the open rotation side, not the closed panel edge.
            return single_box(match direction {
                0 => ModelBox::from_bounds(0, 0, 0, 16, 16, 3),
                1 => ModelBox::from_bounds(13, 0, 0, 16, 16, 16),
                2 => ModelBox::from_bounds(0, 0, 13, 16, 16, 16),
                _ => ModelBox::from_bounds(0, 0, 0, 3, 16, 16),
            });
        }
        return single_box(match (direction, hinge) {
            (0, false) => ModelBox::from_bounds(13, 0, 0, 16, 16, 16),
            (0, true) => ModelBox::from_bounds(0, 0, 0, 3, 16, 16),
            (1, false) => ModelBox::from_bounds(0, 0, 13, 16, 16, 16),
            (1, true) => ModelBox::from_bounds(0, 0, 0, 16, 16, 3),
            (2, false) => ModelBox::from_bounds(0, 0, 0, 3, 16, 16),
            (2, true) => ModelBox::from_bounds(13, 0, 0, 16, 16, 16),
            (3, false) => ModelBox::from_bounds(0, 0, 0, 16, 16, 3),
            _ => ModelBox::from_bounds(0, 0, 13, 16, 16, 16),
        });
    }
    if is_trapdoor_block(short) {
        let direction = state_u8(states, "direction").unwrap_or(0) & 0x03;
        let open = state_flag(states, "open_bit");
        let upside_down = state_flag(states, "upside_down_bit");
        if !open {
            let y0 = if upside_down { 13 } else { 0 };
            return single_box(ModelBox::from_bounds(0, y0, 0, 16, y0 + 3, 16));
        }
        return single_box(match direction {
            0 => ModelBox::from_bounds(0, 0, 13, 16, 16, 16),
            1 => ModelBox::from_bounds(13, 0, 0, 16, 16, 16),
            2 => ModelBox::from_bounds(0, 0, 0, 16, 16, 3),
            _ => ModelBox::from_bounds(0, 0, 0, 3, 16, 16),
        });
    }
    BlockShape::Cube
}

/// Clean-room fluid surface box from Bedrock `liquid_depth` (`M2-013`).
///
/// The high bit (`0x8`) marks falling fluid and renders full height. The low
/// three bits (`0..=7`) are the fluid level: `0` is full height and each
/// level lowers the surface by `2/16` (levels `0..=7` -> `16, 14, 12, 10, 8,
/// 6, 4, 2` in `1/16`-block units). Fluids always use full-tile UVs so
/// partial heights do not crop the texture.
fn liquid_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let depth = state_u8_any(states, "liquid_depth").unwrap_or(0);
    let height = if depth & 0x08 != 0 {
        16
    } else {
        16u8.saturating_sub((depth & 0x07).saturating_mul(2))
    };
    boxes_shape_with_uv_crop(
        [ModelBox::from_bounds(0, 0, 0, 16, height, 16)],
        Some((0, 0)),
    )
}

fn is_torch_block(short: &str) -> bool {
    short == "torch" || short.ends_with("_torch") || short.starts_with("colored_torch_")
}

fn torch_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let north = [
        ModelBox::from_bounds(7, 0, 13, 9, 4, 16),
        ModelBox::from_bounds(7, 4, 11, 9, 7, 14),
        ModelBox::from_bounds(7, 7, 9, 9, 10, 12),
    ];
    let east = [
        ModelBox::from_bounds(0, 0, 7, 3, 4, 9),
        ModelBox::from_bounds(2, 4, 7, 5, 7, 9),
        ModelBox::from_bounds(4, 7, 7, 7, 10, 9),
    ];
    let glyph = Some(FIXTURE_GLYPH_UV_CROP);
    match state_text_any(states, "torch_facing_direction").as_deref() {
        Some("north") => boxes_shape_with_uv_crop(north, glyph),
        Some("south") => {
            boxes_shape_with_uv_crop(north.map(|model_box| mirror_box(model_box, 2)), glyph)
        }
        Some("east") => boxes_shape_with_uv_crop(east, glyph),
        Some("west") => {
            boxes_shape_with_uv_crop(east.map(|model_box| mirror_box(model_box, 0)), glyph)
        }
        _ => boxes_shape_with_uv_crop([ModelBox::from_bounds(7, 0, 7, 9, 10, 9)], glyph),
    }
}

fn button_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let facing = state_u8_any(states, "facing_direction").unwrap_or(0);
    let pressed = state_flag_any(states, "button_pressed_bit");
    let thickness = if pressed { 1u8 } else { 2u8 };
    let edge = 16 - thickness;
    let model_box = match facing {
        0 => ModelBox::from_bounds(5, edge, 5, 11, 16, 11),
        1 => ModelBox::from_bounds(5, 0, 5, 11, thickness, 11),
        2 => ModelBox::from_bounds(5, 5, edge, 11, 11, 16),
        3 => ModelBox::from_bounds(5, 5, 0, 11, 11, thickness),
        4 => ModelBox::from_bounds(edge, 5, 5, 16, 11, 11),
        _ => ModelBox::from_bounds(0, 5, 5, thickness, 11, 11),
    };
    single_box(model_box)
}

fn lever_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let direction = state_text_any(states, "lever_direction");
    let open = state_flag_any(states, "open_bit");
    let floor_base = ModelBox::from_bounds(5, 0, 5, 11, 2, 11);
    let floor = |east_west: bool| {
        let handle = if east_west {
            if open {
                ModelBox::from_bounds(8, 2, 7, 12, 8, 9)
            } else {
                ModelBox::from_bounds(4, 2, 7, 8, 8, 9)
            }
        } else if open {
            ModelBox::from_bounds(7, 2, 8, 9, 8, 12)
        } else {
            ModelBox::from_bounds(7, 2, 4, 9, 8, 8)
        };
        [floor_base, handle]
    };
    let wall_handle_y = if open { (4, 6) } else { (8, 10) };
    let north_base = ModelBox::from_bounds(5, 5, 14, 11, 11, 16);
    let north_handle = ModelBox::from_bounds(7, wall_handle_y.0, 8, 9, wall_handle_y.1, 14);
    let south_base = ModelBox::from_bounds(5, 5, 0, 11, 11, 2);
    let south_handle = ModelBox::from_bounds(7, wall_handle_y.0, 2, 9, wall_handle_y.1, 8);
    let east_base = ModelBox::from_bounds(0, 5, 5, 2, 11, 11);
    let east_handle = ModelBox::from_bounds(2, wall_handle_y.0, 7, 8, wall_handle_y.1, 9);
    let west_base = ModelBox::from_bounds(14, 5, 5, 16, 11, 11);
    let west_handle = ModelBox::from_bounds(8, wall_handle_y.0, 7, 14, wall_handle_y.1, 9);
    let glyph = Some(FIXTURE_GLYPH_UV_CROP);
    match direction.as_deref() {
        Some("down_east_west") => {
            boxes_shape_with_uv_crop(floor(true).map(|model_box| mirror_box(model_box, 1)), glyph)
        }
        Some("down_north_south") => boxes_shape_with_uv_crop(
            floor(false).map(|model_box| mirror_box(model_box, 1)),
            glyph,
        ),
        Some("east") => boxes_shape_with_uv_crop([east_base, east_handle], glyph),
        Some("west") => boxes_shape_with_uv_crop([west_base, west_handle], glyph),
        Some("north") => boxes_shape_with_uv_crop([north_base, north_handle], glyph),
        Some("south") => boxes_shape_with_uv_crop([south_base, south_handle], glyph),
        Some("up_north_south") => boxes_shape_with_uv_crop(floor(false), glyph),
        _ => boxes_shape_with_uv_crop(floor(true), glyph),
    }
}

fn ladder_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let facing = state_u8_any(states, "facing_direction").unwrap_or(2);
    let model_box = match facing {
        0 | 2 => ModelBox::from_bounds(0, 0, 13, 16, 16, 16),
        1 | 3 => ModelBox::from_bounds(0, 0, 0, 16, 16, 3),
        4 => ModelBox::from_bounds(13, 0, 0, 16, 16, 16),
        _ => ModelBox::from_bounds(0, 0, 0, 3, 16, 16),
    };
    single_box(model_box)
}

fn fence_gate_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let direction = state_u8_any(states, "direction").unwrap_or(0) & 0x03;
    let open = state_flag_any(states, "open_bit");
    let in_wall = state_flag_any(states, "in_wall_bit");
    let spans_x = (direction % 2 == 0) ^ open;
    let (post_height, low_rail_y, high_rail_y) = if in_wall { (13, 2, 6) } else { (16, 5, 9) };
    if spans_x {
        boxes_shape([
            ModelBox::from_bounds(0, 0, 6, 2, post_height, 10),
            ModelBox::from_bounds(14, 0, 6, 16, post_height, 10),
            ModelBox::from_bounds(2, low_rail_y, 7, 14, low_rail_y + 2, 9),
            ModelBox::from_bounds(2, high_rail_y, 7, 14, high_rail_y + 2, 9),
        ])
    } else {
        boxes_shape([
            ModelBox::from_bounds(6, 0, 0, 10, post_height, 2),
            ModelBox::from_bounds(6, 0, 14, 10, post_height, 16),
            ModelBox::from_bounds(7, low_rail_y, 2, 9, low_rail_y + 2, 14),
            ModelBox::from_bounds(7, high_rail_y, 2, 9, high_rail_y + 2, 14),
        ])
    }
}

fn wall_shape(states: &BTreeMap<String, Tag>) -> BlockShape {
    let mut model = BoxModel::new();
    if state_flag_any(states, "wall_post_bit") {
        let _ = model.push(ModelBox::from_bounds(4, 0, 4, 12, 16, 12));
    }
    for (key, kind) in [
        ("wall_connection_type_north", 0u8),
        ("wall_connection_type_south", 1),
        ("wall_connection_type_west", 2),
        ("wall_connection_type_east", 3),
    ] {
        let height = match state_text_any(states, key).as_deref() {
            Some("short") => 14,
            Some("tall") => 16,
            _ => continue,
        };
        let arm = match kind {
            0 => ModelBox::from_bounds(5, 0, 0, 11, height, 8),
            1 => ModelBox::from_bounds(5, 0, 8, 11, height, 16),
            2 => ModelBox::from_bounds(0, 0, 5, 8, height, 11),
            _ => ModelBox::from_bounds(8, 0, 5, 16, height, 11),
        };
        let _ = model.push(arm);
    }
    BlockShape::Boxes(model)
}

fn is_door_block(short: &str) -> bool {
    short.ends_with("_door") || matches!(short, "wooden_door" | "iron_door" | "copper_door")
}

fn is_trapdoor_block(short: &str) -> bool {
    short.ends_with("_trapdoor") || short == "trapdoor"
}

fn is_cross_plant(short: &str) -> bool {
    matches!(
        short,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "deadbush"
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
            | "torchflower"
            | "closed_eyeblossom"
            | "open_eyeblossom"
            | "brown_mushroom"
            | "red_mushroom"
            | "crimson_fungus"
            | "warped_fungus"
            | "crimson_roots"
            | "warped_roots"
            | "nether_sprouts"
            | "sweet_berry_bush"
            | "bamboo_sapling"
            | "bamboo"
            | "sugar_cane"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroot"
            | "melon_stem"
            | "pumpkin_stem"
            | "nether_wart"
            | "torchflower_crop"
            | "pitcher_crop"
            | "spore_blossom"
            | "glow_lichen"
            | "hanging_roots"
            | "short_dry_grass"
            | "tall_dry_grass"
            | "bush"
            | "firefly_bush"
            | "wildflowers"
            | "pink_petals"
            | "leaf_litter"
            | "kelp"
            | "seagrass"
    ) || short.ends_with("_sapling")
        || short.ends_with("_tulip")
        || short.ends_with("_coral_fan")
        || short.ends_with("_coral_wall_fan")
        || short.contains("vine")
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

fn push_candidate(out: &mut Vec<(String, usize)>, key: &str, candidate_variant: usize) {
    let key = key.to_owned();
    if !out.iter().any(|(existing, existing_variant)| {
        *existing == key && *existing_variant == candidate_variant
    }) {
        out.push((key, candidate_variant));
    }
}

fn candidate_blocks(name: &str, short: &str, variant: usize) -> Vec<(String, usize)> {
    let mut out = vec![(name.to_owned(), variant)];
    if short == "grass_block" {
        push_candidate(&mut out, "grass", variant);
    }
    if let Some(stem) = short.strip_suffix("_planks") {
        if let Some(index) = wood_variant(stem) {
            push_candidate(&mut out, "planks", index);
        }
    } else if let Some(stem) = short.strip_suffix("_log") {
        if let Some(index) = wood_variant(stem) {
            if index < 4 {
                push_candidate(&mut out, "log", index);
            } else {
                push_candidate(&mut out, "log2", index - 4);
            }
        }
    } else if let Some(stem) = short.strip_suffix("_leaves") {
        if let Some(index) = wood_variant(stem) {
            if index < 4 {
                push_candidate(&mut out, "leaves", index);
            } else {
                push_candidate(&mut out, "leaves2", index - 4);
            }
        }
    }
    if let Some(stem) = short.strip_suffix("_double_slab") {
        push_slab_candidates(&mut out, stem, variant);
    } else if let Some(stem) = short.strip_suffix("_slab") {
        push_slab_candidates(&mut out, stem, variant);
    } else if let Some(stem) = short.strip_suffix("_stairs") {
        if let Some(index) = wood_variant(stem) {
            push_candidate(&mut out, "planks", index);
        }
        push_candidate(&mut out, stem, variant);
        if let Some(alias) = legacy_material_alias(stem) {
            push_candidate(&mut out, alias, variant);
        }
    } else if let Some(stem) = short.strip_suffix("_carpet") {
        if let Some(index) = wool_color_index(stem) {
            push_candidate(&mut out, "carpet", index);
        }
    }
    match short {
        "short_grass" | "tall_grass" => push_candidate(&mut out, "tallgrass", 0),
        "fern" | "large_fern" => push_candidate(&mut out, "tallgrass", 2),
        "dandelion" => push_candidate(&mut out, "yellow_flower", 0),
        "brown_mushroom" => push_candidate(&mut out, "mushroom_brown", 0),
        "red_mushroom" => push_candidate(&mut out, "mushroom_red", 0),
        "dead_bush" | "deadbush" => push_candidate(&mut out, "deadbush", 0),
        "sugar_cane" => push_candidate(&mut out, "reeds", 0),
        "oak_door" => push_candidate(&mut out, "wooden_door", 0),
        "oak_trapdoor" => push_candidate(&mut out, "trapdoor", 0),
        "oak_button" => push_candidate(&mut out, "wooden_button", 0),
        "oak_fence_gate" => push_candidate(&mut out, "fence_gate", 0),
        _ => {}
    }
    if let Some(stem) = short.strip_suffix("_fence") {
        if let Some(index) = wood_variant(stem) {
            push_candidate(&mut out, "fence", index);
        }
    }
    if let Some(stem) = short.strip_suffix("_stained_glass_pane") {
        if let Some(index) = wool_color_index(stem) {
            push_candidate(&mut out, "stained_glass_pane", index);
        }
    }
    if let Some(rest) = short.strip_prefix("hard_") {
        if rest == "glass_pane" {
            push_candidate(&mut out, "glass_pane", 0);
        } else if rest.ends_with("_stained_glass_pane") {
            push_candidate(&mut out, rest, 0);
        }
    }
    if short == "underwater_torch" || short.starts_with("colored_torch_") {
        // Chemistry-pack torches are not part of the vanilla resource-pack
        // stack; fall back to the vanilla torch texture when a pack does not
        // supply their dedicated alias.
        push_candidate(&mut out, "torch_on", 0);
    }
    if let Some(index) = flower_variant(short) {
        push_candidate(&mut out, "red_flower", index);
    }
    if let Some(stem) = short.strip_suffix("_sapling") {
        if let Some(index) = wood_variant(stem) {
            push_candidate(&mut out, "sapling", index);
        }
    }
    out
}

fn push_slab_candidates(out: &mut Vec<(String, usize)>, stem: &str, variant: usize) {
    if let Some(index) = wood_variant(stem) {
        push_candidate(out, "wooden_slab", index);
        push_candidate(out, "planks", index);
    }
    if stem == "smooth_stone" || stem == "stone" {
        push_candidate(out, "stone_slab", 0);
    }
    push_candidate(out, stem, variant);
    if let Some(alias) = legacy_material_alias(stem) {
        push_candidate(out, alias, variant);
    }
}

fn legacy_material_alias(stem: &str) -> Option<&'static str> {
    match stem {
        "stone_brick" => Some("stonebrick"),
        "smooth_stone" => Some("stone"),
        "cobbled_deepslate" | "deepslate" => Some("deepslate"),
        "prismarine_brick" => Some("prismarine_bricks"),
        "smooth_sandstone" | "cut_sandstone" => Some("sandstone_normal"),
        "smooth_red_sandstone" | "cut_red_sandstone" => Some("red_sandstone_normal"),
        "smooth_quartz" => Some("quartz_block_top"),
        _ => None,
    }
}

fn flower_variant(short: &str) -> Option<usize> {
    match short {
        "poppy" => Some(0),
        "blue_orchid" => Some(1),
        "allium" => Some(2),
        "azure_bluet" => Some(3),
        "red_tulip" => Some(4),
        "orange_tulip" => Some(5),
        "white_tulip" => Some(6),
        "pink_tulip" => Some(7),
        "oxeye_daisy" => Some(8),
        "cornflower" => Some(9),
        "lily_of_the_valley" => Some(10),
        _ => None,
    }
}

fn wool_color_index(color: &str) -> Option<usize> {
    match color {
        "white" => Some(0),
        "orange" => Some(1),
        "magenta" => Some(2),
        "light_blue" => Some(3),
        "yellow" => Some(4),
        "lime" => Some(5),
        "pink" => Some(6),
        "gray" => Some(7),
        "light_gray" | "silver" => Some(8),
        "cyan" => Some(9),
        "purple" => Some(10),
        "blue" => Some(11),
        "brown" => Some(12),
        "green" => Some(13),
        "red" => Some(14),
        "black" => Some(15),
        _ => None,
    }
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
                | "iron_bars"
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
        "lava" | "flowing_lava" => "minecraft:lava",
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
    fn biome_tint_applies_to_grass_top_leaves_and_water_only() {
        use crate::biome_tint::biome_colors;
        use bol_mesh::vertex::Face;

        let visuals = BlockVisuals::from_start_game(&StartGame::default(), None);
        let colors = biome_colors(6); // swamp: distinct grass, foliage, water
        assert_ne!(colors.grass, GRASS_TINT_RGB);
        assert_ne!(colors.water, WATER_TINT_RGB);

        let grass_entry = PaletteEntry::Runtime(VANILLA_GRASS_BLOCK);
        let grass = visuals.resolve(&grass_entry);
        let tinted_grass = visuals.apply_biome_tint(&grass_entry, grass, colors);
        assert_eq!(
            tinted_grass.face_tint_overrides.top,
            Some(FaceTintSpec {
                tint_rgb: colors.grass,
                tinted: true
            })
        );
        for face in [Face::Down, Face::North, Face::South, Face::West, Face::East] {
            let tint = tinted_grass.tint_for_face(face);
            assert_eq!(tint.tint_rgb, [255, 255, 255], "{face:?}");
            assert!(!tint.tinted, "{face:?}");
        }
        assert_eq!(tinted_grass.layer, BlockRenderLayer::Opaque);

        let leaves_entry = PaletteEntry::Runtime(VANILLA_OAK_LEAVES);
        let leaves = visuals.resolve(&leaves_entry);
        let tinted_leaves = visuals.apply_biome_tint(&leaves_entry, leaves, colors);
        for face in Face::ALL {
            let tint = tinted_leaves.tint_for_face(face);
            assert_eq!(tint.tint_rgb, colors.foliage, "{face:?}");
            assert!(tint.tinted, "{face:?}");
        }
        assert_eq!(tinted_leaves.layer, BlockRenderLayer::Cutout);

        let water_entry = PaletteEntry::Runtime(VANILLA_WATER);
        let water = visuals.resolve(&water_entry);
        let tinted_water = visuals.apply_biome_tint(&water_entry, water, colors);
        for face in Face::ALL {
            let tint = tinted_water.tint_for_face(face);
            assert_eq!(tint.tint_rgb, colors.water, "{face:?}");
            assert!(tint.tinted, "{face:?}");
        }
        assert_eq!(tinted_water.layer, BlockRenderLayer::Translucent);

        let stone_entry = PaletteEntry::Runtime(VANILLA_STONE);
        let stone = visuals.resolve(&stone_entry);
        assert_eq!(visuals.apply_biome_tint(&stone_entry, stone, colors), stone);
        let unknown_entry = PaletteEntry::Runtime(99_999);
        let unknown = visuals.resolve(&unknown_entry);
        assert_eq!(
            visuals.apply_biome_tint(&unknown_entry, unknown, colors),
            unknown
        );
        let persistent_entry = PaletteEntry::Persistent(BTreeMap::new());
        let persistent = visuals.resolve(&persistent_entry);
        assert_eq!(
            visuals.apply_biome_tint(&persistent_entry, persistent, colors),
            persistent
        );
    }

    #[test]
    fn block_names_and_air_ids_follow_active_palette() {
        let indexed = BlockVisuals::from_start_game(&StartGame::default(), None);
        assert_eq!(indexed.air_runtime_id(), Some(VANILLA_AIR));
        assert!(indexed.is_air(&PaletteEntry::Runtime(VANILLA_AIR)));
        assert_eq!(
            indexed.block_name(&PaletteEntry::Runtime(VANILLA_STONE)),
            Some("minecraft:stone")
        );
        assert!(!indexed.is_air(&PaletteEntry::Runtime(VANILLA_STONE)));
        assert_eq!(indexed.block_name(&PaletteEntry::Runtime(99_999)), None);

        let hashed = BlockVisuals::from_start_game(&start_game(Vec::new(), true), None);
        let air_hash = canonical_block_state_hash("minecraft:air", &BTreeMap::new()).unwrap();
        assert_ne!(air_hash, VANILLA_AIR);
        assert_eq!(hashed.air_runtime_id(), Some(air_hash));
        assert!(hashed.is_air(&PaletteEntry::Runtime(air_hash)));
        assert_eq!(
            hashed.block_name(&PaletteEntry::Runtime(air_hash)),
            Some("minecraft:air")
        );

        let persistent_stone = PaletteEntry::Persistent(BTreeMap::from([(
            "name".to_owned(),
            Tag::String("minecraft:stone".to_owned()),
        )]));
        assert_eq!(
            indexed.block_name(&persistent_stone),
            Some("minecraft:stone")
        );
        assert!(!indexed.is_air(&persistent_stone));
        let persistent_cave_air = PaletteEntry::Persistent(BTreeMap::from([(
            "name".to_owned(),
            Tag::String("minecraft:cave_air".to_owned()),
        )]));
        assert!(indexed.is_air(&persistent_cave_air));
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

    fn state_map(pairs: &[(&str, &str)]) -> BTreeMap<String, Tag> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Tag::String((*value).to_owned())))
            .collect()
    }

    #[test]
    fn emissive_light_covers_static_and_state_dependent_emitters() {
        let resolve = |name: &str, states: &[(&str, &str)]| {
            resolve_block_info(name, &state_map(states), None)
                .0
                .emissive_light
        };
        assert_eq!(
            resolve("minecraft:stone", &[]),
            0,
            "ordinary opaque blocks emit no light"
        );
        assert_eq!(
            resolve("minecraft:torch", &[("torch_facing_direction", "west")]),
            14
        );
        assert_eq!(resolve("minecraft:soul_torch", &[]), 10);
        assert_eq!(resolve("minecraft:redstone_torch", &[]), 7);
        assert_eq!(resolve("minecraft:unlit_redstone_torch", &[]), 0);
        assert_eq!(resolve("minecraft:lantern", &[("hanging", "1")]), 15);
        assert_eq!(resolve("minecraft:soul_lantern", &[]), 10);
        assert_eq!(resolve("minecraft:glowstone", &[]), 15);
        assert_eq!(resolve("minecraft:lava", &[("liquid_depth", "0")]), 15);
        assert_eq!(resolve("minecraft:fire", &[("age", "3")]), 15);
        assert_eq!(resolve("minecraft:soul_fire", &[("age", "0")]), 10);
        assert_eq!(resolve("minecraft:magma", &[]), 3);
        assert_eq!(resolve("minecraft:crying_obsidian", &[]), 10);
        assert_eq!(resolve("minecraft:end_rod", &[]), 14);
        assert_eq!(resolve("minecraft:sea_lantern", &[]), 15);
        assert_eq!(resolve("minecraft:shroomlight", &[]), 15);
        assert_eq!(resolve("minecraft:lit_pumpkin", &[]), 15);
        assert_eq!(resolve("minecraft:lit_redstone_lamp", &[]), 15);
        assert_eq!(resolve("minecraft:redstone_lamp", &[]), 0);
        assert_eq!(resolve("minecraft:ochre_froglight", &[]), 15);
        assert_eq!(resolve("minecraft:beacon", &[]), 15);
        assert_eq!(resolve("minecraft:conduit", &[]), 15);
        assert_eq!(resolve("minecraft:enchanting_table", &[]), 7);
        assert_eq!(resolve("minecraft:brewing_stand", &[]), 1);
        assert_eq!(resolve("minecraft:campfire", &[("extinguished", "0")]), 15);
        assert_eq!(resolve("minecraft:campfire", &[("extinguished", "1")]), 0);
        assert_eq!(
            resolve("minecraft:soul_campfire", &[("extinguished", "0")]),
            10
        );
        assert_eq!(
            resolve("minecraft:candle", &[("candles", "3"), ("lit", "1")]),
            9
        );
        assert_eq!(
            resolve("minecraft:red_candle", &[("candles", "0"), ("lit", "1")]),
            3
        );
        assert_eq!(
            resolve("minecraft:candle", &[("candles", "4"), ("lit", "0")]),
            0
        );
        assert_eq!(resolve("minecraft:candle_cake", &[("lit", "1")]), 3);
        assert_eq!(resolve("minecraft:candle_cake", &[("lit", "0")]), 0);
        assert_eq!(
            resolve(
                "minecraft:glow_lichen",
                &[("multi_face_direction_bits", "0")]
            ),
            0
        );
        assert_eq!(
            resolve(
                "minecraft:glow_lichen",
                &[("multi_face_direction_bits", "5")]
            ),
            7
        );
        assert_eq!(
            resolve(
                "minecraft:sea_pickle",
                &[("cluster_count", "3"), ("dead_bit", "0")]
            ),
            12
        );
        assert_eq!(
            resolve(
                "minecraft:sea_pickle",
                &[("cluster_count", "3"), ("dead_bit", "1")]
            ),
            0
        );
        assert_eq!(
            resolve(
                "minecraft:copper_bulb",
                &[("lit", "1"), ("powered_bit", "1")]
            ),
            15
        );
        assert_eq!(
            resolve(
                "minecraft:copper_bulb",
                &[("lit", "0"), ("powered_bit", "0")]
            ),
            0
        );
        assert_eq!(
            resolve(
                "minecraft:respawn_anchor",
                &[("respawn_anchor_charge", "4")]
            ),
            15
        );
    }

    fn box_bounds(info: &BlockRenderInfo) -> Vec<([u8; 3], [u8; 3])> {
        match info.shape {
            BlockShape::Boxes(model) => model
                .boxes()
                .iter()
                .map(|model_box| (model_box.min, model_box.max))
                .collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn slab_and_double_slab_shapes_follow_vertical_half_state() {
        let bottom = resolve_block_info(
            "minecraft:oak_slab",
            &state_map(&[("minecraft:vertical_half", "bottom")]),
            None,
        )
        .0;
        assert_eq!(bottom.layer, BlockRenderLayer::Opaque);
        assert_eq!(
            box_bounds(&bottom),
            vec![([0, 0, 0], [16, 8, 16])],
            "bottom slab"
        );
        let top = resolve_block_info(
            "minecraft:oak_slab",
            &state_map(&[("minecraft:vertical_half", "top")]),
            None,
        )
        .0;
        assert_eq!(box_bounds(&top), vec![([0, 8, 0], [16, 16, 16])]);
        for name in [
            "minecraft:oak_double_slab",
            "minecraft:double_cut_copper_slab",
            "minecraft:exposed_double_cut_copper_slab",
            "minecraft:oxidized_double_cut_copper_slab",
            "minecraft:weathered_double_cut_copper_slab",
            "minecraft:waxed_double_cut_copper_slab",
            "minecraft:waxed_exposed_double_cut_copper_slab",
            "minecraft:waxed_oxidized_double_cut_copper_slab",
            "minecraft:waxed_weathered_double_cut_copper_slab",
        ] {
            let double = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(double.shape, BlockShape::Cube, "{name}");
        }
        let single_copper = resolve_block_info(
            "minecraft:cut_copper_slab",
            &state_map(&[("minecraft:vertical_half", "bottom")]),
            None,
        )
        .0;
        assert_eq!(box_bounds(&single_copper), vec![([0, 0, 0], [16, 8, 16])]);
    }

    #[test]
    fn stairs_shape_follows_weirdo_direction_and_upside_down_bit() {
        for (direction, step_min, step_max) in [
            ("0", [8, 8, 0], [16, 16, 16]),
            ("1", [0, 8, 0], [8, 16, 16]),
            ("2", [0, 8, 8], [16, 16, 16]),
            ("3", [0, 8, 0], [16, 16, 8]),
        ] {
            let info = resolve_block_info(
                "minecraft:stone_stairs",
                &state_map(&[("weirdo_direction", direction), ("upside_down_bit", "0")]),
                None,
            )
            .0;
            assert_eq!(
                box_bounds(&info),
                vec![([0, 0, 0], [16, 8, 16]), (step_min, step_max)],
                "direction {direction}"
            );
        }
        let upside_down = resolve_block_info(
            "minecraft:stone_stairs",
            &state_map(&[("weirdo_direction", "0"), ("upside_down_bit", "1")]),
            None,
        )
        .0;
        assert_eq!(
            box_bounds(&upside_down),
            vec![([0, 8, 0], [16, 16, 16]), ([8, 0, 0], [16, 8, 16])]
        );
    }

    #[test]
    fn plants_use_cross_shape_and_cutout_layer() {
        for name in [
            "minecraft:poppy",
            "minecraft:short_grass",
            "minecraft:oak_sapling",
            "minecraft:crimson_roots",
            "minecraft:white_tulip",
        ] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.shape, BlockShape::Cross, "{name}");
            assert_eq!(info.layer, BlockRenderLayer::Cutout, "{name}");
        }
        let lily = resolve_block_info("minecraft:waterlily", &BTreeMap::new(), None).0;
        assert_eq!(lily.shape, BlockShape::Cube);
        assert_eq!(lily.layer, BlockRenderLayer::Cutout);
    }

    #[test]
    fn carpet_and_snow_layer_heights_map_to_box_models() {
        for name in ["minecraft:white_carpet", "minecraft:moss_carpet"] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.layer, BlockRenderLayer::Opaque);
            assert_eq!(box_bounds(&info), vec![([0, 0, 0], [16, 1, 16])], "{name}");
        }
        let snow0 =
            resolve_block_info("minecraft:snow_layer", &state_map(&[("height", "0")]), None).0;
        assert_eq!(box_bounds(&snow0), vec![([0, 0, 0], [16, 2, 16])]);
        let snow3 =
            resolve_block_info("minecraft:snow_layer", &state_map(&[("height", "3")]), None).0;
        assert_eq!(box_bounds(&snow3), vec![([0, 0, 0], [16, 8, 16])]);
        let snow7 =
            resolve_block_info("minecraft:snow_layer", &state_map(&[("height", "7")]), None).0;
        assert_eq!(snow7.shape, BlockShape::Cube);
    }

    #[test]
    fn liquid_shapes_follow_liquid_depth_and_lava_uses_fallback_tile() {
        for name in ["minecraft:water", "minecraft:flowing_water"] {
            for (depth, height) in [
                ("0", 16u8),
                ("1", 14),
                ("2", 12),
                ("4", 8),
                ("7", 2),
                ("8", 16),
                ("12", 16),
                ("15", 16),
            ] {
                let info = resolve_block_info(name, &state_map(&[("liquid_depth", depth)]), None).0;
                assert_eq!(
                    info.layer,
                    BlockRenderLayer::Translucent,
                    "{name} depth {depth}"
                );
                assert!(info.tinted, "{name} depth {depth}");
                assert_eq!(
                    box_bounds(&info),
                    vec![([0, 0, 0], [16, height, 16])],
                    "{name} depth {depth}"
                );
                let BlockShape::Boxes(model) = info.shape else {
                    panic!("liquid must use a column box");
                };
                assert_eq!(model.len(), 1);
                assert_eq!(model.uv_crop(), Some((0, 0)), "{name} depth {depth}");
            }
        }
        for name in ["minecraft:lava", "minecraft:flowing_lava"] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.layer, BlockRenderLayer::Opaque, "{name}");
            assert!(!info.tinted, "{name}");
            assert_eq!(
                info.face_texture_layers,
                [bol_render::atlas::TILE_LAVA; 6],
                "{name}"
            );
            assert_eq!(box_bounds(&info), vec![([0, 0, 0], [16, 16, 16])]);
            let flowing = resolve_block_info(name, &state_map(&[("liquid_depth", "4")]), None).0;
            assert_eq!(box_bounds(&flowing), vec![([0, 0, 0], [16, 8, 16])]);
        }
    }

    #[test]
    fn door_and_trapdoor_shapes_follow_orientation_states() {
        for (direction, expected_min, expected_max) in [
            ("0", [0, 0, 0], [16, 16, 3]),
            ("1", [13, 0, 0], [16, 16, 16]),
            ("2", [0, 0, 13], [16, 16, 16]),
            ("3", [0, 0, 0], [3, 16, 16]),
        ] {
            for hinge in ["0", "1"] {
                let closed = resolve_block_info(
                    "minecraft:wooden_door",
                    &state_map(&[
                        ("direction", direction),
                        ("open_bit", "0"),
                        ("door_hinge_bit", hinge),
                        ("upper_block_bit", "0"),
                    ]),
                    None,
                )
                .0;
                assert_eq!(closed.layer, BlockRenderLayer::Cutout);
                assert_eq!(
                    box_bounds(&closed),
                    vec![(expected_min, expected_max)],
                    "closed direction={direction} hinge={hinge}"
                );
            }
        }
        for (direction, hinge, expected_min, expected_max) in [
            ("0", "0", [13, 0, 0], [16, 16, 16]),
            ("0", "1", [0, 0, 0], [3, 16, 16]),
            ("1", "0", [0, 0, 13], [16, 16, 16]),
            ("1", "1", [0, 0, 0], [16, 16, 3]),
            ("2", "0", [0, 0, 0], [3, 16, 16]),
            ("2", "1", [13, 0, 0], [16, 16, 16]),
            ("3", "0", [0, 0, 0], [16, 16, 3]),
            ("3", "1", [0, 0, 13], [16, 16, 16]),
        ] {
            let opened = resolve_block_info(
                "minecraft:wooden_door",
                &state_map(&[
                    ("direction", direction),
                    ("open_bit", "1"),
                    ("door_hinge_bit", hinge),
                    ("upper_block_bit", "0"),
                ]),
                None,
            )
            .0;
            assert_eq!(
                box_bounds(&opened),
                vec![(expected_min, expected_max)],
                "open direction={direction} hinge={hinge}"
            );
        }

        let trapdoor_closed = resolve_block_info(
            "minecraft:trapdoor",
            &state_map(&[
                ("direction", "0"),
                ("open_bit", "0"),
                ("upside_down_bit", "0"),
            ]),
            None,
        )
        .0;
        assert_eq!(trapdoor_closed.layer, BlockRenderLayer::Cutout);
        assert_eq!(box_bounds(&trapdoor_closed), vec![([0, 0, 0], [16, 3, 16])]);
        let trapdoor_top = resolve_block_info(
            "minecraft:trapdoor",
            &state_map(&[
                ("direction", "0"),
                ("open_bit", "0"),
                ("upside_down_bit", "1"),
            ]),
            None,
        )
        .0;
        assert_eq!(box_bounds(&trapdoor_top), vec![([0, 13, 0], [16, 16, 16])]);
        let trapdoor_open = resolve_block_info(
            "minecraft:trapdoor",
            &state_map(&[
                ("direction", "0"),
                ("open_bit", "1"),
                ("upside_down_bit", "0"),
            ]),
            None,
        )
        .0;
        assert_eq!(box_bounds(&trapdoor_open), vec![([0, 0, 13], [16, 16, 16])]);
    }

    fn shape_uv_crop(info: &BlockRenderInfo) -> Option<(u8, u8)> {
        match info.shape {
            BlockShape::Boxes(model) => model.uv_crop(),
            _ => None,
        }
    }

    #[test]
    fn torch_shapes_follow_facing_direction_and_cutout_layer() {
        for state in [
            None,
            Some(("torch_facing_direction", "top")),
            Some(("torch_facing_direction", "unknown")),
        ] {
            let states = state.map(|(key, value)| state_map(&[(key, value)]));
            let info = resolve_block_info(
                "minecraft:torch",
                states.as_ref().unwrap_or(&BTreeMap::new()),
                None,
            )
            .0;
            assert_eq!(info.layer, BlockRenderLayer::Cutout);
            assert_eq!(shape_uv_crop(&info), Some((8, 7)));
            assert_eq!(box_bounds(&info), vec![([7, 0, 7], [9, 10, 9])]);
        }
        for (direction, expected) in [
            (
                "north",
                vec![
                    ([7, 0, 13], [9, 4, 16]),
                    ([7, 4, 11], [9, 7, 14]),
                    ([7, 7, 9], [9, 10, 12]),
                ],
            ),
            (
                "south",
                vec![
                    ([7, 0, 0], [9, 4, 3]),
                    ([7, 4, 2], [9, 7, 5]),
                    ([7, 7, 4], [9, 10, 7]),
                ],
            ),
            (
                "east",
                vec![
                    ([0, 0, 7], [3, 4, 9]),
                    ([2, 4, 7], [5, 7, 9]),
                    ([4, 7, 7], [7, 10, 9]),
                ],
            ),
            (
                "west",
                vec![
                    ([13, 0, 7], [16, 4, 9]),
                    ([11, 4, 7], [14, 7, 9]),
                    ([9, 7, 7], [12, 10, 9]),
                ],
            ),
        ] {
            let info = resolve_block_info(
                "minecraft:redstone_torch",
                &state_map(&[("torch_facing_direction", direction)]),
                None,
            )
            .0;
            assert_eq!(info.layer, BlockRenderLayer::Cutout, "{direction}");
            assert_eq!(shape_uv_crop(&info), Some((8, 7)), "{direction}");
            assert_eq!(box_bounds(&info), expected, "{direction}");
        }
        let prefixed = resolve_block_info(
            "minecraft:soul_torch",
            &state_map(&[("minecraft:torch_facing_direction", "west")]),
            None,
        )
        .0;
        assert_eq!(prefixed.layer, BlockRenderLayer::Cutout);
        assert_eq!(box_bounds(&prefixed).len(), 3);
        for name in [
            "minecraft:soul_torch",
            "minecraft:unlit_redstone_torch",
            "minecraft:underwater_torch",
            "minecraft:colored_torch_blue",
        ] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.layer, BlockRenderLayer::Cutout, "{name}");
            assert_eq!(box_bounds(&info), vec![([7, 0, 7], [9, 10, 9])], "{name}");
        }
    }

    #[test]
    fn button_shapes_follow_facing_and_pressed_state() {
        for (facing, unpressed, pressed) in [
            ("0", ([5, 14, 5], [11, 16, 11]), ([5, 15, 5], [11, 16, 11])),
            ("1", ([5, 0, 5], [11, 2, 11]), ([5, 0, 5], [11, 1, 11])),
            ("2", ([5, 5, 14], [11, 11, 16]), ([5, 5, 15], [11, 11, 16])),
            ("3", ([5, 5, 0], [11, 11, 2]), ([5, 5, 0], [11, 11, 1])),
            ("4", ([14, 5, 5], [16, 11, 11]), ([15, 5, 5], [16, 11, 11])),
            ("5", ([0, 5, 5], [2, 11, 11]), ([0, 5, 5], [1, 11, 11])),
        ] {
            let info = resolve_block_info(
                "minecraft:stone_button",
                &state_map(&[("facing_direction", facing), ("button_pressed_bit", "0")]),
                None,
            )
            .0;
            assert_eq!(info.layer, BlockRenderLayer::Opaque);
            assert_eq!(box_bounds(&info), vec![unpressed], "facing {facing}");

            let pressed_info = resolve_block_info(
                "minecraft:spruce_button",
                &state_map(&[
                    ("minecraft:facing_direction", facing),
                    ("minecraft:button_pressed_bit", "true"),
                ]),
                None,
            )
            .0;
            assert_eq!(pressed_info.layer, BlockRenderLayer::Opaque);
            assert_eq!(
                box_bounds(&pressed_info),
                vec![pressed],
                "pressed facing {facing}"
            );
        }
    }

    #[test]
    fn lever_shapes_follow_direction_and_open_state() {
        for (direction, closed, open) in [
            (
                "up_east_west",
                vec![([5, 0, 5], [11, 2, 11]), ([4, 2, 7], [8, 8, 9])],
                vec![([5, 0, 5], [11, 2, 11]), ([8, 2, 7], [12, 8, 9])],
            ),
            (
                "up_north_south",
                vec![([5, 0, 5], [11, 2, 11]), ([7, 2, 4], [9, 8, 8])],
                vec![([5, 0, 5], [11, 2, 11]), ([7, 2, 8], [9, 8, 12])],
            ),
            (
                "down_east_west",
                vec![([5, 14, 5], [11, 16, 11]), ([4, 8, 7], [8, 14, 9])],
                vec![([5, 14, 5], [11, 16, 11]), ([8, 8, 7], [12, 14, 9])],
            ),
            (
                "down_north_south",
                vec![([5, 14, 5], [11, 16, 11]), ([7, 8, 4], [9, 14, 8])],
                vec![([5, 14, 5], [11, 16, 11]), ([7, 8, 8], [9, 14, 12])],
            ),
            (
                "north",
                vec![([5, 5, 14], [11, 11, 16]), ([7, 8, 8], [9, 10, 14])],
                vec![([5, 5, 14], [11, 11, 16]), ([7, 4, 8], [9, 6, 14])],
            ),
            (
                "south",
                vec![([5, 5, 0], [11, 11, 2]), ([7, 8, 2], [9, 10, 8])],
                vec![([5, 5, 0], [11, 11, 2]), ([7, 4, 2], [9, 6, 8])],
            ),
            (
                "east",
                vec![([0, 5, 5], [2, 11, 11]), ([2, 8, 7], [8, 10, 9])],
                vec![([0, 5, 5], [2, 11, 11]), ([2, 4, 7], [8, 6, 9])],
            ),
            (
                "west",
                vec![([14, 5, 5], [16, 11, 11]), ([8, 8, 7], [14, 10, 9])],
                vec![([14, 5, 5], [16, 11, 11]), ([8, 4, 7], [14, 6, 9])],
            ),
        ] {
            for (open_bit, expected) in [("0", &closed), ("1", &open)] {
                let info = resolve_block_info(
                    "minecraft:lever",
                    &state_map(&[("lever_direction", direction), ("open_bit", open_bit)]),
                    None,
                )
                .0;
                assert_eq!(info.layer, BlockRenderLayer::Cutout);
                assert_eq!(
                    shape_uv_crop(&info),
                    Some((8, 7)),
                    "{direction} open={open_bit}"
                );
                assert_eq!(box_bounds(&info), *expected, "{direction} open={open_bit}");
            }
        }
        let default = resolve_block_info("minecraft:lever", &BTreeMap::new(), None).0;
        assert_eq!(box_bounds(&default).len(), 2);
    }

    #[test]
    fn ladder_shapes_follow_facing_direction_and_cutout_layer() {
        for (facing, expected) in [
            ("0", ([0, 0, 13], [16, 16, 16])),
            ("1", ([0, 0, 0], [16, 16, 3])),
            ("2", ([0, 0, 13], [16, 16, 16])),
            ("3", ([0, 0, 0], [16, 16, 3])),
            ("4", ([13, 0, 0], [16, 16, 16])),
            ("5", ([0, 0, 0], [3, 16, 16])),
        ] {
            let info = resolve_block_info(
                "minecraft:ladder",
                &state_map(&[("facing_direction", facing)]),
                None,
            )
            .0;
            assert_eq!(info.layer, BlockRenderLayer::Cutout);
            assert_eq!(box_bounds(&info), vec![expected], "facing {facing}");
        }
        let default = resolve_block_info("minecraft:ladder", &BTreeMap::new(), None).0;
        assert_eq!(box_bounds(&default), vec![([0, 0, 13], [16, 16, 16])]);
    }

    #[test]
    fn fence_gate_shapes_follow_direction_open_and_in_wall_state() {
        let spans_x = vec![
            ([0, 0, 6], [2, 16, 10]),
            ([14, 0, 6], [16, 16, 10]),
            ([2, 5, 7], [14, 7, 9]),
            ([2, 9, 7], [14, 11, 9]),
        ];
        let spans_z = vec![
            ([6, 0, 0], [10, 16, 2]),
            ([6, 0, 14], [10, 16, 16]),
            ([7, 5, 2], [9, 7, 14]),
            ([7, 9, 2], [9, 11, 14]),
        ];
        for direction in ["0", "1", "2", "3"] {
            let closed = resolve_block_info(
                "minecraft:oak_fence_gate",
                &state_map(&[
                    ("direction", direction),
                    ("open_bit", "0"),
                    ("in_wall_bit", "0"),
                ]),
                None,
            )
            .0;
            assert_eq!(closed.layer, BlockRenderLayer::Opaque);
            let expected_closed = if direction == "0" || direction == "2" {
                &spans_x
            } else {
                &spans_z
            };
            assert_eq!(box_bounds(&closed), *expected_closed, "closed {direction}");

            let opened = resolve_block_info(
                "minecraft:spruce_fence_gate",
                &state_map(&[
                    ("direction", direction),
                    ("open_bit", "1"),
                    ("in_wall_bit", "0"),
                ]),
                None,
            )
            .0;
            let expected_open = if direction == "0" || direction == "2" {
                &spans_z
            } else {
                &spans_x
            };
            assert_eq!(box_bounds(&opened), *expected_open, "open {direction}");
        }
        let in_wall = resolve_block_info(
            "minecraft:fence_gate",
            &state_map(&[("direction", "0"), ("open_bit", "0"), ("in_wall_bit", "1")]),
            None,
        )
        .0;
        assert_eq!(
            box_bounds(&in_wall),
            vec![
                ([0, 0, 6], [2, 13, 10]),
                ([14, 0, 6], [16, 13, 10]),
                ([2, 2, 7], [14, 4, 9]),
                ([2, 6, 7], [14, 8, 9]),
            ]
        );
    }

    #[test]
    fn wall_shapes_follow_post_and_connection_states() {
        let empty = resolve_block_info(
            "minecraft:cobblestone_wall",
            &state_map(&[
                ("wall_post_bit", "0"),
                ("wall_connection_type_north", "none"),
                ("wall_connection_type_south", "none"),
                ("wall_connection_type_east", "none"),
                ("wall_connection_type_west", "none"),
            ]),
            None,
        )
        .0;
        assert!(matches!(empty.shape, BlockShape::Boxes(_)));
        assert!(box_bounds(&empty).is_empty());
        assert_eq!(empty.layer, BlockRenderLayer::Opaque);

        let post_only = resolve_block_info(
            "minecraft:blackstone_wall",
            &state_map(&[
                ("wall_post_bit", "1"),
                ("wall_connection_type_north", "none"),
                ("wall_connection_type_south", "none"),
                ("wall_connection_type_east", "none"),
                ("wall_connection_type_west", "none"),
            ]),
            None,
        )
        .0;
        assert_eq!(post_only.layer, BlockRenderLayer::Opaque);
        assert_eq!(box_bounds(&post_only), vec![([4, 0, 4], [12, 16, 12])]);

        let mixed = resolve_block_info(
            "minecraft:cobblestone_wall",
            &state_map(&[
                ("wall_post_bit", "0"),
                ("wall_connection_type_north", "short"),
                ("wall_connection_type_south", "tall"),
                ("wall_connection_type_east", "none"),
                ("wall_connection_type_west", "short"),
            ]),
            None,
        )
        .0;
        assert_eq!(
            box_bounds(&mixed),
            vec![
                ([5, 0, 0], [11, 14, 8]),
                ([5, 0, 8], [11, 16, 16]),
                ([0, 0, 5], [8, 14, 11]),
            ]
        );

        let all_arms = resolve_block_info(
            "minecraft:stone_brick_wall",
            &state_map(&[
                ("wall_post_bit", "1"),
                ("wall_connection_type_north", "tall"),
                ("wall_connection_type_south", "short"),
                ("wall_connection_type_east", "short"),
                ("wall_connection_type_west", "tall"),
            ]),
            None,
        )
        .0;
        assert_eq!(
            box_bounds(&all_arms),
            vec![
                ([4, 0, 4], [12, 16, 12]),
                ([5, 0, 0], [11, 16, 8]),
                ([5, 0, 8], [11, 14, 16]),
                ([0, 0, 5], [8, 16, 11]),
                ([8, 0, 5], [16, 14, 11]),
            ]
        );
    }

    #[test]
    fn fences_and_panes_use_connected_shapes_and_layers() {
        for name in [
            "minecraft:oak_fence",
            "minecraft:nether_brick_fence",
            "minecraft:pale_oak_fence",
        ] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.layer, BlockRenderLayer::Opaque, "{name}");
            assert_eq!(info.shape, BlockShape::Fence, "{name}");
        }
        for name in [
            "minecraft:glass_pane",
            "minecraft:white_stained_glass_pane",
            "minecraft:hard_glass_pane",
            "minecraft:hard_white_stained_glass_pane",
        ] {
            let info = resolve_block_info(name, &BTreeMap::new(), None).0;
            assert_eq!(info.layer, BlockRenderLayer::Translucent, "{name}");
            assert_eq!(info.shape, BlockShape::Pane, "{name}");
        }
        let bars = resolve_block_info("minecraft:iron_bars", &BTreeMap::new(), None).0;
        assert_eq!(bars.layer, BlockRenderLayer::Cutout);
        assert_eq!(bars.shape, BlockShape::Pane);
        // Fence gates stay box models; only rail fences use neighbor-aware arms.
        let gate = resolve_block_info("minecraft:oak_fence_gate", &BTreeMap::new(), None).0;
        assert!(matches!(gate.shape, BlockShape::Boxes(_)));
        assert_ne!(gate.shape, BlockShape::Fence);
    }

    #[test]
    fn fence_and_pane_names_map_to_legacy_texture_aliases() {
        for (name, short, expected_key, expected_variant) in [
            ("minecraft:oak_fence", "oak_fence", "fence", 0),
            ("minecraft:spruce_fence", "spruce_fence", "fence", 1),
            (
                "minecraft:white_stained_glass_pane",
                "white_stained_glass_pane",
                "stained_glass_pane",
                0,
            ),
            (
                "minecraft:yellow_stained_glass_pane",
                "yellow_stained_glass_pane",
                "stained_glass_pane",
                4,
            ),
            (
                "minecraft:hard_glass_pane",
                "hard_glass_pane",
                "glass_pane",
                0,
            ),
            (
                "minecraft:hard_white_stained_glass_pane",
                "hard_white_stained_glass_pane",
                "white_stained_glass_pane",
                0,
            ),
        ] {
            let candidates = candidate_blocks(name, short, 0);
            assert!(
                candidates
                    .iter()
                    .any(|(key, variant)| key == expected_key && *variant == expected_variant),
                "{name} candidates {candidates:?} missing {expected_key}:{expected_variant}"
            );
        }
    }

    #[test]
    fn fixture_blocks_map_to_legacy_texture_aliases() {
        for (name, short, expected_key, expected_variant) in [
            ("minecraft:oak_button", "oak_button", "wooden_button", 0),
            (
                "minecraft:oak_fence_gate",
                "oak_fence_gate",
                "fence_gate",
                0,
            ),
        ] {
            let candidates = candidate_blocks(name, short, 0);
            assert!(
                candidates
                    .iter()
                    .any(|(key, variant)| key == expected_key && *variant == expected_variant),
                "{name} candidates {candidates:?} missing {expected_key}:{expected_variant}"
            );
        }
    }

    #[test]
    #[ignore = "requires local Bedrock game data (set BOL_GAME_DATA_DIR or install game files)"]
    fn local_game_data_resolves_fixture_box_tiles() {
        let dir = bol_assets::discover_game_data_dir().expect("local Bedrock game data directory");
        let assets = GameTerrainAssets::load(&dir).expect("load local Bedrock game data");
        let missing = assets.atlas.missing_tile_index();
        let mut fixture_blocks = std::collections::BTreeSet::new();
        let mut total_states = 0usize;
        let mut resolved = 0usize;
        let mut unresolved = Vec::new();
        for entry in vanilla_palette().entries() {
            let short = entry.name;
            let is_fixture = is_torch_block(short)
                || short.ends_with("_button")
                || short == "lever"
                || short == "ladder"
                || short == "fence_gate"
                || short.ends_with("_fence_gate")
                || short.ends_with("_wall");
            if !is_fixture {
                continue;
            }
            fixture_blocks.insert(short);
            total_states += 1;
            let full_name = format!("minecraft:{short}");
            let states = parse_state_text(entry.states);
            let (info, from_game_data) = resolve_block_info(&full_name, &states, Some(&assets));
            let has_missing = info.face_texture_layers.contains(&missing);
            let is_boxes = matches!(info.shape, BlockShape::Boxes(_));
            if from_game_data && !has_missing && is_boxes {
                resolved += 1;
            } else {
                unresolved.push((
                    full_name,
                    entry.states,
                    from_game_data,
                    has_missing,
                    info.face_texture_layers,
                    is_boxes,
                ));
            }
        }
        println!(
            "fixture local tiles: blocks={} resolved_states={resolved}/{total_states} unresolved={unresolved:?}",
            fixture_blocks.len()
        );
        assert_eq!(fixture_blocks.len(), 63);
        assert!(
            unresolved.is_empty(),
            "unresolved fixture tiles: {unresolved:?}"
        );
    }

    #[test]
    #[ignore = "requires local Bedrock game data (set BOL_GAME_DATA_DIR or install game files)"]
    fn local_game_data_resolves_liquid_depth_shapes_and_tiles() {
        let dir = bol_assets::discover_game_data_dir().expect("local Bedrock game data directory");
        let assets = GameTerrainAssets::load(&dir).expect("load local Bedrock game data");
        let missing = assets.atlas.missing_tile_index();
        let mut total = 0usize;
        let mut unresolved = Vec::new();
        for entry in vanilla_palette().entries() {
            let short = entry.name;
            if !matches!(short, "water" | "flowing_water" | "lava" | "flowing_lava") {
                continue;
            }
            total += 1;
            let full_name = format!("minecraft:{short}");
            let states = parse_state_text(entry.states);
            let (info, from_game_data) = resolve_block_info(&full_name, &states, Some(&assets));
            let has_missing = info.face_texture_layers.contains(&missing);
            let depth = state_u8_any(&states, "liquid_depth").unwrap_or(0);
            let height = if depth & 0x08 != 0 {
                16
            } else {
                16u8.saturating_sub((depth & 0x07).saturating_mul(2))
            };
            let ok = from_game_data
                && !has_missing
                && box_bounds(&info) == vec![([0, 0, 0], [16, height, 16])];
            if !ok {
                unresolved.push((
                    full_name,
                    entry.states,
                    from_game_data,
                    has_missing,
                    info.face_texture_layers,
                    box_bounds(&info),
                ));
            }
        }
        println!(
            "liquid local tiles: resolved={}/{total} unresolved={unresolved:?}",
            total
        );
        assert_eq!(total, 64);
        assert!(
            unresolved.is_empty(),
            "unresolved liquid tiles: {unresolved:?}"
        );
    }

    #[test]
    #[ignore = "requires local Bedrock game data (set BOL_GAME_DATA_DIR or install game files)"]
    fn local_game_data_resolves_connected_fence_and_pane_tiles() {
        let dir = bol_assets::discover_game_data_dir().expect("local Bedrock game data directory");
        let assets = GameTerrainAssets::load(&dir).expect("load local Bedrock game data");
        let missing = assets.atlas.missing_tile_index();
        let mut blocks = std::collections::BTreeSet::new();
        let mut unresolved = Vec::new();
        for entry in vanilla_palette().entries() {
            let short = entry.name;
            let is_connected = short == "fence"
                || short.ends_with("_fence")
                || short == "iron_bars"
                || short.ends_with("_pane");
            if !is_connected {
                continue;
            }
            blocks.insert(short);
            let full_name = format!("minecraft:{short}");
            let states = parse_state_text(entry.states);
            let (info, from_game_data) = resolve_block_info(&full_name, &states, Some(&assets));
            let expected_shape = if short == "iron_bars" || short.ends_with("_pane") {
                BlockShape::Pane
            } else {
                BlockShape::Fence
            };
            let has_missing = info.face_texture_layers.contains(&missing);
            if !from_game_data || has_missing || info.shape != expected_shape {
                unresolved.push((
                    full_name,
                    entry.states,
                    from_game_data,
                    has_missing,
                    info.face_texture_layers,
                    info.shape,
                ));
            }
        }
        println!(
            "connected fences/panes local tiles: blocks={} unresolved={unresolved:?}",
            blocks.len()
        );
        assert_eq!(blocks.len(), 48);
        assert!(
            unresolved.is_empty(),
            "unresolved connected fence/pane tiles: {unresolved:?}"
        );
    }

    #[test]
    #[ignore = "requires local Bedrock game data (set BOL_GAME_DATA_DIR or install game files)"]
    fn local_game_data_resolves_non_cube_shape_tiles() {
        let dir = bol_assets::discover_game_data_dir().expect("local Bedrock game data directory");
        let assets = GameTerrainAssets::load(&dir).expect("load local Bedrock game data");
        let missing = assets.atlas.missing_tile_index();
        let cases: Vec<(&str, BTreeMap<String, Tag>)> = vec![
            (
                "minecraft:oak_slab",
                state_map(&[("minecraft:vertical_half", "bottom")]),
            ),
            (
                "minecraft:smooth_stone_slab",
                state_map(&[("minecraft:vertical_half", "top")]),
            ),
            (
                "minecraft:oak_stairs",
                state_map(&[("weirdo_direction", "0"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:spruce_stairs",
                state_map(&[("weirdo_direction", "1"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:stone_stairs",
                state_map(&[("weirdo_direction", "2"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:brick_stairs",
                state_map(&[("weirdo_direction", "1"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:sandstone_stairs",
                state_map(&[("weirdo_direction", "3"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:granite_stairs",
                state_map(&[("weirdo_direction", "0"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:cobblestone_stairs",
                state_map(&[("weirdo_direction", "0"), ("upside_down_bit", "0")]),
            ),
            (
                "minecraft:stone_brick_stairs",
                state_map(&[("weirdo_direction", "0"), ("upside_down_bit", "0")]),
            ),
            ("minecraft:white_carpet", BTreeMap::new()),
            ("minecraft:black_carpet", BTreeMap::new()),
            ("minecraft:red_carpet", BTreeMap::new()),
            ("minecraft:snow_layer", state_map(&[("height", "3")])),
            ("minecraft:poppy", BTreeMap::new()),
            ("minecraft:blue_orchid", BTreeMap::new()),
            ("minecraft:allium", BTreeMap::new()),
            ("minecraft:azure_bluet", BTreeMap::new()),
            ("minecraft:red_tulip", BTreeMap::new()),
            ("minecraft:orange_tulip", BTreeMap::new()),
            ("minecraft:white_tulip", BTreeMap::new()),
            ("minecraft:pink_tulip", BTreeMap::new()),
            ("minecraft:oxeye_daisy", BTreeMap::new()),
            ("minecraft:cornflower", BTreeMap::new()),
            ("minecraft:lily_of_the_valley", BTreeMap::new()),
            ("minecraft:dandelion", BTreeMap::new()),
            ("minecraft:short_grass", BTreeMap::new()),
            ("minecraft:fern", BTreeMap::new()),
            ("minecraft:sugar_cane", BTreeMap::new()),
            ("minecraft:oak_sapling", BTreeMap::new()),
            ("minecraft:spruce_sapling", BTreeMap::new()),
            ("minecraft:brown_mushroom", BTreeMap::new()),
            ("minecraft:red_mushroom", BTreeMap::new()),
            ("minecraft:dead_bush", BTreeMap::new()),
            (
                "minecraft:wooden_door",
                state_map(&[
                    ("direction", "0"),
                    ("open_bit", "0"),
                    ("door_hinge_bit", "0"),
                    ("upper_block_bit", "0"),
                ]),
            ),
            (
                "minecraft:spruce_door",
                state_map(&[
                    ("direction", "1"),
                    ("open_bit", "0"),
                    ("door_hinge_bit", "0"),
                    ("upper_block_bit", "0"),
                ]),
            ),
            (
                "minecraft:iron_door",
                state_map(&[
                    ("direction", "0"),
                    ("open_bit", "0"),
                    ("door_hinge_bit", "0"),
                    ("upper_block_bit", "0"),
                ]),
            ),
            (
                "minecraft:trapdoor",
                state_map(&[
                    ("direction", "0"),
                    ("open_bit", "0"),
                    ("upside_down_bit", "0"),
                ]),
            ),
            (
                "minecraft:spruce_trapdoor",
                state_map(&[
                    ("direction", "0"),
                    ("open_bit", "1"),
                    ("upside_down_bit", "0"),
                ]),
            ),
            (
                "minecraft:iron_trapdoor",
                state_map(&[
                    ("direction", "0"),
                    ("open_bit", "0"),
                    ("upside_down_bit", "1"),
                ]),
            ),
        ];
        let mut resolved = 0usize;
        let mut unresolved = Vec::new();
        for (name, states) in &cases {
            let (info, from_game_data) = resolve_block_info(name, states, Some(&assets));
            let has_missing = info.face_texture_layers.contains(&missing);
            if from_game_data && !has_missing {
                resolved += 1;
            } else {
                unresolved.push((*name, info.face_texture_layers));
            }
        }
        println!(
            "non-cube local tiles: resolved {resolved}/{} unresolved={unresolved:?}",
            cases.len()
        );
        assert_eq!(
            unresolved.len(),
            0,
            "unresolved non-cube tiles: {unresolved:?}"
        );
    }

    #[test]
    fn non_cube_names_map_to_legacy_texture_aliases() {
        for (name, short, expected_key, expected_variant) in [
            ("minecraft:oak_slab", "oak_slab", "wooden_slab", 0),
            ("minecraft:spruce_slab", "spruce_slab", "wooden_slab", 1),
            ("minecraft:white_carpet", "white_carpet", "carpet", 0),
            ("minecraft:black_carpet", "black_carpet", "carpet", 15),
            ("minecraft:short_grass", "short_grass", "tallgrass", 0),
            ("minecraft:fern", "fern", "tallgrass", 2),
            ("minecraft:poppy", "poppy", "red_flower", 0),
            ("minecraft:white_tulip", "white_tulip", "red_flower", 6),
            ("minecraft:oak_sapling", "oak_sapling", "sapling", 0),
            ("minecraft:spruce_sapling", "spruce_sapling", "sapling", 1),
            (
                "minecraft:stone_brick_stairs",
                "stone_brick_stairs",
                "stonebrick",
                0,
            ),
            (
                "minecraft:smooth_stone_slab",
                "smooth_stone_slab",
                "stone_slab",
                0,
            ),
        ] {
            let candidates = candidate_blocks(name, short, 0);
            assert!(
                candidates
                    .iter()
                    .any(|(key, variant)| key == expected_key && *variant == expected_variant),
                "{name} candidates {candidates:?} missing {expected_key}:{expected_variant}"
            );
        }
    }
}
