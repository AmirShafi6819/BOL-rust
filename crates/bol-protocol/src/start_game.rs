//! Complete Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) `StartGame`
//! (`0x0B`, S->C) packet codec.
//!
//! Field layout is pinned to `pmmp/BedrockProtocol` tag
//! `35.0.3+bedrock-1.21.50` (commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c`):
//! `src/StartGamePacket.php`, `src/types/LevelSettings.php`,
//! `src/types/SpawnSettings.php`, `src/types/Experiments.php`,
//! `src/types/PlayerMovementSettings.php`, `src/types/NetworkPermissions.php`,
//! `src/types/EducationUriResource.php`, `src/serializer/PacketSerializer.php`,
//! and `src/serializer/NetworkNbtSerializer.php` (`EV-049`).

use crate::input::{START_GAME_ID, StartGamePrefix};
use crate::post_login::{read_mc_uuid, write_mc_uuid};
use crate::world_events::{ensure_eof, read_finite_f32_le};
use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};
use bol_nbt::{NbtEncoding, Tag, read_named_root, write_named_root};
use std::collections::BTreeMap;

/// Maximum UTF-8 byte length of a protocol string in `StartGame`.
const MAX_STRING_BYTES: usize = 65_535;
/// Maximum number of block palette entries accepted.
const MAX_BLOCK_PALETTE_ENTRIES: usize = 65_536;
/// Maximum number of item table entries accepted.
const MAX_ITEM_TABLE_ENTRIES: usize = 65_536;
/// Maximum number of game rules accepted.
const MAX_GAME_RULES: usize = 4_096;
/// Maximum number of experiment entries accepted.
const MAX_EXPERIMENTS: usize = 1_024;

/// `SpawnSettings` biome type (`src/types/SpawnSettings.php`).
pub mod spawn_biome_type {
    /// Default biome (`0`).
    pub const DEFAULT: u16 = 0;
    /// User-defined biome (`1`).
    pub const USER_DEFINED: u16 = 1;
}

/// `GeneratorType` constants (`src/types/GeneratorType.php`).
pub mod generator_type {
    /// Finite overworld (`0`).
    pub const FINITE_OVERWORLD: i32 = 0;
    /// Infinite overworld (`1`).
    pub const OVERWORLD: i32 = 1;
    /// Flat (`2`).
    pub const FLAT: i32 = 2;
    /// Nether (`3`).
    pub const NETHER: i32 = 3;
    /// The End (`4`).
    pub const THE_END: i32 = 4;
}

/// `GameMode` constants (`src/types/GameMode.php`).
pub mod game_mode {
    /// Survival (`0`).
    pub const SURVIVAL: i32 = 0;
    /// Creative (`1`).
    pub const CREATIVE: i32 = 1;
    /// Adventure (`2`).
    pub const ADVENTURE: i32 = 2;
    /// Survival viewer (`3`).
    pub const SURVIVAL_VIEWER: i32 = 3;
    /// Creative viewer (`4`).
    pub const CREATIVE_VIEWER: i32 = 4;
    /// Default (`5`).
    pub const DEFAULT: i32 = 5;
}

/// `EditorWorldType` constants (`src/types/EditorWorldType.php`).
pub mod editor_world_type {
    /// Non-editor world (`0`).
    pub const NON_EDITOR: i32 = 0;
    /// Editor project (`1`).
    pub const PROJECT: i32 = 1;
    /// Editor test level (`2`).
    pub const TEST_LEVEL: i32 = 2;
}

/// `EducationEditionOffer` constants (`src/types/EducationEditionOffer.php`).
pub mod education_edition_offer {
    /// No education offer (`0`).
    pub const NONE: i32 = 0;
    /// Everywhere except China (`1`).
    pub const EVERYWHERE_EXCEPT_CHINA: i32 = 1;
    /// China (`2`).
    pub const CHINA: i32 = 2;
}

/// `PlayerPermissions` constants (`src/types/PlayerPermissions.php`).
pub mod player_permissions {
    /// Visitor (`0`).
    pub const VISITOR: i32 = 0;
    /// Member (`1`).
    pub const MEMBER: i32 = 1;
    /// Operator (`2`).
    pub const OPERATOR: i32 = 2;
    /// Custom (`3`).
    pub const CUSTOM: i32 = 3;
}

/// `ChatRestrictionLevel` constants (`src/types/ChatRestrictionLevel.php`).
pub mod chat_restriction_level {
    /// No restriction (`0`).
    pub const NONE: u8 = 0;
    /// Dropped (`1`).
    pub const DROPPED: u8 = 1;
    /// Disabled (`2`).
    pub const DISABLED: u8 = 2;
}

/// `ServerAuthMovementMode` values (`src/types/ServerAuthMovementMode.php`).
pub mod server_auth_movement_mode {
    /// Legacy client-authoritative v1 (`0`).
    pub const LEGACY_CLIENT_AUTHORITATIVE_V1: i32 = 0;
    /// Server-authoritative v2 (`1`).
    pub const SERVER_AUTHORITATIVE_V2: i32 = 1;
    /// Server-authoritative v3 (`2`).
    pub const SERVER_AUTHORITATIVE_V3: i32 = 2;
}

/// `GameRuleType` type discriminators (`src/types/GameRuleType.php`).
pub mod game_rule_type {
    /// Boolean game rule (`1`).
    pub const BOOL: u32 = 1;
    /// Integer game rule (`2`).
    pub const INT: u32 = 2;
    /// Float game rule (`3`).
    pub const FLOAT: u32 = 3;
}

/// `SpawnSettings` embedded in [`LevelSettings`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnSettings {
    /// Biome type (`u16 LE`; see [`spawn_biome_type`]).
    pub biome_type: u16,
    /// Biome name.
    pub biome_name: String,
    /// Dimension ID (`VarInt32`).
    pub dimension: i32,
}

/// Single experiment toggle entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Experiment {
    /// Experiment name.
    pub name: String,
    /// Whether the experiment is enabled.
    pub enabled: bool,
}

/// `Experiments` block inside [`LevelSettings`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Experiments {
    /// Experiment entries.
    pub experiments: Vec<Experiment>,
    /// Whether the world previously used experiments.
    pub has_previously_used_experiments: bool,
}

/// Value of a game rule (`Bool`/`Int`/`Float`).
#[derive(Debug, Clone, PartialEq)]
pub enum GameRuleValue {
    /// Boolean rule (`type = 1`, one bool byte).
    Bool(bool),
    /// Integer rule (`type = 2`, `UnsignedVarInt`).
    Int(u32),
    /// Float rule (`type = 3`, `f32 LE`).
    Float(f32),
}

/// Single game rule entry inside [`LevelSettings`].
#[derive(Debug, Clone, PartialEq)]
pub struct GameRule {
    /// Rule name.
    pub name: String,
    /// Whether players may modify this rule.
    pub is_player_modifiable: bool,
    /// Rule value and type.
    pub value: GameRuleValue,
}

/// `EducationUriResource` block inside [`LevelSettings`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EducationUriResource {
    /// Button label.
    pub button_name: String,
    /// Link URI.
    pub link_uri: String,
}

/// Complete `LevelSettings` block of `StartGame` (`0x0B`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LevelSettings {
    /// World seed (`i64 LE`).
    pub seed: i64,
    /// Spawn settings.
    pub spawn_settings: SpawnSettings,
    /// World generator type (`VarInt32`; see [`generator_type`]).
    pub generator: i32,
    /// World game mode (`VarInt32`; see [`game_mode`]).
    pub world_game_mode: i32,
    /// Hardcore flag.
    pub hardcore: bool,
    /// Difficulty (`VarInt32`).
    pub difficulty: i32,
    /// Spawn block position (`[x, y, z]`; `x`/`z` are `VarInt32`, `y` is
    /// `UnsignedVarInt32` bit-cast back to `i32`).
    pub spawn_position: [i32; 3],
    /// Whether achievements are disabled.
    pub has_achievements_disabled: bool,
    /// Editor world type (`VarInt32`; see [`editor_world_type`]).
    pub editor_world_type: i32,
    /// Created in editor mode flag.
    pub created_in_editor_mode: bool,
    /// Exported from editor mode flag.
    pub exported_from_editor_mode: bool,
    /// World time (`VarInt32`; `-1` = unset).
    pub time: i32,
    /// Education edition offer (`VarInt32`; see [`education_edition_offer`]).
    pub edu_edition_offer: i32,
    /// Education features enabled flag.
    pub has_edu_features_enabled: bool,
    /// Education product UUID string.
    pub edu_product_uuid: String,
    /// Rain level (`f32 LE`).
    pub rain_level: f32,
    /// Lightning level (`f32 LE`).
    pub lightning_level: f32,
    /// Platform-locked content confirmed flag.
    pub has_confirmed_platform_locked_content: bool,
    /// Multiplayer game flag.
    pub is_multiplayer_game: bool,
    /// LAN broadcast flag.
    pub has_lan_broadcast: bool,
    /// Xbox Live broadcast mode (`VarInt32`).
    pub xbox_live_broadcast_mode: i32,
    /// Platform broadcast mode (`VarInt32`).
    pub platform_broadcast_mode: i32,
    /// Commands enabled flag.
    pub commands_enabled: bool,
    /// Texture packs required flag.
    pub is_texture_packs_required: bool,
    /// Game rule list.
    pub game_rules: Vec<GameRule>,
    /// Experiments block.
    pub experiments: Experiments,
    /// Bonus chest enabled flag.
    pub has_bonus_chest_enabled: bool,
    /// Start with map enabled flag.
    pub has_start_with_map_enabled: bool,
    /// Default player permission (`VarInt32`; see [`player_permissions`]).
    pub default_player_permission: i32,
    /// Server chunk tick radius (`i32 LE`).
    pub server_chunk_tick_radius: i32,
    /// Locked behavior pack flag.
    pub has_locked_behavior_pack: bool,
    /// Locked resource pack flag.
    pub has_locked_resource_pack: bool,
    /// Locked world template flag.
    pub is_from_locked_world_template: bool,
    /// MSA gamertags only flag.
    pub use_msa_gamertags_only: bool,
    /// From world template flag.
    pub is_from_world_template: bool,
    /// World template option locked flag.
    pub is_world_template_option_locked: bool,
    /// Only spawn v1 villagers flag.
    pub only_spawn_v1_villagers: bool,
    /// Disable persona flag.
    pub disable_persona: bool,
    /// Disable custom skins flag.
    pub disable_custom_skins: bool,
    /// Mute emote announcements flag.
    pub mute_emote_announcements: bool,
    /// Vanilla version string.
    pub vanilla_version: String,
    /// Limited world width (`i32 LE`).
    pub limited_world_width: i32,
    /// Limited world length (`i32 LE`).
    pub limited_world_length: i32,
    /// New Nether flag.
    pub is_new_nether: bool,
    /// Education shared URI resource.
    pub edu_shared_uri_resource: EducationUriResource,
    /// Optional experimental gameplay override (`bool` presence + `bool`).
    pub experimental_gameplay_override: Option<bool>,
    /// Chat restriction level (`u8`; see [`chat_restriction_level`]).
    pub chat_restriction_level: u8,
    /// Disable player interactions flag.
    pub disable_player_interactions: bool,
    /// Server identifier string.
    pub server_identifier: String,
    /// World identifier string.
    pub world_identifier: String,
    /// Scenario identifier string.
    pub scenario_identifier: String,
}

/// `PlayerMovementSettings` block of `StartGame` (`0x0B`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerMovementSettings {
    /// Movement mode (`VarInt32`; see [`server_auth_movement_mode`]).
    pub movement_type: i32,
    /// Rewind history size (`VarInt32`).
    pub rewind_history_size: i32,
    /// Server-authoritative block breaking flag.
    pub server_authoritative_block_breaking: bool,
}

/// Single block palette entry in `StartGame`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlockPaletteEntry {
    /// Block identifier (e.g. `minecraft:stone`).
    pub name: String,
    /// Compound map encoded as a named Network Little-Endian NBT root with an
    /// empty name (as in `StartGame` block palette entries).
    pub states: BTreeMap<String, Tag>,
}

/// Single item table entry in `StartGame`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemTypeEntry {
    /// Item string identifier.
    pub string_id: String,
    /// Numeric runtime/legacy ID (`i16 LE`).
    pub numeric_id: i16,
    /// Whether the item uses the component-based item system.
    pub component_based: bool,
}

/// `NetworkPermissions` block at the end of `StartGame`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkPermissions {
    /// Whether client sounds are disabled.
    pub disable_client_sounds: bool,
}

/// Complete protocol-766 `StartGame` (`0x0B`, S->C) packet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartGame {
    /// Persistent world-unique player actor ID (`VarInt64` ZigZag).
    pub entity_unique_id: i64,
    /// Ephemeral session runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Player game mode (`VarInt32` ZigZag).
    pub player_game_mode: i32,
    /// Initial spawn position (`Vec3f`).
    pub player_position: [f32; 3],
    /// Initial pitch (`f32 LE`).
    pub pitch: f32,
    /// Initial yaw (`f32 LE`).
    pub yaw: f32,
    /// Level settings block.
    pub level_settings: LevelSettings,
    /// Level ID string (world folder name in vanilla).
    pub level_id: String,
    /// World display name.
    pub world_name: String,
    /// Premium world template ID string.
    pub premium_world_template_id: String,
    /// Trial mode flag.
    pub is_trial: bool,
    /// Player movement settings.
    pub player_movement_settings: PlayerMovementSettings,
    /// Current server tick (`i64 LE`).
    pub current_tick: i64,
    /// Enchantment seed (`VarInt32`).
    pub enchantment_seed: i32,
    /// Block palette entries.
    pub block_palette: Vec<BlockPaletteEntry>,
    /// Item table entries.
    pub item_table: Vec<ItemTypeEntry>,
    /// Multiplayer correlation ID string.
    pub multiplayer_correlation_id: String,
    /// New inventory system flag.
    pub enable_new_inventory_system: bool,
    /// Server software version string.
    pub server_software_version: String,
    /// Player actor properties as a Network Little-Endian NBT compound.
    pub player_actor_properties: BTreeMap<String, Tag>,
    /// Block palette checksum (`i64 LE`).
    pub block_palette_checksum: i64,
    /// World template UUID (`mce::UUID` wire format).
    pub world_template_id: [u8; 16],
    /// Enable client-side chunk generation flag.
    pub enable_client_side_chunk_generation: bool,
    /// Block network IDs are hashes flag.
    pub block_network_ids_are_hashes: bool,
    /// Network permissions block.
    pub network_permissions: NetworkPermissions,
}

fn read_string(r: &mut ByteReader<'_>) -> Result<String> {
    Ok(r.read_string_var(MAX_STRING_BYTES)?.to_owned())
}

fn write_string(w: &mut ByteWriter, value: &str) -> Result<()> {
    if value.len() > MAX_STRING_BYTES {
        return Err(ProtocolError::InvalidPacketPayload(
            "StartGame string exceeds byte limit",
        ));
    }
    w.write_string_var(value);
    Ok(())
}

fn read_count(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<usize> {
    let count = usize::try_from(r.read_var_u32()?)
        .map_err(|_| ProtocolError::InvalidPacketPayload(what))?;
    if count > max {
        return Err(ProtocolError::InvalidPacketPayload(what));
    }
    Ok(count)
}

fn write_count(w: &mut ByteWriter, count: usize, max: usize, what: &'static str) -> Result<()> {
    if count > max {
        return Err(ProtocolError::InvalidPacketPayload(what));
    }
    let count = u32::try_from(count).map_err(|_| ProtocolError::InvalidPacketPayload(what))?;
    w.write_var_u32(count);
    Ok(())
}

fn read_finite(w: &mut ByteReader<'_>) -> Result<f32> {
    read_finite_f32_le(w)
}

fn decode_nbt_compound(
    r: &mut ByteReader<'_>,
    what: &'static str,
) -> Result<BTreeMap<String, Tag>> {
    let (_name, tag) = read_named_root(
        r,
        NbtEncoding::NetworkLittleEndian,
        bol_nbt::DEFAULT_MAX_DEPTH,
    )
    .map_err(|_| ProtocolError::InvalidPacketPayload(what))?;
    match tag {
        Tag::Compound(map) => Ok(map),
        _ => Err(ProtocolError::InvalidPacketPayload(what)),
    }
}

fn encode_nbt_compound(w: &mut ByteWriter, map: &BTreeMap<String, Tag>) -> Result<()> {
    write_named_root(
        w,
        "",
        &Tag::Compound(map.clone()),
        NbtEncoding::NetworkLittleEndian,
    )
    .map_err(|_| ProtocolError::InvalidPacketPayload("invalid StartGame Network NBT compound"))
}

impl StartGame {
    /// Encodes this packet including its `VarUInt32` packet header.
    ///
    /// # Errors
    /// Returns [`ProtocolError::InvalidPacketPayload`] if counts/strings exceed
    /// bounds, movement mode is unknown, or any float field is non-finite.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !self.player_position.iter().all(|v| v.is_finite())
            || !self.pitch.is_finite()
            || !self.yaw.is_finite()
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "non-finite player pose in StartGame",
            ));
        }

        let mut w = ByteWriter::new();
        PacketHeader::simple(START_GAME_ID)
            .expect("valid packet id")
            .encode(&mut w);
        w.write_var_i64(self.entity_unique_id);
        w.write_var_u64(self.entity_runtime_id);
        w.write_var_i32(self.player_game_mode);
        for v in self.player_position {
            w.write_f32_le(v);
        }
        w.write_f32_le(self.pitch);
        w.write_f32_le(self.yaw);

        self.level_settings.encode(&mut w)?;

        write_string(&mut w, &self.level_id)?;
        write_string(&mut w, &self.world_name)?;
        write_string(&mut w, &self.premium_world_template_id)?;
        w.write_bool(self.is_trial);

        if !(server_auth_movement_mode::LEGACY_CLIENT_AUTHORITATIVE_V1
            ..=server_auth_movement_mode::SERVER_AUTHORITATIVE_V3)
            .contains(&self.player_movement_settings.movement_type)
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "invalid ServerAuthMovementMode in StartGame",
            ));
        }
        w.write_var_i32(self.player_movement_settings.movement_type);
        w.write_var_i32(self.player_movement_settings.rewind_history_size);
        w.write_bool(
            self.player_movement_settings
                .server_authoritative_block_breaking,
        );

        w.write_i64_le(self.current_tick);
        w.write_var_i32(self.enchantment_seed);

        write_count(
            &mut w,
            self.block_palette.len(),
            MAX_BLOCK_PALETTE_ENTRIES,
            "too many StartGame block palette entries",
        )?;
        for entry in &self.block_palette {
            write_string(&mut w, &entry.name)?;
            encode_nbt_compound(&mut w, &entry.states)?;
        }

        write_count(
            &mut w,
            self.item_table.len(),
            MAX_ITEM_TABLE_ENTRIES,
            "too many StartGame item table entries",
        )?;
        for entry in &self.item_table {
            write_string(&mut w, &entry.string_id)?;
            w.write_i16_le(entry.numeric_id);
            w.write_bool(entry.component_based);
        }

        write_string(&mut w, &self.multiplayer_correlation_id)?;
        w.write_bool(self.enable_new_inventory_system);
        write_string(&mut w, &self.server_software_version)?;
        encode_nbt_compound(&mut w, &self.player_actor_properties)?;
        w.write_i64_le(self.block_palette_checksum);
        write_mc_uuid(&mut w, self.world_template_id);
        w.write_bool(self.enable_client_side_chunk_generation);
        w.write_bool(self.block_network_ids_are_hashes);
        w.write_bool(self.network_permissions.disable_client_sounds);
        Ok(w.into_bytes())
    }

    /// Decodes a full `StartGame` (`0x0B`) packet from one batch entry.
    ///
    /// # Errors
    /// Returns [`ProtocolError::UnexpectedPacketId`] for another packet ID or
    /// [`ProtocolError::InvalidPacketPayload`] / codec/NBT errors for malformed,
    /// truncated, oversized, or trailing payloads.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let hdr = PacketHeader::decode(&mut r)?;
        if hdr.packet_id != START_GAME_ID {
            return Err(ProtocolError::UnexpectedPacketId {
                expected: START_GAME_ID,
                actual: hdr.packet_id,
            });
        }
        let entity_unique_id = r.read_var_i64()?;
        let entity_runtime_id = r.read_var_u64()?;
        let player_game_mode = r.read_var_i32()?;
        let player_position = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        let pitch = r.read_f32_le()?;
        let yaw = r.read_f32_le()?;
        if !player_position.iter().all(|v| v.is_finite()) || !pitch.is_finite() || !yaw.is_finite()
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "non-finite player pose in StartGame",
            ));
        }

        let level_settings = LevelSettings::decode(&mut r)?;
        let level_id = read_string(&mut r)?;
        let world_name = read_string(&mut r)?;
        let premium_world_template_id = read_string(&mut r)?;
        let is_trial = r.read_bool()?;

        let movement_type = r.read_var_i32()?;
        if !(server_auth_movement_mode::LEGACY_CLIENT_AUTHORITATIVE_V1
            ..=server_auth_movement_mode::SERVER_AUTHORITATIVE_V3)
            .contains(&movement_type)
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "invalid ServerAuthMovementMode in StartGame",
            ));
        }
        let player_movement_settings = PlayerMovementSettings {
            movement_type,
            rewind_history_size: r.read_var_i32()?,
            server_authoritative_block_breaking: r.read_bool()?,
        };

        let current_tick = r.read_i64_le()?;
        let enchantment_seed = r.read_var_i32()?;

        let palette_count = read_count(
            &mut r,
            MAX_BLOCK_PALETTE_ENTRIES,
            "too many StartGame block palette entries",
        )?;
        let mut block_palette = Vec::with_capacity(palette_count.min(64));
        for _ in 0..palette_count {
            block_palette.push(BlockPaletteEntry {
                name: read_string(&mut r)?,
                states: decode_nbt_compound(
                    &mut r,
                    "StartGame block palette states must be a compound",
                )?,
            });
        }

        let item_count = read_count(
            &mut r,
            MAX_ITEM_TABLE_ENTRIES,
            "too many StartGame item table entries",
        )?;
        let mut item_table = Vec::with_capacity(item_count.min(64));
        for _ in 0..item_count {
            item_table.push(ItemTypeEntry {
                string_id: read_string(&mut r)?,
                numeric_id: r.read_i16_le()?,
                component_based: r.read_bool()?,
            });
        }

        let multiplayer_correlation_id = read_string(&mut r)?;
        let enable_new_inventory_system = r.read_bool()?;
        let server_software_version = read_string(&mut r)?;
        let player_actor_properties =
            decode_nbt_compound(&mut r, "StartGame playerActorProperties must be a compound")?;
        let block_palette_checksum = r.read_i64_le()?;
        let world_template_id = read_mc_uuid(&mut r)?;
        let enable_client_side_chunk_generation = r.read_bool()?;
        let block_network_ids_are_hashes = r.read_bool()?;
        let network_permissions = NetworkPermissions {
            disable_client_sounds: r.read_bool()?,
        };
        ensure_eof(&r)?;

        Ok(Self {
            entity_unique_id,
            entity_runtime_id,
            player_game_mode,
            player_position,
            pitch,
            yaw,
            level_settings,
            level_id,
            world_name,
            premium_world_template_id,
            is_trial,
            player_movement_settings,
            current_tick,
            enchantment_seed,
            block_palette,
            item_table,
            multiplayer_correlation_id,
            enable_new_inventory_system,
            server_software_version,
            player_actor_properties,
            block_palette_checksum,
            world_template_id,
            enable_client_side_chunk_generation,
            block_network_ids_are_hashes,
            network_permissions,
        })
    }

    /// Extracts the leading identity/spawn prefix from this packet.
    #[must_use]
    pub const fn prefix(&self) -> StartGamePrefix {
        StartGamePrefix {
            entity_unique_id: self.entity_unique_id,
            entity_runtime_id: self.entity_runtime_id,
            player_game_mode: self.player_game_mode,
            player_position: self.player_position,
            pitch: self.pitch,
            yaw: self.yaw,
        }
    }
}

impl LevelSettings {
    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if !self.rain_level.is_finite() || !self.lightning_level.is_finite() {
            return Err(ProtocolError::InvalidPacketPayload(
                "non-finite LevelSettings float in StartGame",
            ));
        }
        w.write_i64_le(self.seed);
        w.write_u16_le(self.spawn_settings.biome_type);
        write_string(w, &self.spawn_settings.biome_name)?;
        w.write_var_i32(self.spawn_settings.dimension);
        w.write_var_i32(self.generator);
        w.write_var_i32(self.world_game_mode);
        w.write_bool(self.hardcore);
        w.write_var_i32(self.difficulty);
        w.write_var_i32(self.spawn_position[0]);
        w.write_var_u32(self.spawn_position[1] as u32);
        w.write_var_i32(self.spawn_position[2]);
        w.write_bool(self.has_achievements_disabled);
        w.write_var_i32(self.editor_world_type);
        w.write_bool(self.created_in_editor_mode);
        w.write_bool(self.exported_from_editor_mode);
        w.write_var_i32(self.time);
        w.write_var_i32(self.edu_edition_offer);
        w.write_bool(self.has_edu_features_enabled);
        write_string(w, &self.edu_product_uuid)?;
        w.write_f32_le(self.rain_level);
        w.write_f32_le(self.lightning_level);
        w.write_bool(self.has_confirmed_platform_locked_content);
        w.write_bool(self.is_multiplayer_game);
        w.write_bool(self.has_lan_broadcast);
        w.write_var_i32(self.xbox_live_broadcast_mode);
        w.write_var_i32(self.platform_broadcast_mode);
        w.write_bool(self.commands_enabled);
        w.write_bool(self.is_texture_packs_required);
        write_count(
            w,
            self.game_rules.len(),
            MAX_GAME_RULES,
            "too many StartGame game rules",
        )?;
        for rule in &self.game_rules {
            write_string(w, &rule.name)?;
            w.write_bool(rule.is_player_modifiable);
            match &rule.value {
                GameRuleValue::Bool(value) => {
                    w.write_var_u32(game_rule_type::BOOL);
                    w.write_bool(*value);
                }
                GameRuleValue::Int(value) => {
                    w.write_var_u32(game_rule_type::INT);
                    w.write_var_u32(*value);
                }
                GameRuleValue::Float(value) => {
                    if !value.is_finite() {
                        return Err(ProtocolError::InvalidPacketPayload(
                            "non-finite float game rule in StartGame",
                        ));
                    }
                    w.write_var_u32(game_rule_type::FLOAT);
                    w.write_f32_le(*value);
                }
            }
        }
        if self.experiments.experiments.len() > MAX_EXPERIMENTS {
            return Err(ProtocolError::InvalidPacketPayload(
                "too many StartGame experiments",
            ));
        }
        w.write_i32_le(self.experiments.experiments.len() as i32);
        for experiment in &self.experiments.experiments {
            write_string(w, &experiment.name)?;
            w.write_bool(experiment.enabled);
        }
        w.write_bool(self.experiments.has_previously_used_experiments);
        w.write_bool(self.has_bonus_chest_enabled);
        w.write_bool(self.has_start_with_map_enabled);
        w.write_var_i32(self.default_player_permission);
        w.write_i32_le(self.server_chunk_tick_radius);
        w.write_bool(self.has_locked_behavior_pack);
        w.write_bool(self.has_locked_resource_pack);
        w.write_bool(self.is_from_locked_world_template);
        w.write_bool(self.use_msa_gamertags_only);
        w.write_bool(self.is_from_world_template);
        w.write_bool(self.is_world_template_option_locked);
        w.write_bool(self.only_spawn_v1_villagers);
        w.write_bool(self.disable_persona);
        w.write_bool(self.disable_custom_skins);
        w.write_bool(self.mute_emote_announcements);
        write_string(w, &self.vanilla_version)?;
        w.write_i32_le(self.limited_world_width);
        w.write_i32_le(self.limited_world_length);
        w.write_bool(self.is_new_nether);
        write_string(w, &self.edu_shared_uri_resource.button_name)?;
        write_string(w, &self.edu_shared_uri_resource.link_uri)?;
        match self.experimental_gameplay_override {
            Some(value) => {
                w.write_bool(true);
                w.write_bool(value);
            }
            None => w.write_bool(false),
        }
        w.write_u8(self.chat_restriction_level);
        w.write_bool(self.disable_player_interactions);
        write_string(w, &self.server_identifier)?;
        write_string(w, &self.world_identifier)?;
        write_string(w, &self.scenario_identifier)?;
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let seed = r.read_i64_le()?;
        let spawn_settings = SpawnSettings {
            biome_type: r.read_u16_le()?,
            biome_name: read_string(r)?,
            dimension: r.read_var_i32()?,
        };
        let generator = r.read_var_i32()?;
        let world_game_mode = r.read_var_i32()?;
        let hardcore = r.read_bool()?;
        let difficulty = r.read_var_i32()?;
        let spawn_x = r.read_var_i32()?;
        let spawn_y = r.read_var_u32()? as i32;
        let spawn_z = r.read_var_i32()?;
        let has_achievements_disabled = r.read_bool()?;
        let editor_world_type = r.read_var_i32()?;
        let created_in_editor_mode = r.read_bool()?;
        let exported_from_editor_mode = r.read_bool()?;
        let time = r.read_var_i32()?;
        let edu_edition_offer = r.read_var_i32()?;
        let has_edu_features_enabled = r.read_bool()?;
        let edu_product_uuid = read_string(r)?;
        let rain_level = read_finite(r)?;
        let lightning_level = read_finite(r)?;
        let has_confirmed_platform_locked_content = r.read_bool()?;
        let is_multiplayer_game = r.read_bool()?;
        let has_lan_broadcast = r.read_bool()?;
        let xbox_live_broadcast_mode = r.read_var_i32()?;
        let platform_broadcast_mode = r.read_var_i32()?;
        let commands_enabled = r.read_bool()?;
        let is_texture_packs_required = r.read_bool()?;

        let rule_count = read_count(r, MAX_GAME_RULES, "too many StartGame game rules")?;
        let mut game_rules = Vec::with_capacity(rule_count.min(64));
        for _ in 0..rule_count {
            let name = read_string(r)?;
            let is_player_modifiable = r.read_bool()?;
            let rule_type = r.read_var_u32()?;
            let value = match rule_type {
                game_rule_type::BOOL => GameRuleValue::Bool(r.read_bool()?),
                game_rule_type::INT => GameRuleValue::Int(r.read_var_u32()?),
                game_rule_type::FLOAT => GameRuleValue::Float(read_finite(r)?),
                _ => {
                    return Err(ProtocolError::InvalidPacketPayload(
                        "unknown StartGame game rule type",
                    ));
                }
            };
            game_rules.push(GameRule {
                name,
                is_player_modifiable,
                value,
            });
        }

        let experiment_count = r.read_i32_le()?;
        if experiment_count < 0
            || usize::try_from(experiment_count).unwrap_or(usize::MAX) > MAX_EXPERIMENTS
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "invalid StartGame experiment count",
            ));
        }
        let mut experiments = Vec::with_capacity((experiment_count as usize).min(16));
        for _ in 0..experiment_count {
            experiments.push(Experiment {
                name: read_string(r)?,
                enabled: r.read_bool()?,
            });
        }
        let has_previously_used_experiments = r.read_bool()?;
        let has_bonus_chest_enabled = r.read_bool()?;
        let has_start_with_map_enabled = r.read_bool()?;
        let default_player_permission = r.read_var_i32()?;
        let server_chunk_tick_radius = r.read_i32_le()?;
        let has_locked_behavior_pack = r.read_bool()?;
        let has_locked_resource_pack = r.read_bool()?;
        let is_from_locked_world_template = r.read_bool()?;
        let use_msa_gamertags_only = r.read_bool()?;
        let is_from_world_template = r.read_bool()?;
        let is_world_template_option_locked = r.read_bool()?;
        let only_spawn_v1_villagers = r.read_bool()?;
        let disable_persona = r.read_bool()?;
        let disable_custom_skins = r.read_bool()?;
        let mute_emote_announcements = r.read_bool()?;
        let vanilla_version = read_string(r)?;
        let limited_world_width = r.read_i32_le()?;
        let limited_world_length = r.read_i32_le()?;
        let is_new_nether = r.read_bool()?;
        let edu_shared_uri_resource = EducationUriResource {
            button_name: read_string(r)?,
            link_uri: read_string(r)?,
        };
        let experimental_gameplay_override = if r.read_bool()? {
            Some(r.read_bool()?)
        } else {
            None
        };
        let chat_restriction_level = r.read_u8()?;
        let disable_player_interactions = r.read_bool()?;
        let server_identifier = read_string(r)?;
        let world_identifier = read_string(r)?;
        let scenario_identifier = read_string(r)?;

        Ok(Self {
            seed,
            spawn_settings,
            generator,
            world_game_mode,
            hardcore,
            difficulty,
            spawn_position: [spawn_x, spawn_y, spawn_z],
            has_achievements_disabled,
            editor_world_type,
            created_in_editor_mode,
            exported_from_editor_mode,
            time,
            edu_edition_offer,
            has_edu_features_enabled,
            edu_product_uuid,
            rain_level,
            lightning_level,
            has_confirmed_platform_locked_content,
            is_multiplayer_game,
            has_lan_broadcast,
            xbox_live_broadcast_mode,
            platform_broadcast_mode,
            commands_enabled,
            is_texture_packs_required,
            game_rules,
            experiments: Experiments {
                experiments,
                has_previously_used_experiments,
            },
            has_bonus_chest_enabled,
            has_start_with_map_enabled,
            default_player_permission,
            server_chunk_tick_radius,
            has_locked_behavior_pack,
            has_locked_resource_pack,
            is_from_locked_world_template,
            use_msa_gamertags_only,
            is_from_world_template,
            is_world_template_option_locked,
            only_spawn_v1_villagers,
            disable_persona,
            disable_custom_skins,
            mute_emote_announcements,
            vanilla_version,
            limited_world_width,
            limited_world_length,
            is_new_nether,
            edu_shared_uri_resource,
            experimental_gameplay_override,
            chat_restriction_level,
            disable_player_interactions,
            server_identifier,
            world_identifier,
            scenario_identifier,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StartGame {
        let mut states = BTreeMap::new();
        states.insert("states".to_owned(), Tag::Compound(BTreeMap::new()));
        let mut player_props = BTreeMap::new();
        player_props.insert("Minecraft:test".to_owned(), Tag::String("value".into()));
        StartGame {
            entity_unique_id: -42,
            entity_runtime_id: 777,
            player_game_mode: game_mode::SURVIVAL,
            player_position: [12.5, 70.0, -3.25],
            pitch: 10.0,
            yaw: -90.0,
            level_settings: LevelSettings {
                seed: -1234567890123,
                spawn_settings: SpawnSettings {
                    biome_type: spawn_biome_type::DEFAULT,
                    biome_name: "plains".into(),
                    dimension: 0,
                },
                generator: generator_type::OVERWORLD,
                world_game_mode: game_mode::SURVIVAL,
                hardcore: false,
                difficulty: 2,
                spawn_position: [10, -20, 30],
                has_achievements_disabled: true,
                editor_world_type: editor_world_type::NON_EDITOR,
                created_in_editor_mode: false,
                exported_from_editor_mode: false,
                time: -1,
                edu_edition_offer: education_edition_offer::NONE,
                has_edu_features_enabled: false,
                edu_product_uuid: String::new(),
                rain_level: 0.0,
                lightning_level: 0.0,
                has_confirmed_platform_locked_content: false,
                is_multiplayer_game: true,
                has_lan_broadcast: true,
                xbox_live_broadcast_mode: 0,
                platform_broadcast_mode: 0,
                commands_enabled: true,
                is_texture_packs_required: false,
                game_rules: vec![
                    GameRule {
                        name: "doDaylightCycle".into(),
                        is_player_modifiable: true,
                        value: GameRuleValue::Bool(true),
                    },
                    GameRule {
                        name: "randomTickSpeed".into(),
                        is_player_modifiable: true,
                        value: GameRuleValue::Int(3),
                    },
                    GameRule {
                        name: "exampleFloat".into(),
                        is_player_modifiable: false,
                        value: GameRuleValue::Float(1.5),
                    },
                ],
                experiments: Experiments {
                    experiments: vec![Experiment {
                        name: "test_experiment".into(),
                        enabled: true,
                    }],
                    has_previously_used_experiments: false,
                },
                has_bonus_chest_enabled: false,
                has_start_with_map_enabled: false,
                default_player_permission: player_permissions::MEMBER,
                server_chunk_tick_radius: 4,
                has_locked_behavior_pack: false,
                has_locked_resource_pack: false,
                is_from_locked_world_template: false,
                use_msa_gamertags_only: false,
                is_from_world_template: false,
                is_world_template_option_locked: false,
                only_spawn_v1_villagers: false,
                disable_persona: false,
                disable_custom_skins: false,
                mute_emote_announcements: false,
                vanilla_version: "1.21.51".into(),
                limited_world_width: 0,
                limited_world_length: 0,
                is_new_nether: true,
                edu_shared_uri_resource: EducationUriResource {
                    button_name: "button".into(),
                    link_uri: "https://example.invalid".into(),
                },
                experimental_gameplay_override: Some(true),
                chat_restriction_level: chat_restriction_level::NONE,
                disable_player_interactions: false,
                server_identifier: "server".into(),
                world_identifier: "world".into(),
                scenario_identifier: "".into(),
            },
            level_id: "level-id".into(),
            world_name: "World Name".into(),
            premium_world_template_id: String::new(),
            is_trial: false,
            player_movement_settings: PlayerMovementSettings {
                movement_type: server_auth_movement_mode::SERVER_AUTHORITATIVE_V3,
                rewind_history_size: 40,
                server_authoritative_block_breaking: true,
            },
            current_tick: 12345,
            enchantment_seed: -7,
            block_palette: vec![BlockPaletteEntry {
                name: "minecraft:stone".into(),
                states,
            }],
            item_table: vec![ItemTypeEntry {
                string_id: "minecraft:stone".into(),
                numeric_id: 1,
                component_based: true,
            }],
            multiplayer_correlation_id: "corr".into(),
            enable_new_inventory_system: true,
            server_software_version: "Bedrock 1.21.51".into(),
            player_actor_properties: player_props,
            block_palette_checksum: -987654321,
            world_template_id: [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
                0xEE, 0xFF,
            ],
            enable_client_side_chunk_generation: false,
            block_network_ids_are_hashes: true,
            network_permissions: NetworkPermissions {
                disable_client_sounds: false,
            },
        }
    }

    #[test]
    fn full_start_game_roundtrip_preserves_all_fields() {
        let packet = sample();
        let encoded = packet.encode().unwrap();
        let decoded = StartGame::decode(&encoded).unwrap();
        assert_eq!(decoded, packet);
        assert_eq!(
            decoded.prefix(),
            StartGamePrefix {
                entity_unique_id: -42,
                entity_runtime_id: 777,
                player_game_mode: game_mode::SURVIVAL,
                player_position: [12.5, 70.0, -3.25],
                pitch: 10.0,
                yaw: -90.0,
            }
        );
    }

    #[test]
    #[allow(clippy::vec_init_then_push)]
    fn start_game_matches_hand_built_v766_wire_fixture() {
        // Minimal all-zero fixture hand-assembled from the pinned v766 schema
        // (`pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`, EV-049), independent
        // of the Rust encoder.
        let mut expected = Vec::new();
        expected.push(0x0B); // packet header id 0x0B (VarUInt32)
        expected.push(0x00); // actorUniqueId 0 (VarInt64 zigzag)
        expected.push(0x00); // actorRuntimeId 0 (VarUInt64)
        expected.push(0x00); // playerGamemode 0 (VarInt32 zigzag)
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // playerPosition.x
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // playerPosition.y
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // playerPosition.z
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // pitch
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // yaw

        // LevelSettings:
        expected.extend_from_slice(&0u64.to_le_bytes()); // seed i64 LE
        expected.extend_from_slice(&0u16.to_le_bytes()); // spawn biome type u16 LE
        expected.push(0x00); // spawn biome name "" (varuint len)
        expected.push(0x00); // spawn dimension 0 (VarInt32)
        expected.push(0x02); // generator OVERWORLD=1 zigzag -> 2
        expected.push(0x00); // worldGamemode 0
        expected.push(0x00); // hardcore false
        expected.push(0x00); // difficulty 0
        expected.push(0x00); // spawn x 0 (VarInt32)
        expected.push(0x00); // spawn y 0 (VarUInt32)
        expected.push(0x00); // spawn z 0 (VarInt32)
        expected.push(0x00); // hasAchievementsDisabled false
        expected.push(0x00); // editorWorldType 0
        expected.push(0x00); // createdInEditorMode false
        expected.push(0x00); // exportedFromEditorMode false
        expected.push(0x00); // time 0
        expected.push(0x00); // eduEditionOffer 0
        expected.push(0x00); // hasEduFeaturesEnabled false
        expected.push(0x00); // eduProductUUID ""
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // rainLevel
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // lightningLevel
        expected.push(0x00); // hasConfirmedPlatformLockedContent false
        expected.push(0x00); // isMultiplayerGame false
        expected.push(0x00); // hasLANBroadcast false
        expected.push(0x00); // xboxLiveBroadcastMode 0
        expected.push(0x00); // platformBroadcastMode 0
        expected.push(0x00); // commandsEnabled false
        expected.push(0x00); // isTexturePacksRequired false
        expected.push(0x00); // gameRules count 0 (UnsignedVarInt)
        expected.extend_from_slice(&0i32.to_le_bytes()); // experiments count 0 (LInt LE)
        expected.push(0x00); // experiments hasPreviouslyUsedExperiments false
        expected.push(0x00); // hasBonusChestEnabled false
        expected.push(0x00); // hasStartWithMapEnabled false
        expected.push(0x00); // defaultPlayerPermission 0
        expected.extend_from_slice(&0i32.to_le_bytes()); // serverChunkTickRadius i32 LE
        expected.push(0x00); // hasLockedBehaviorPack false
        expected.push(0x00); // hasLockedResourcePack false
        expected.push(0x00); // isFromLockedWorldTemplate false
        expected.push(0x00); // useMsaGamertagsOnly false
        expected.push(0x00); // isFromWorldTemplate false
        expected.push(0x00); // isWorldTemplateOptionLocked false
        expected.push(0x00); // onlySpawnV1Villagers false
        expected.push(0x00); // disablePersona false
        expected.push(0x00); // disableCustomSkins false
        expected.push(0x00); // muteEmoteAnnouncements false
        expected.push(0x00); // vanillaVersion ""
        expected.extend_from_slice(&0i32.to_le_bytes()); // limitedWorldWidth i32 LE
        expected.extend_from_slice(&0i32.to_le_bytes()); // limitedWorldLength i32 LE
        expected.push(0x00); // isNewNether false
        expected.push(0x00); // eduSharedUriResource.buttonName ""
        expected.push(0x00); // eduSharedUriResource.linkUri ""
        expected.push(0x00); // experimentalGameplayOverride absent
        expected.push(0x00); // chatRestrictionLevel byte 0
        expected.push(0x00); // disablePlayerInteractions false
        expected.push(0x00); // serverIdentifier ""
        expected.push(0x00); // worldIdentifier ""
        expected.push(0x00); // scenarioIdentifier ""

        // StartGame tail:
        expected.push(0x00); // levelId ""
        expected.push(0x00); // worldName ""
        expected.push(0x00); // premiumWorldTemplateId ""
        expected.push(0x00); // isTrial false
        expected.push(0x00); // movementType 0 (VarInt32)
        expected.push(0x00); // rewindHistorySize 0 (VarInt32)
        expected.push(0x00); // serverAuthoritativeBlockBreaking false
        expected.extend_from_slice(&0u64.to_le_bytes()); // currentTick i64 LE
        expected.push(0x00); // enchantmentSeed 0 (VarInt32)
        expected.push(0x00); // blockPalette count 0 (UnsignedVarInt)
        expected.push(0x00); // itemTable count 0 (UnsignedVarInt)
        expected.push(0x00); // multiplayerCorrelationId ""
        expected.push(0x00); // enableNewInventorySystem false
        expected.push(0x00); // serverSoftwareVersion ""
        expected.push(0x0A); // playerActorProperties root tag Compound
        expected.push(0x00); // root name "" (network NBT varuint)
        expected.push(0x00); // TAG_End (empty compound)
        expected.extend_from_slice(&0u64.to_le_bytes()); // blockPaletteChecksum i64 LE
        expected.extend_from_slice(&[0u8; 16]); // worldTemplateId zero UUID
        expected.push(0x00); // enableClientSideChunkGeneration false
        expected.push(0x00); // blockNetworkIdsAreHashes false
        expected.push(0x00); // networkPermissions.disableClientSounds false

        let packet = StartGame {
            entity_unique_id: 0,
            entity_runtime_id: 0,
            player_game_mode: 0,
            player_position: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            level_settings: LevelSettings {
                seed: 0,
                spawn_settings: SpawnSettings {
                    biome_type: 0,
                    biome_name: String::new(),
                    dimension: 0,
                },
                generator: generator_type::OVERWORLD,
                world_game_mode: 0,
                hardcore: false,
                difficulty: 0,
                spawn_position: [0; 3],
                has_achievements_disabled: false,
                editor_world_type: 0,
                created_in_editor_mode: false,
                exported_from_editor_mode: false,
                time: 0,
                edu_edition_offer: 0,
                has_edu_features_enabled: false,
                edu_product_uuid: String::new(),
                rain_level: 0.0,
                lightning_level: 0.0,
                has_confirmed_platform_locked_content: false,
                is_multiplayer_game: false,
                has_lan_broadcast: false,
                xbox_live_broadcast_mode: 0,
                platform_broadcast_mode: 0,
                commands_enabled: false,
                is_texture_packs_required: false,
                game_rules: vec![],
                experiments: Experiments {
                    experiments: vec![],
                    has_previously_used_experiments: false,
                },
                has_bonus_chest_enabled: false,
                has_start_with_map_enabled: false,
                default_player_permission: 0,
                server_chunk_tick_radius: 0,
                has_locked_behavior_pack: false,
                has_locked_resource_pack: false,
                is_from_locked_world_template: false,
                use_msa_gamertags_only: false,
                is_from_world_template: false,
                is_world_template_option_locked: false,
                only_spawn_v1_villagers: false,
                disable_persona: false,
                disable_custom_skins: false,
                mute_emote_announcements: false,
                vanilla_version: String::new(),
                limited_world_width: 0,
                limited_world_length: 0,
                is_new_nether: false,
                edu_shared_uri_resource: EducationUriResource::default(),
                experimental_gameplay_override: None,
                chat_restriction_level: 0,
                disable_player_interactions: false,
                server_identifier: String::new(),
                world_identifier: String::new(),
                scenario_identifier: String::new(),
            },
            level_id: String::new(),
            world_name: String::new(),
            premium_world_template_id: String::new(),
            is_trial: false,
            player_movement_settings: PlayerMovementSettings {
                movement_type: 0,
                rewind_history_size: 0,
                server_authoritative_block_breaking: false,
            },
            current_tick: 0,
            enchantment_seed: 0,
            block_palette: vec![],
            item_table: vec![],
            multiplayer_correlation_id: String::new(),
            enable_new_inventory_system: false,
            server_software_version: String::new(),
            player_actor_properties: BTreeMap::new(),
            block_palette_checksum: 0,
            world_template_id: [0; 16],
            enable_client_side_chunk_generation: false,
            block_network_ids_are_hashes: false,
            network_permissions: NetworkPermissions {
                disable_client_sounds: false,
            },
        };
        assert_eq!(packet.encode().unwrap(), expected);
        assert_eq!(StartGame::decode(&expected).unwrap(), packet);
    }

    #[test]
    #[allow(clippy::vec_init_then_push)]
    fn start_game_matches_hand_built_nonzero_wire_fixture() {
        // Distinct non-zero values across every section, hand-assembled from the
        // pinned v766 schema (`pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`,
        // EV-049), independent of the Rust encoder.
        fn push_str(expected: &mut Vec<u8>, s: &str) {
            assert!(s.len() < 128);
            expected.push(s.len() as u8);
            expected.extend_from_slice(s.as_bytes());
        }

        let mut expected = Vec::new();
        expected.push(0x0B); // packet id
        expected.push(0x53); // actorUniqueId -42 -> ZigZag 83
        expected.extend_from_slice(&[0x89, 0x06]); // actorRuntimeId 777 (VarUInt64)
        expected.push(0x02); // playerGamemode 1 -> ZigZag 2
        expected.extend_from_slice(&12.5f32.to_le_bytes());
        expected.extend_from_slice(&70.0f32.to_le_bytes());
        expected.extend_from_slice(&(-3.25f32).to_le_bytes());
        expected.extend_from_slice(&10.0f32.to_le_bytes()); // pitch
        expected.extend_from_slice(&(-90.0f32).to_le_bytes()); // yaw

        // LevelSettings:
        expected.extend_from_slice(&(-1_234_567_890_123i64).to_le_bytes()); // seed
        expected.extend_from_slice(&1u16.to_le_bytes()); // spawn biome type USER_DEFINED
        push_str(&mut expected, "plains"); // spawn biome name
        expected.push(0x00); // spawn dimension 0
        expected.push(0x02); // generator OVERWORLD 1 -> ZigZag 2
        expected.push(0x02); // worldGamemode 1 -> ZigZag 2
        expected.push(0x01); // hardcore true
        expected.push(0x04); // difficulty 2 -> ZigZag 4
        expected.push(0x13); // spawn x -10 -> ZigZag 19
        expected.push(0x40); // spawn y 64 (UnsignedVarInt)
        expected.push(0x28); // spawn z 20 -> ZigZag 40
        expected.push(0x01); // hasAchievementsDisabled true
        expected.push(0x00); // editorWorldType NON_EDITOR 0
        expected.push(0x00); // createdInEditorMode false
        expected.push(0x01); // exportedFromEditorMode true
        expected.push(0x01); // time -1 -> ZigZag 1
        expected.push(0x00); // eduEditionOffer NONE 0
        expected.push(0x01); // hasEduFeaturesEnabled true
        push_str(&mut expected, "edu"); // eduProductUUID
        expected.extend_from_slice(&0.25f32.to_le_bytes()); // rainLevel
        expected.extend_from_slice(&0.5f32.to_le_bytes()); // lightningLevel
        expected.push(0x00); // hasConfirmedPlatformLockedContent false
        expected.push(0x01); // isMultiplayerGame true
        expected.push(0x01); // hasLANBroadcast true
        expected.push(0x02); // xboxLiveBroadcastMode 1 -> ZigZag 2
        expected.push(0x04); // platformBroadcastMode 2 -> ZigZag 4
        expected.push(0x01); // commandsEnabled true
        expected.push(0x01); // isTexturePacksRequired true
        expected.push(0x03); // gameRules count 3
        push_str(&mut expected, "doDaylightCycle");
        expected.push(0x00); // isPlayerModifiable false
        expected.push(0x01); // GameRuleType BOOL
        expected.push(0x01); // true
        push_str(&mut expected, "maxInt");
        expected.push(0x01); // isPlayerModifiable true
        expected.push(0x02); // GameRuleType INT
        expected.extend_from_slice(&[0xAC, 0x02]); // 300 UnsignedVarInt
        push_str(&mut expected, "f");
        expected.push(0x01); // isPlayerModifiable true
        expected.push(0x03); // GameRuleType FLOAT
        expected.extend_from_slice(&1.5f32.to_le_bytes());
        expected.extend_from_slice(&1i32.to_le_bytes()); // experiments count LInt 1
        push_str(&mut expected, "exp");
        expected.push(0x01); // experiment enabled
        expected.push(0x01); // hasPreviouslyUsedExperiments true
        expected.push(0x00); // hasBonusChestEnabled false
        expected.push(0x01); // hasStartWithMapEnabled true
        expected.push(0x04); // defaultPlayerPermission OPERATOR 2 -> ZigZag 4
        expected.extend_from_slice(&6i32.to_le_bytes()); // serverChunkTickRadius
        expected.push(0x00); // hasLockedBehaviorPack false
        expected.push(0x00); // hasLockedResourcePack false
        expected.push(0x00); // isFromLockedWorldTemplate false
        expected.push(0x01); // useMsaGamertagsOnly true
        expected.push(0x00); // isFromWorldTemplate false
        expected.push(0x00); // isWorldTemplateOptionLocked false
        expected.push(0x00); // onlySpawnV1Villagers false
        expected.push(0x01); // disablePersona true
        expected.push(0x00); // disableCustomSkins false
        expected.push(0x01); // muteEmoteAnnouncements true
        push_str(&mut expected, "1.21.51"); // vanillaVersion
        expected.extend_from_slice(&100i32.to_le_bytes()); // limitedWorldWidth
        expected.extend_from_slice(&200i32.to_le_bytes()); // limitedWorldLength
        expected.push(0x01); // isNewNether true
        push_str(&mut expected, "btn"); // eduSharedUriResource.buttonName
        push_str(&mut expected, "u"); // eduSharedUriResource.linkUri
        expected.push(0x01); // experimentalGameplayOverride present
        expected.push(0x00); // Some(false)
        expected.push(0x02); // chatRestrictionLevel DISABLED 2
        expected.push(0x01); // disablePlayerInteractions true
        push_str(&mut expected, "srv"); // serverIdentifier
        push_str(&mut expected, "wld"); // worldIdentifier
        push_str(&mut expected, "scn"); // scenarioIdentifier

        // StartGame tail:
        push_str(&mut expected, "lvl"); // levelId
        push_str(&mut expected, "World"); // worldName
        push_str(&mut expected, ""); // premiumWorldTemplateId
        expected.push(0x01); // isTrial true
        expected.push(0x04); // movementType 2 -> ZigZag 4
        expected.push(0x50); // rewindHistorySize 40 -> ZigZag 80
        expected.push(0x01); // serverAuthoritativeBlockBreaking true
        expected.extend_from_slice(&12345i64.to_le_bytes()); // currentTick
        expected.push(0x0D); // enchantmentSeed -7 -> ZigZag 13

        expected.push(0x01); // blockPalette count 1
        push_str(&mut expected, "minecraft:stone"); // palette entry name
        expected.extend_from_slice(&[
            0x0A, // TAG_Compound root
            0x00, // root name ""
            0x03, // TAG_Int child "version"
            0x07, b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x02, // Int 1 (ZigZag 2)
            0x00, // TAG_End
        ]);

        expected.push(0x01); // itemTable count 1
        push_str(&mut expected, "minecraft:stick");
        expected.extend_from_slice(&300i16.to_le_bytes()); // numericId signed LShort
        expected.push(0x01); // componentBased true

        push_str(&mut expected, "corr"); // multiplayerCorrelationId
        expected.push(0x01); // enableNewInventorySystem true
        push_str(&mut expected, "BDS"); // serverSoftwareVersion
        expected.extend_from_slice(&[
            0x0A, 0x00, // root TAG_Compound, name ""
            0x08, // TAG_String child "Minecraft:test"
            0x0E, b'M', b'i', b'n', b'e', b'c', b'r', b'a', b'f', b't', b':', b't', b'e', b's',
            b't', 0x05, b'v', b'a', b'l', b'u', b'e', // "value"
            0x00, // TAG_End
        ]);
        expected.extend_from_slice(&(-987_654_321i64).to_le_bytes()); // blockPaletteChecksum
        expected.extend_from_slice(&[
            0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, 0x10, // RFC 0x10..=0x17 reversed
            0x1F, 0x1E, 0x1D, 0x1C, 0x1B, 0x1A, 0x19, 0x18, // RFC 0x18..=0x1F reversed
        ]); // worldTemplateId
        expected.push(0x01); // enableClientSideChunkGeneration true
        expected.push(0x01); // blockNetworkIdsAreHashes true
        expected.push(0x01); // networkPermissions.disableClientSounds true

        let mut states = BTreeMap::new();
        states.insert("version".to_owned(), Tag::Int(1));
        let mut props = BTreeMap::new();
        props.insert("Minecraft:test".to_owned(), Tag::String("value".into()));
        let packet = StartGame {
            entity_unique_id: -42,
            entity_runtime_id: 777,
            player_game_mode: 1,
            player_position: [12.5, 70.0, -3.25],
            pitch: 10.0,
            yaw: -90.0,
            level_settings: LevelSettings {
                seed: -1_234_567_890_123,
                spawn_settings: SpawnSettings {
                    biome_type: 1,
                    biome_name: "plains".into(),
                    dimension: 0,
                },
                generator: 1,
                world_game_mode: 1,
                hardcore: true,
                difficulty: 2,
                spawn_position: [-10, 64, 20],
                has_achievements_disabled: true,
                editor_world_type: 0,
                created_in_editor_mode: false,
                exported_from_editor_mode: true,
                time: -1,
                edu_edition_offer: 0,
                has_edu_features_enabled: true,
                edu_product_uuid: "edu".into(),
                rain_level: 0.25,
                lightning_level: 0.5,
                has_confirmed_platform_locked_content: false,
                is_multiplayer_game: true,
                has_lan_broadcast: true,
                xbox_live_broadcast_mode: 1,
                platform_broadcast_mode: 2,
                commands_enabled: true,
                is_texture_packs_required: true,
                game_rules: vec![
                    GameRule {
                        name: "doDaylightCycle".into(),
                        is_player_modifiable: false,
                        value: GameRuleValue::Bool(true),
                    },
                    GameRule {
                        name: "maxInt".into(),
                        is_player_modifiable: true,
                        value: GameRuleValue::Int(300),
                    },
                    GameRule {
                        name: "f".into(),
                        is_player_modifiable: true,
                        value: GameRuleValue::Float(1.5),
                    },
                ],
                experiments: Experiments {
                    experiments: vec![Experiment {
                        name: "exp".into(),
                        enabled: true,
                    }],
                    has_previously_used_experiments: true,
                },
                has_bonus_chest_enabled: false,
                has_start_with_map_enabled: true,
                default_player_permission: 2,
                server_chunk_tick_radius: 6,
                has_locked_behavior_pack: false,
                has_locked_resource_pack: false,
                is_from_locked_world_template: false,
                use_msa_gamertags_only: true,
                is_from_world_template: false,
                is_world_template_option_locked: false,
                only_spawn_v1_villagers: false,
                disable_persona: true,
                disable_custom_skins: false,
                mute_emote_announcements: true,
                vanilla_version: "1.21.51".into(),
                limited_world_width: 100,
                limited_world_length: 200,
                is_new_nether: true,
                edu_shared_uri_resource: EducationUriResource {
                    button_name: "btn".into(),
                    link_uri: "u".into(),
                },
                experimental_gameplay_override: Some(false),
                chat_restriction_level: 2,
                disable_player_interactions: true,
                server_identifier: "srv".into(),
                world_identifier: "wld".into(),
                scenario_identifier: "scn".into(),
            },
            level_id: "lvl".into(),
            world_name: "World".into(),
            premium_world_template_id: String::new(),
            is_trial: true,
            player_movement_settings: PlayerMovementSettings {
                movement_type: 2,
                rewind_history_size: 40,
                server_authoritative_block_breaking: true,
            },
            current_tick: 12345,
            enchantment_seed: -7,
            block_palette: vec![BlockPaletteEntry {
                name: "minecraft:stone".into(),
                states,
            }],
            item_table: vec![ItemTypeEntry {
                string_id: "minecraft:stick".into(),
                numeric_id: 300,
                component_based: true,
            }],
            multiplayer_correlation_id: "corr".into(),
            enable_new_inventory_system: true,
            server_software_version: "BDS".into(),
            player_actor_properties: props,
            block_palette_checksum: -987_654_321,
            world_template_id: [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
                0x1E, 0x1F,
            ],
            enable_client_side_chunk_generation: true,
            block_network_ids_are_hashes: true,
            network_permissions: NetworkPermissions {
                disable_client_sounds: true,
            },
        };

        let encoded = packet.encode().unwrap();
        assert_eq!(encoded, expected);
        assert_eq!(StartGame::decode(&expected).unwrap(), packet);
    }

    #[test]
    fn start_game_rejects_malformed_payloads() {
        let packet = sample();
        let valid = packet.encode().unwrap();

        // Trailing byte.
        let mut trailing = valid.clone();
        trailing.push(0x00);
        assert!(matches!(
            StartGame::decode(&trailing),
            Err(ProtocolError::InvalidPacketPayload(_))
        ));

        // Every proper prefix must fail to decode (no partial acceptance).
        for cut in 1..valid.len() {
            assert!(
                StartGame::decode(&valid[..cut]).is_err(),
                "truncated length {cut} must fail"
            );
        }

        // Decoder rejects non-finite player pose floats.
        let mut default_valid = StartGame::default().encode().unwrap();
        default_valid[4..8].copy_from_slice(&f32::NAN.to_le_bytes()); // playerPosition.x
        assert!(matches!(
            StartGame::decode(&default_valid),
            Err(ProtocolError::InvalidPacketPayload(
                "non-finite player pose in StartGame"
            ))
        ));

        // Encoder rejects oversized registry/count fields before writing them.
        let oversized_palette = StartGame {
            block_palette: vec![BlockPaletteEntry::default(); MAX_BLOCK_PALETTE_ENTRIES + 1],
            ..Default::default()
        };
        assert!(matches!(
            oversized_palette.encode(),
            Err(ProtocolError::InvalidPacketPayload(
                "too many StartGame block palette entries"
            ))
        ));
        let oversized_rules = StartGame {
            level_settings: LevelSettings {
                game_rules: vec![
                    GameRule {
                        name: "x".into(),
                        is_player_modifiable: false,
                        value: GameRuleValue::Bool(true),
                    };
                    MAX_GAME_RULES + 1
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(
            oversized_rules.encode(),
            Err(ProtocolError::InvalidPacketPayload(
                "too many StartGame game rules"
            ))
        ));

        // Wrong packet id.
        let mut wrong_id = valid.clone();
        wrong_id[0] = 0x0A;
        assert!(matches!(
            StartGame::decode(&wrong_id),
            Err(ProtocolError::UnexpectedPacketId {
                expected: START_GAME_ID,
                actual: 0x0A
            })
        ));

        // Invalid movement type.
        let mut bad_movement = packet.clone();
        bad_movement.player_movement_settings.movement_type = 3;
        assert!(matches!(
            bad_movement.encode(),
            Err(ProtocolError::InvalidPacketPayload(_))
        ));

        // Non-finite pose or weather floats rejected on encode.
        let mut bad_pose = packet.clone();
        bad_pose.player_position[1] = f32::NAN;
        assert!(bad_pose.encode().is_err());
        let mut bad_rain = packet.clone();
        bad_rain.level_settings.rain_level = f32::INFINITY;
        assert!(bad_rain.encode().is_err());
    }

    #[test]
    fn start_game_game_rule_and_optional_edges_roundtrip() {
        let mut packet = sample();
        packet.level_settings.game_rules = vec![
            GameRule {
                name: "boolFalse".into(),
                is_player_modifiable: false,
                value: GameRuleValue::Bool(false),
            },
            GameRule {
                name: "maxInt".into(),
                is_player_modifiable: true,
                value: GameRuleValue::Int(u32::MAX),
            },
        ];
        packet.level_settings.experimental_gameplay_override = None;
        packet.level_settings.spawn_position = [0, -64, 0];
        packet.player_actor_properties.insert(
            "nested".into(),
            Tag::List(vec![Tag::Int(-1), Tag::Int(766)]),
        );
        let encoded = packet.encode().unwrap();
        assert_eq!(StartGame::decode(&encoded).unwrap(), packet);

        // Unknown game rule type is rejected: locate the first rule name in a
        // valid encoding and overwrite the rule type discriminator byte.
        let needle = b"boolFalse";
        let mut patched = encoded;
        let name_pos = patched
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap();
        let type_pos = name_pos + needle.len() + 1; // skip bool isPlayerModifiable
        patched[type_pos] = 9;
        assert!(matches!(
            StartGame::decode(&patched),
            Err(ProtocolError::InvalidPacketPayload(
                "unknown StartGame game rule type"
            ))
        ));
    }
}
