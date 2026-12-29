//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) post-login,
//! resource-pack, chunk, and movement-correction packet codecs (`VER-003`).
//!
//! Pinned against `Sandertv/gophertunnel` (`e181313e71` + PR #331 `5fe8be4677`),
//! `Mojang/bedrock-protocol-docs` (`3187c2b126`), and `pmmp/BedrockProtocol` (`35.0.3`).

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `ResourcePacksInfo` packet ID (`0x06` / `6`).
pub const RESOURCE_PACKS_INFO_ID: u16 = 0x06;
/// `ResourcePackStack` packet ID (`0x07` / `7`).
pub const RESOURCE_PACK_STACK_ID: u16 = 0x07;
/// `ResourcePackClientResponse` packet ID (`0x08` / `8`).
pub const RESOURCE_PACK_CLIENT_RESPONSE_ID: u16 = 0x08;
/// `LevelChunk` packet ID (`0x3A` / `58`).
pub const LEVEL_CHUNK_ID: u16 = 0x3A;
/// `RequestChunkRadius` packet ID (`0x45` / `69`).
pub const REQUEST_CHUNK_RADIUS_ID: u16 = 0x45;
/// `ChunkRadiusUpdated` packet ID (`0x46` / `70`).
pub const CHUNK_RADIUS_UPDATED_ID: u16 = 0x46;
/// `SetLocalPlayerAsInitialized` packet ID (`0x71` / `113`).
pub const SET_LOCAL_PLAYER_AS_INITIALIZED_ID: u16 = 0x71;
/// `NetworkChunkPublisherUpdate` packet ID (`0x79` / `121`).
pub const NETWORK_CHUNK_PUBLISHER_UPDATE_ID: u16 = 0x79;
/// `CorrectPlayerMovePrediction` packet ID (`0xA1` / `161`).
pub const CORRECT_PLAYER_MOVE_PREDICTION_ID: u16 = 0xA1;

/// Sentinel `SubChunkCount` value for limitless subchunk requests (`u32::MAX`).
pub const SUBCHUNK_REQUEST_MODE_LIMITLESS: u32 = 0xFFFF_FFFF;
/// Sentinel `SubChunkCount` value for limited subchunk requests (`u32::MAX - 1`).
pub const SUBCHUNK_REQUEST_MODE_LIMITED: u32 = 0xFFFF_FFFE;

const MAX_PACK_COUNT: usize = 1024;
const MAX_EXPERIMENT_COUNT: usize = 256;
const MAX_SAVED_CHUNKS: usize = 65_536;
const MAX_BLOB_HASHES: usize = 4096;
const MAX_CHUNK_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
const MAX_STRING_BYTES: usize = 4096;

fn write_header(packet_id: u16) -> ByteWriter {
    let mut w = ByteWriter::new();
    PacketHeader::simple(packet_id)
        .expect("valid packet id")
        .encode(&mut w);
    w
}

fn read_expected_header<'a>(bytes: &'a [u8], expected: u16) -> Result<ByteReader<'a>> {
    let mut r = ByteReader::new(bytes);
    let hdr = PacketHeader::decode(&mut r)?;
    if hdr.packet_id != expected {
        return Err(ProtocolError::UnexpectedPacketId {
            expected,
            actual: hdr.packet_id,
        });
    }
    Ok(r)
}

/// Encodes a Bedrock `mce::UUID`: two `u64 LE`s (`RFC bytes [7..=0]` then `[15..=8]`).
pub fn write_mc_uuid(w: &mut ByteWriter, uuid: [u8; 16]) {
    let first = [
        uuid[7], uuid[6], uuid[5], uuid[4], uuid[3], uuid[2], uuid[1], uuid[0],
    ];
    let second = [
        uuid[15], uuid[14], uuid[13], uuid[12], uuid[11], uuid[10], uuid[9], uuid[8],
    ];
    w.write_bytes(&first);
    w.write_bytes(&second);
}

/// Decodes a Bedrock `mce::UUID` back into RFC 4122 byte order.
pub fn read_mc_uuid(r: &mut ByteReader<'_>) -> Result<[u8; 16]> {
    let first = r.read_array::<8>()?;
    let second = r.read_array::<8>()?;
    Ok([
        first[7], first[6], first[5], first[4], first[3], first[2], first[1], first[0], second[7],
        second[6], second[5], second[4], second[3], second[2], second[1], second[0],
    ])
}

/// Texture pack descriptor entry inside [`ResourcePacksInfo`] (`0x06`, v766).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TexturePackInfo {
    /// Pack UUID (`mce::UUID` wire format in v766).
    pub uuid: [u8; 16],
    /// Semantic version string.
    pub version: String,
    /// Pack archive size in bytes.
    pub size: u64,
    /// Encryption content key (if encrypted).
    pub content_key: String,
    /// Sub-pack name.
    pub sub_pack_name: String,
    /// Content identity string.
    pub content_identity: String,
    /// Whether the pack contains scripts.
    pub has_scripts: bool,
    /// Whether this is an add-on pack.
    pub addon_pack: bool,
    /// Whether RTX rendering assets are enabled.
    pub rtx_enabled: bool,
    /// Optional CDN download URL.
    pub download_url: String,
}

/// `ResourcePacksInfo` (`0x06`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePacksInfo {
    /// Whether resource packs are required to join.
    pub texture_pack_required: bool,
    /// Whether add-ons are present.
    pub has_addons: bool,
    /// Whether scripts are present.
    pub has_scripts: bool,
    /// World template UUID (added in v766).
    pub world_template_uuid: [u8; 16],
    /// World template version string (added in v766).
    pub world_template_version: String,
    /// Advertised texture packs.
    pub texture_packs: Vec<TexturePackInfo>,
}

impl ResourcePacksInfo {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let count = u16::try_from(self.texture_packs.len())
            .map_err(|_| ProtocolError::InvalidLoginPayload("too many texture packs"))?;
        let mut w = write_header(RESOURCE_PACKS_INFO_ID);
        w.write_bool(self.texture_pack_required);
        w.write_bool(self.has_addons);
        w.write_bool(self.has_scripts);
        write_mc_uuid(&mut w, self.world_template_uuid);
        w.write_string_var(&self.world_template_version);
        w.write_u16_le(count);
        for p in &self.texture_packs {
            write_mc_uuid(&mut w, p.uuid);
            w.write_string_var(&p.version);
            w.write_u64_le(p.size);
            w.write_string_var(&p.content_key);
            w.write_string_var(&p.sub_pack_name);
            w.write_string_var(&p.content_identity);
            w.write_bool(p.has_scripts);
            w.write_bool(p.addon_pack);
            w.write_bool(p.rtx_enabled);
            w.write_string_var(&p.download_url);
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, RESOURCE_PACKS_INFO_ID)?;
        let texture_pack_required = r.read_bool()?;
        let has_addons = r.read_bool()?;
        let has_scripts = r.read_bool()?;
        let world_template_uuid = read_mc_uuid(&mut r)?;
        let world_template_version = r.read_string_var(MAX_STRING_BYTES)?.to_owned();
        let count = usize::from(r.read_u16_le()?);
        if count > MAX_PACK_COUNT {
            return Err(ProtocolError::InvalidLoginPayload(
                "texture pack count limit exceeded",
            ));
        }
        let mut texture_packs = Vec::with_capacity(count.min(16));
        for _ in 0..count {
            texture_packs.push(TexturePackInfo {
                uuid: read_mc_uuid(&mut r)?,
                version: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                size: r.read_u64_le()?,
                content_key: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                sub_pack_name: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                content_identity: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                has_scripts: r.read_bool()?,
                addon_pack: r.read_bool()?,
                rtx_enabled: r.read_bool()?,
                download_url: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
            });
        }
        Ok(Self {
            texture_pack_required,
            has_addons,
            has_scripts,
            world_template_uuid,
            world_template_version,
            texture_packs,
        })
    }
}

/// Active resource/behavior stack entry inside [`ResourcePackStack`] (`0x07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackResourcePack {
    /// Pack UUID string.
    pub uuid: String,
    /// Pack version string.
    pub version: String,
    /// Sub-pack name.
    pub sub_pack_name: String,
}

/// Experiment toggle entry inside [`ResourcePackStack`] (`0x07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperimentData {
    /// Experiment identifier.
    pub name: String,
    /// Whether enabled.
    pub enabled: bool,
}

/// `ResourcePackStack` (`0x07`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePackStack {
    /// Whether texture packs are required.
    pub texture_pack_required: bool,
    /// Active behavior packs (add-ons).
    pub behaviour_packs: Vec<StackResourcePack>,
    /// Active texture packs.
    pub texture_packs: Vec<StackResourcePack>,
    /// Base game version string (e.g. `"1.21.50"`).
    pub base_game_version: String,
    /// Active experiment toggles.
    pub experiments: Vec<ExperimentData>,
    /// Whether any experiment was ever toggled in this world.
    pub experiments_previously_toggled: bool,
    /// Whether editor packs are included.
    pub include_editor_packs: bool,
}

impl ResourcePackStack {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(RESOURCE_PACK_STACK_ID);
        w.write_bool(self.texture_pack_required);
        w.write_var_u32(self.behaviour_packs.len() as u32);
        for p in &self.behaviour_packs {
            w.write_string_var(&p.uuid);
            w.write_string_var(&p.version);
            w.write_string_var(&p.sub_pack_name);
        }
        w.write_var_u32(self.texture_packs.len() as u32);
        for p in &self.texture_packs {
            w.write_string_var(&p.uuid);
            w.write_string_var(&p.version);
            w.write_string_var(&p.sub_pack_name);
        }
        w.write_string_var(&self.base_game_version);
        w.write_u32_le(self.experiments.len() as u32);
        for e in &self.experiments {
            w.write_string_var(&e.name);
            w.write_bool(e.enabled);
        }
        w.write_bool(self.experiments_previously_toggled);
        w.write_bool(self.include_editor_packs);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, RESOURCE_PACK_STACK_ID)?;
        let texture_pack_required = r.read_bool()?;
        let bp_count = r.read_var_u32()? as usize;
        if bp_count > MAX_PACK_COUNT {
            return Err(ProtocolError::InvalidLoginPayload(
                "behaviour pack limit exceeded",
            ));
        }
        let mut behaviour_packs = Vec::with_capacity(bp_count.min(16));
        for _ in 0..bp_count {
            behaviour_packs.push(StackResourcePack {
                uuid: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                version: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                sub_pack_name: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
            });
        }
        let tp_count = r.read_var_u32()? as usize;
        if tp_count > MAX_PACK_COUNT {
            return Err(ProtocolError::InvalidLoginPayload(
                "texture pack limit exceeded",
            ));
        }
        let mut texture_packs = Vec::with_capacity(tp_count.min(16));
        for _ in 0..tp_count {
            texture_packs.push(StackResourcePack {
                uuid: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                version: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                sub_pack_name: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
            });
        }
        let base_game_version = r.read_string_var(MAX_STRING_BYTES)?.to_owned();
        let exp_count = r.read_u32_le()? as usize;
        if exp_count > MAX_EXPERIMENT_COUNT {
            return Err(ProtocolError::InvalidLoginPayload(
                "experiment count limit exceeded",
            ));
        }
        let mut experiments = Vec::with_capacity(exp_count.min(16));
        for _ in 0..exp_count {
            experiments.push(ExperimentData {
                name: r.read_string_var(MAX_STRING_BYTES)?.to_owned(),
                enabled: r.read_bool()?,
            });
        }
        Ok(Self {
            texture_pack_required,
            behaviour_packs,
            texture_packs,
            base_game_version,
            experiments,
            experiments_previously_toggled: r.read_bool()?,
            include_editor_packs: r.read_bool()?,
        })
    }
}

/// Response status byte for [`ResourcePackClientResponse`] (`0x08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ResourcePackResponseStatus {
    /// `1` — Refused required packs.
    Refused = 1,
    /// `2` — Request download of listed packs.
    SendPacks = 2,
    /// `3` — Client already has all required packs.
    HaveAllPacks = 3,
    /// `4` — Pack loading complete; ready to enter world.
    Completed = 4,
}

/// `ResourcePackClientResponse` (`0x08`, C->S).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourcePackClientResponse {
    /// Response status byte (`1..=4`).
    pub response: ResourcePackResponseStatus,
    /// Pack `UUID_Version` entries requested (usually empty unless `SendPacks`).
    pub packs_to_download: Vec<String>,
}

impl ResourcePackClientResponse {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let count = u16::try_from(self.packs_to_download.len())
            .map_err(|_| ProtocolError::InvalidLoginPayload("too many pack requests"))?;
        let mut w = write_header(RESOURCE_PACK_CLIENT_RESPONSE_ID);
        w.write_u8(self.response as u8);
        w.write_u16_le(count);
        for p in &self.packs_to_download {
            w.write_string_var(p);
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, RESOURCE_PACK_CLIENT_RESPONSE_ID)?;
        let response = match r.read_u8()? {
            1 => ResourcePackResponseStatus::Refused,
            2 => ResourcePackResponseStatus::SendPacks,
            3 => ResourcePackResponseStatus::HaveAllPacks,
            4 => ResourcePackResponseStatus::Completed,
            _ => {
                return Err(ProtocolError::InvalidLoginPayload(
                    "invalid ResourcePackResponseStatus",
                ));
            }
        };
        let count = usize::from(r.read_u16_le()?);
        if count > MAX_PACK_COUNT {
            return Err(ProtocolError::InvalidLoginPayload(
                "pack request count exceeded",
            ));
        }
        let mut packs_to_download = Vec::with_capacity(count.min(16));
        for _ in 0..count {
            packs_to_download.push(r.read_string_var(MAX_STRING_BYTES)?.to_owned());
        }
        Ok(Self {
            response,
            packs_to_download,
        })
    }
}

/// `RequestChunkRadius` (`0x45`, C->S).
///
/// `max_chunk_radius` is **`u8`** (verified in Mojang v766, `pmmp@35.0.3`,
/// and `gophertunnel@5fe8be4677` PR #331 fixing the older `VarInt32` bug!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestChunkRadius {
    /// Requested view radius in chunks (ZigZag `VarInt32`).
    pub chunk_radius: i32,
    /// Maximum view radius client supports (`u8`).
    pub max_chunk_radius: u8,
}

impl RequestChunkRadius {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(REQUEST_CHUNK_RADIUS_ID);
        w.write_var_i32(self.chunk_radius);
        w.write_u8(self.max_chunk_radius);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, REQUEST_CHUNK_RADIUS_ID)?;
        Ok(Self {
            chunk_radius: r.read_var_i32()?,
            max_chunk_radius: r.read_u8()?,
        })
    }
}

/// `ChunkRadiusUpdated` (`0x46`, S->C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkRadiusUpdated {
    /// Accepted view radius in chunks (ZigZag `VarInt32`).
    pub chunk_radius: i32,
}

impl ChunkRadiusUpdated {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CHUNK_RADIUS_UPDATED_ID);
        w.write_var_i32(self.chunk_radius);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CHUNK_RADIUS_UPDATED_ID)?;
        Ok(Self {
            chunk_radius: r.read_var_i32()?,
        })
    }
}

/// `SetLocalPlayerAsInitialized` (`0x71`, C->S).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetLocalPlayerAsInitialized {
    /// Session runtime entity ID (`VarUInt64`).
    pub entity_runtime_id: u64,
}

impl SetLocalPlayerAsInitialized {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(SET_LOCAL_PLAYER_AS_INITIALIZED_ID);
        w.write_var_u64(self.entity_runtime_id);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SET_LOCAL_PLAYER_AS_INITIALIZED_ID)?;
        Ok(Self {
            entity_runtime_id: r.read_var_u64()?,
        })
    }
}

/// `NetworkChunkPublisherUpdate` (`0x79`, S->C).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkChunkPublisherUpdate {
    /// Center block position `(x, y, z)` (3 x ZigZag `VarInt32`).
    pub position: [i32; 3],
    /// Publish radius in blocks (`VarUInt32`).
    pub radius: u32,
    /// List of server-built chunk coordinates `(x, z)` (`u32 LE` count).
    pub saved_chunks: Vec<[i32; 2]>,
}

impl NetworkChunkPublisherUpdate {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(NETWORK_CHUNK_PUBLISHER_UPDATE_ID);
        for v in self.position {
            w.write_var_i32(v);
        }
        w.write_var_u32(self.radius);
        w.write_u32_le(self.saved_chunks.len() as u32);
        for [cx, cz] in &self.saved_chunks {
            w.write_var_i32(*cx);
            w.write_var_i32(*cz);
        }
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, NETWORK_CHUNK_PUBLISHER_UPDATE_ID)?;
        let position = [r.read_var_i32()?, r.read_var_i32()?, r.read_var_i32()?];
        let radius = r.read_var_u32()?;
        let count = r.read_u32_le()? as usize;
        if count > MAX_SAVED_CHUNKS {
            return Err(ProtocolError::InvalidLoginPayload(
                "saved chunk count exceeded",
            ));
        }
        let mut saved_chunks = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            saved_chunks.push([r.read_var_i32()?, r.read_var_i32()?]);
        }
        Ok(Self {
            position,
            radius,
            saved_chunks,
        })
    }
}

/// `LevelChunk` (`0x3A`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelChunk {
    /// Chunk coordinate `(x, z)`.
    pub position: [i32; 2],
    /// Dimension ID (`0` Overworld, `1` Nether, `2` End).
    pub dimension: i32,
    /// Embedded subchunk count or `SUBCHUNK_REQUEST_MODE_*` sentinel.
    pub sub_chunk_count: u32,
    /// Present iff `sub_chunk_count == SUBCHUNK_REQUEST_MODE_LIMITED`.
    pub highest_sub_chunk: Option<u16>,
    /// Whether client blob caching is enabled.
    pub cache_enabled: bool,
    /// Blob hashes (present iff `cache_enabled == true`).
    pub blob_hashes: Vec<u64>,
    /// Raw chunk payload bytes.
    pub raw_payload: Vec<u8>,
}

impl LevelChunk {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(LEVEL_CHUNK_ID);
        w.write_var_i32(self.position[0]);
        w.write_var_i32(self.position[1]);
        w.write_var_i32(self.dimension);
        w.write_var_u32(self.sub_chunk_count);
        if self.sub_chunk_count == SUBCHUNK_REQUEST_MODE_LIMITED {
            w.write_u16_le(self.highest_sub_chunk.unwrap_or(0));
        }
        w.write_bool(self.cache_enabled);
        if self.cache_enabled {
            w.write_var_u32(self.blob_hashes.len() as u32);
            for h in &self.blob_hashes {
                w.write_u64_le(*h);
            }
        }
        w.write_var_u32(self.raw_payload.len() as u32);
        w.write_bytes(&self.raw_payload);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, LEVEL_CHUNK_ID)?;
        let position = [r.read_var_i32()?, r.read_var_i32()?];
        let dimension = r.read_var_i32()?;
        let sub_chunk_count = r.read_var_u32()?;
        let highest_sub_chunk = if sub_chunk_count == SUBCHUNK_REQUEST_MODE_LIMITED {
            Some(r.read_u16_le()?)
        } else {
            None
        };
        let cache_enabled = r.read_bool()?;
        let mut blob_hashes = Vec::new();
        if cache_enabled {
            let count = r.read_var_u32()? as usize;
            if count > MAX_BLOB_HASHES {
                return Err(ProtocolError::InvalidLoginPayload(
                    "blob hash count exceeded",
                ));
            }
            blob_hashes.reserve(count.min(64));
            for _ in 0..count {
                blob_hashes.push(r.read_u64_le()?);
            }
        }
        let payload_len = r.read_var_u32()? as usize;
        if payload_len > MAX_CHUNK_PAYLOAD_BYTES {
            return Err(ProtocolError::InvalidLoginPayload(
                "chunk payload exceeded limit",
            ));
        }
        let raw_payload = r.read_slice(payload_len)?.to_vec();
        Ok(Self {
            position,
            dimension,
            sub_chunk_count,
            highest_sub_chunk,
            cache_enabled,
            blob_hashes,
            raw_payload,
        })
    }
}

/// `CorrectPlayerMovePrediction` (`0xA1`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorrectPlayerMovePrediction {
    /// `0` = Player, `1` = Vehicle.
    pub prediction_type: u8,
    /// Authoritative position (`Vec3f`).
    pub position: [f32; 3],
    /// Authoritative delta (`Vec3f`).
    pub delta: [f32; 3],
    /// Present iff `prediction_type == 1` in protocol `766`.
    pub vehicle_rotation: Option<[f32; 2]>,
    /// Present iff `prediction_type == 1` in protocol `766`.
    pub vehicle_angular_velocity: Option<f32>,
    /// Ground contact flag.
    pub on_ground: bool,
    /// Client simulation tick being corrected (`VarUInt64`).
    pub tick: u64,
}

impl CorrectPlayerMovePrediction {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CORRECT_PLAYER_MOVE_PREDICTION_ID);
        w.write_u8(self.prediction_type);
        for v in self.position {
            w.write_f32_le(v);
        }
        for v in self.delta {
            w.write_f32_le(v);
        }
        if self.prediction_type == 1 {
            let rot = self.vehicle_rotation.unwrap_or([0.0, 0.0]);
            w.write_f32_le(rot[0]);
            w.write_f32_le(rot[1]);
            if let Some(av) = self.vehicle_angular_velocity {
                w.write_bool(true);
                w.write_f32_le(av);
            } else {
                w.write_bool(false);
            }
        }
        w.write_bool(self.on_ground);
        w.write_var_u64(self.tick);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CORRECT_PLAYER_MOVE_PREDICTION_ID)?;
        let prediction_type = r.read_u8()?;
        if prediction_type > 1 {
            return Err(ProtocolError::InvalidLoginPayload(
                "unknown CorrectPlayerMovePrediction prediction_type",
            ));
        }
        let position = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        let delta = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        if !position.iter().all(|v| v.is_finite()) || !delta.iter().all(|v| v.is_finite()) {
            return Err(ProtocolError::InvalidLoginPayload(
                "non-finite float in CorrectPlayerMovePrediction",
            ));
        }
        let (vehicle_rotation, vehicle_angular_velocity) = if prediction_type == 1 {
            let rot = [r.read_f32_le()?, r.read_f32_le()?];
            if !rot.iter().all(|v| v.is_finite()) {
                return Err(ProtocolError::InvalidLoginPayload(
                    "non-finite vehicle rotation in CorrectPlayerMovePrediction",
                ));
            }
            let av = if r.read_bool()? {
                let v = r.read_f32_le()?;
                if !v.is_finite() {
                    return Err(ProtocolError::InvalidLoginPayload(
                        "non-finite vehicle angular velocity in CorrectPlayerMovePrediction",
                    ));
                }
                Some(v)
            } else {
                None
            };
            (Some(rot), av)
        } else {
            (None, None)
        };
        Ok(Self {
            prediction_type,
            position,
            delta,
            vehicle_rotation,
            vehicle_angular_velocity,
            on_ground: r.read_bool()?,
            tick: r.read_var_u64()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_login_packets_roundtrip_v766() {
        let uuid = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let rpi = ResourcePacksInfo {
            texture_pack_required: true,
            has_addons: false,
            has_scripts: false,
            world_template_uuid: uuid,
            world_template_version: "1.21.51".into(),
            texture_packs: vec![TexturePackInfo {
                uuid,
                version: "1.0.0".into(),
                size: 4096,
                content_key: String::new(),
                sub_pack_name: String::new(),
                content_identity: String::new(),
                has_scripts: false,
                addon_pack: false,
                rtx_enabled: false,
                download_url: "https://example.invalid/pack.zip".into(),
            }],
        };
        assert_eq!(
            ResourcePacksInfo::decode(&rpi.encode().unwrap()).unwrap(),
            rpi
        );

        let rps = ResourcePackStack {
            texture_pack_required: false,
            behaviour_packs: vec![],
            texture_packs: vec![StackResourcePack {
                uuid: "00000000-0000-0000-0000-000000000001".into(),
                version: "1.0.0".into(),
                sub_pack_name: String::new(),
            }],
            base_game_version: "1.21.50".into(),
            experiments: vec![ExperimentData {
                name: "next_major_update".into(),
                enabled: false,
            }],
            experiments_previously_toggled: false,
            include_editor_packs: false,
        };
        assert_eq!(ResourcePackStack::decode(&rps.encode()).unwrap(), rps);

        let resp = ResourcePackClientResponse {
            response: ResourcePackResponseStatus::Completed,
            packs_to_download: vec![],
        };
        assert_eq!(
            ResourcePackClientResponse::decode(&resp.encode().unwrap()).unwrap(),
            resp
        );

        let rcr = RequestChunkRadius {
            chunk_radius: 8,
            max_chunk_radius: 16,
        };
        assert_eq!(RequestChunkRadius::decode(&rcr.encode()).unwrap(), rcr);
        assert_eq!(
            ChunkRadiusUpdated::decode(&ChunkRadiusUpdated { chunk_radius: 8 }.encode()).unwrap(),
            ChunkRadiusUpdated { chunk_radius: 8 }
        );
        assert_eq!(
            SetLocalPlayerAsInitialized::decode(
                &SetLocalPlayerAsInitialized {
                    entity_runtime_id: 99
                }
                .encode()
            )
            .unwrap()
            .entity_runtime_id,
            99
        );

        let pub_u = NetworkChunkPublisherUpdate {
            position: [0, 64, 0],
            radius: 128,
            saved_chunks: vec![[0, 0], [-1, 2]],
        };
        assert_eq!(
            NetworkChunkPublisherUpdate::decode(&pub_u.encode()).unwrap(),
            pub_u
        );

        let lc = LevelChunk {
            position: [-3, 7],
            dimension: 0,
            sub_chunk_count: SUBCHUNK_REQUEST_MODE_LIMITED,
            highest_sub_chunk: Some(19),
            cache_enabled: true,
            blob_hashes: vec![0xDEAD_BEEF_CAFE_BABE],
            raw_payload: vec![1, 2, 3, 4],
        };
        assert_eq!(LevelChunk::decode(&lc.encode()).unwrap(), lc);

        let corr_player = CorrectPlayerMovePrediction {
            prediction_type: 0,
            position: [1.5, 64.0, -2.5],
            delta: [0.0, -0.08, 0.0],
            vehicle_rotation: None,
            vehicle_angular_velocity: None,
            on_ground: false,
            tick: 42,
        };
        assert_eq!(
            CorrectPlayerMovePrediction::decode(&corr_player.encode()).unwrap(),
            corr_player
        );
        let corr_veh = CorrectPlayerMovePrediction {
            prediction_type: 1,
            vehicle_rotation: Some([90.0, 0.0]),
            vehicle_angular_velocity: Some(0.25),
            ..corr_player
        };
        assert_eq!(
            CorrectPlayerMovePrediction::decode(&corr_veh.encode()).unwrap(),
            corr_veh
        );
    }
}
