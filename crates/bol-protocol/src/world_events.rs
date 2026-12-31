//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) world, time,
//! block-update, event, sound, and particle packet codecs.
//!
//! Pinned against `Sandertv/gophertunnel@e181313e71` and
//! `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`.

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `SetTime` packet ID (`0x0A` / `10`).
pub const SET_TIME_ID: u16 = 0x0A;
/// `UpdateBlock` packet ID (`0x15` / `21`).
pub const UPDATE_BLOCK_ID: u16 = 0x15;
/// `LevelEvent` packet ID (`0x19` / `25`).
pub const LEVEL_EVENT_ID: u16 = 0x19;
/// `PlaySound` packet ID (`0x56` / `86`).
pub const PLAY_SOUND_ID: u16 = 0x56;
/// `StopSound` packet ID (`0x57` / `87`).
pub const STOP_SOUND_ID: u16 = 0x57;
/// `SpawnParticleEffect` packet ID (`0x76` / `118`).
pub const SPAWN_PARTICLE_EFFECT_ID: u16 = 0x76;

const MAX_IDENTIFIER_BYTES: usize = 512;
const MAX_MOLANG_JSON_BYTES: usize = 65_536;

/// `UpdateBlock` flag bits (`0x15`).
pub mod update_block_flag {
    /// Update neighboring blocks.
    pub const NEIGHBOURS: u32 = 0x01;
    /// Broadcast update over the network.
    pub const NETWORK: u32 = 0x02;
    /// Skip client graphic update.
    pub const NO_GRAPHICS: u32 = 0x04;
    /// High-priority update.
    pub const PRIORITY: u32 = 0x08;
}

pub(crate) fn write_header(packet_id: u16) -> ByteWriter {
    let mut w = ByteWriter::new();
    PacketHeader::simple(packet_id)
        .expect("valid packet id")
        .encode(&mut w);
    w
}

pub(crate) fn read_expected_header<'a>(bytes: &'a [u8], expected: u16) -> Result<ByteReader<'a>> {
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

/// Reads a little-endian `f32`, rejecting `NaN` and `±inf`.
pub(crate) fn read_finite_f32_le(r: &mut ByteReader<'_>) -> Result<f32> {
    let v = r.read_f32_le()?;
    if !v.is_finite() {
        return Err(ProtocolError::InvalidPacketPayload("non-finite float"));
    }
    Ok(v)
}

/// Ensures no trailing bytes remain after decoding a packet.
pub(crate) fn ensure_eof(r: &ByteReader<'_>) -> Result<()> {
    if !r.is_empty() {
        return Err(ProtocolError::InvalidPacketPayload(
            "unexpected trailing bytes in packet",
        ));
    }
    Ok(())
}

/// Encodes a Bedrock `Vec3` (`f32 LE` x, y, z).
pub(crate) fn write_vec3(w: &mut ByteWriter, v: [f32; 3]) {
    w.write_f32_le(v[0]);
    w.write_f32_le(v[1]);
    w.write_f32_le(v[2]);
}

/// Decodes a Bedrock `Vec3` (`f32 LE` x, y, z), rejecting `NaN` and `±inf`.
pub(crate) fn read_vec3(r: &mut ByteReader<'_>) -> Result<[f32; 3]> {
    Ok([
        read_finite_f32_le(r)?,
        read_finite_f32_le(r)?,
        read_finite_f32_le(r)?,
    ])
}

/// Bedrock unsigned-Y block position (`UBlockPos`: `VarInt32` x, `VarUInt32` y, `VarInt32` z).
///
/// Bedrock encodes `y` as a bitcast `u32` (so negative world Y values wrap in `u32` wire form).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UBlockPos {
    /// Block X coordinate.
    pub x: i32,
    /// Block Y coordinate (encoded as bitcast `u32` on the wire).
    pub y: i32,
    /// Block Z coordinate.
    pub z: i32,
}

impl UBlockPos {
    /// Constructs a new block position.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Encodes `UBlockPos` into `w`.
    pub fn encode(self, w: &mut ByteWriter) {
        w.write_var_i32(self.x);
        w.write_var_u32(self.y as u32);
        w.write_var_i32(self.z);
    }

    /// Decodes `UBlockPos` from `r`.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            x: r.read_var_i32()?,
            y: r.read_var_u32()? as i32,
            z: r.read_var_i32()?,
        })
    }
}

/// `SetTime` (`0x0A`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetTime {
    /// World time in ticks (`VarInt32`).
    pub time: i32,
}

impl SetTime {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(SET_TIME_ID);
        w.write_var_i32(self.time);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SET_TIME_ID)?;
        let time = r.read_var_i32()?;
        ensure_eof(&r)?;
        Ok(Self { time })
    }
}

/// `UpdateBlock` (`0x15`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateBlock {
    /// Target block position.
    pub position: UBlockPos,
    /// Runtime ID of the new block state.
    pub new_block_runtime_id: u32,
    /// Update flags (see [`update_block_flag`]).
    pub flags: u32,
    /// Storage layer (`0` = normal, `1` = liquid).
    pub layer: u32,
}

impl UpdateBlock {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(UPDATE_BLOCK_ID);
        self.position.encode(&mut w);
        w.write_var_u32(self.new_block_runtime_id);
        w.write_var_u32(self.flags);
        w.write_var_u32(self.layer);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, UPDATE_BLOCK_ID)?;
        let position = UBlockPos::decode(&mut r)?;
        let new_block_runtime_id = r.read_var_u32()?;
        let flags = r.read_var_u32()?;
        let layer = r.read_var_u32()?;
        ensure_eof(&r)?;
        Ok(Self {
            position,
            new_block_runtime_id,
            flags,
            layer,
        })
    }
}

/// `LevelEvent` (`0x19`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelEvent {
    /// Event identifier (`VarInt32`; bit `0x4000` marks legacy particles).
    pub event_type: i32,
    /// Event position (`Vec3` in `f32 LE`).
    pub position: [f32; 3],
    /// Event-specific payload (`VarInt32`).
    pub event_data: i32,
}

impl LevelEvent {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(LEVEL_EVENT_ID);
        w.write_var_i32(self.event_type);
        write_vec3(&mut w, self.position);
        w.write_var_i32(self.event_data);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, LEVEL_EVENT_ID)?;
        let event_type = r.read_var_i32()?;
        let position = read_vec3(&mut r)?;
        let event_data = r.read_var_i32()?;
        ensure_eof(&r)?;
        Ok(Self {
            event_type,
            position,
            event_data,
        })
    }
}

/// `PlaySound` (`0x56`, S->C, protocol `766`).
///
/// The wire encodes sound position as a `UBlockPos` scaled by `8` (`1/8`-block precision).
/// This struct stores the exact raw scaled coordinates so round-trips are lossless.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaySound {
    /// Sound event identifier (e.g. `"random.pop"`).
    pub sound_name: String,
    /// Raw `UBlockPos` position scaled by `8`.
    pub scaled_position: UBlockPos,
    /// Playback volume (`f32 LE`).
    pub volume: f32,
    /// Playback pitch (`f32 LE`).
    pub pitch: f32,
}

impl PlaySound {
    /// Converts the wire-scaled position (`×8`) into world-space coordinates.
    #[must_use]
    pub fn world_position(&self) -> [f32; 3] {
        [
            self.scaled_position.x as f32 / 8.0,
            self.scaled_position.y as f32 / 8.0,
            self.scaled_position.z as f32 / 8.0,
        ]
    }

    /// Quantizes world-space coordinates into a wire `UBlockPos` scaled by `8` (`1/8`-block grid).
    #[must_use]
    pub fn scale_position(pos: [f32; 3]) -> UBlockPos {
        UBlockPos::new(
            (pos[0] * 8.0).round() as i32,
            (pos[1] * 8.0).round() as i32,
            (pos[2] * 8.0).round() as i32,
        )
    }

    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !self.volume.is_finite() || !self.pitch.is_finite() {
            return Err(ProtocolError::InvalidPacketPayload(
                "non-finite audio playback parameters",
            ));
        }
        if self.sound_name.len() > MAX_IDENTIFIER_BYTES {
            return Err(ProtocolError::InvalidPacketPayload(
                "PlaySound sound_name too long",
            ));
        }
        let mut w = write_header(PLAY_SOUND_ID);
        w.write_string_var(&self.sound_name);
        self.scaled_position.encode(&mut w);
        w.write_f32_le(self.volume);
        w.write_f32_le(self.pitch);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, PLAY_SOUND_ID)?;
        let sound_name = r.read_string_var(MAX_IDENTIFIER_BYTES)?.to_owned();
        let scaled_position = UBlockPos::decode(&mut r)?;
        let volume = read_finite_f32_le(&mut r)?;
        let pitch = read_finite_f32_le(&mut r)?;
        ensure_eof(&r)?;
        Ok(Self {
            sound_name,
            scaled_position,
            volume,
            pitch,
        })
    }
}

/// `StopSound` (`0x57`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopSound {
    /// Sound event identifier to stop (empty if `stop_all`).
    pub sound_name: String,
    /// If `true`, stop all playing sounds.
    pub stop_all: bool,
    /// Legacy music stop flag.
    pub stop_music_legacy: bool,
}

impl StopSound {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.sound_name.len() > MAX_IDENTIFIER_BYTES {
            return Err(ProtocolError::InvalidPacketPayload(
                "StopSound sound_name too long",
            ));
        }
        let mut w = write_header(STOP_SOUND_ID);
        w.write_string_var(&self.sound_name);
        w.write_bool(self.stop_all);
        w.write_bool(self.stop_music_legacy);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, STOP_SOUND_ID)?;
        let sound_name = r.read_string_var(MAX_IDENTIFIER_BYTES)?.to_owned();
        let stop_all = r.read_bool()?;
        let stop_music_legacy = r.read_bool()?;
        ensure_eof(&r)?;
        Ok(Self {
            sound_name,
            stop_all,
            stop_music_legacy,
        })
    }
}

/// `SpawnParticleEffect` (`0x76`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnParticleEffect {
    /// Dimension ID (`0` Overworld, `1` Nether, `2` End).
    pub dimension: u8,
    /// Entity unique ID to attach to (`-1` if unattached).
    pub entity_unique_id: i64,
    /// Position (relative to entity if `entity_unique_id != -1`).
    pub position: [f32; 3],
    /// Particle effect identifier string.
    pub particle_name: String,
    /// Optional Molang variables JSON payload.
    pub molang_variables_json: Option<String>,
}

impl SpawnParticleEffect {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !self.position.iter().all(|v| v.is_finite()) {
            return Err(ProtocolError::InvalidPacketPayload(
                "non-finite particle coordinates",
            ));
        }
        if self.particle_name.len() > MAX_IDENTIFIER_BYTES {
            return Err(ProtocolError::InvalidPacketPayload(
                "SpawnParticleEffect particle_name too long",
            ));
        }
        if let Some(json) = &self.molang_variables_json
            && json.len() > MAX_MOLANG_JSON_BYTES
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "SpawnParticleEffect molang_variables_json too long",
            ));
        }
        let mut w = write_header(SPAWN_PARTICLE_EFFECT_ID);
        w.write_u8(self.dimension);
        w.write_var_i64(self.entity_unique_id);
        write_vec3(&mut w, self.position);
        w.write_string_var(&self.particle_name);
        match &self.molang_variables_json {
            Some(json) => {
                w.write_bool(true);
                w.write_string_var(json);
            }
            None => w.write_bool(false),
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SPAWN_PARTICLE_EFFECT_ID)?;
        let dimension = r.read_u8()?;
        let entity_unique_id = r.read_var_i64()?;
        let position = read_vec3(&mut r)?;
        let particle_name = r.read_string_var(MAX_IDENTIFIER_BYTES)?.to_owned();
        let has_molang = r.read_bool()?;
        let molang_variables_json = if has_molang {
            Some(r.read_string_var(MAX_MOLANG_JSON_BYTES)?.to_owned())
        } else {
            None
        };
        ensure_eof(&r)?;
        Ok(Self {
            dimension,
            entity_unique_id,
            position,
            particle_name,
            molang_variables_json,
        })
    }
}
