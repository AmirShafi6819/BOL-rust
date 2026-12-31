//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) movement input
//! (`PlayerAuthInput` `0x90`) and `StartGame` (`0x0B`) prefix codecs (`VER-004`).
//!
//! Pinned against `Sandertv/gophertunnel@e181313e71` and
//! `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`.

use crate::world_events::ensure_eof;
use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `StartGame` packet ID (`0x0B` / `11`).
pub const START_GAME_ID: u16 = 0x0B;
/// `PlayerAuthInput` packet ID (`0x90` / `144`).
pub const PLAYER_AUTH_INPUT_ID: u16 = 0x90;

/// Number of bits in Bedrock protocol `766` `PlayerAuthInput.InputData`.
pub const INPUT_FLAGS_BIT_LEN: usize = 65;

/// Verified `PlayerAuthInput` flag bit indices (`VER-004`).
pub mod input_flag {
    /// Player is holding jump (`6`).
    pub const JUMPING: u8 = 6;
    /// Player is sneaking (`8`).
    pub const SNEAKING: u8 = 8;
    /// Moving forward (`10`).
    pub const UP: u8 = 10;
    /// Moving backward (`11`).
    pub const DOWN: u8 = 11;
    /// Moving left (`12`).
    pub const LEFT: u8 = 12;
    /// Moving right (`13`).
    pub const RIGHT: u8 = 13;
    /// Player is sprinting (`20`).
    pub const SPRINTING: u8 = 20;
    /// Transition: started sprinting (`25`).
    pub const START_SPRINTING: u8 = 25;
    /// Transition: stopped sprinting (`26`).
    pub const STOP_SPRINTING: u8 = 26;
    /// Transition: started sneaking (`27`).
    pub const START_SNEAKING: u8 = 27;
    /// Transition: stopped sneaking (`28`).
    pub const STOP_SNEAKING: u8 = 28;
    /// Transition: started jumping (`31`).
    pub const START_JUMPING: u8 = 31;
    /// Client has applied a server teleport (`37`).
    pub const HANDLED_TELEPORT: u8 = 37;
    /// Gate for `ItemInteractionData` (`34`).
    pub const PERFORM_ITEM_INTERACTION: u8 = 34;
    /// Gate for `BlockActions` (`35`).
    pub const PERFORM_BLOCK_ACTIONS: u8 = 35;
    /// Gate for `ItemStackRequest` (`36`).
    pub const PERFORM_ITEM_STACK_REQUEST: u8 = 36;
    /// Gate for `PredictedVehicle` (`45`).
    pub const CLIENT_PREDICTED_VEHICLE: u8 = 45;
    /// Block breaking delay enabled (`48`).
    pub const BLOCK_BREAKING_DELAY_ENABLED: u8 = 48;
    /// Player hit horizontal obstacle (`49`).
    pub const HORIZONTAL_COLLISION: u8 = 49;
    /// Player hit vertical obstacle (`50`).
    pub const VERTICAL_COLLISION: u8 = 50;
}

/// 65-bit LEB128 bitset used by `PlayerAuthInput.InputData` in protocol `766`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputFlags65 {
    /// Low 64 bits (`0..=63`).
    pub low: u64,
    /// Bit `64`.
    pub high_bit64: bool,
}

impl InputFlags65 {
    /// Sets a flag bit (`0..=64`).
    pub fn set(&mut self, bit: u8) {
        if bit < 64 {
            self.low |= 1u64 << bit;
        } else if bit == 64 {
            self.high_bit64 = true;
        }
    }

    /// Returns whether `bit` (`0..=64`) is set.
    #[must_use]
    pub const fn has(self, bit: u8) -> bool {
        if bit < 64 {
            (self.low & (1u64 << bit)) != 0
        } else if bit == 64 {
            self.high_bit64
        } else {
            false
        }
    }

    /// Encodes as minimal unsigned 7-bit LEB128 (1..=10 bytes).
    pub fn encode(self, w: &mut ByteWriter) {
        let mut low = self.low;
        let mut high = u8::from(self.high_bit64);
        loop {
            let mut byte = (low & 0x7F) as u8;
            low = (low >> 7) | (u64::from(high & 0x7F) << 57);
            high >>= 7;
            if low != 0 || high != 0 {
                byte |= 0x80;
            }
            w.write_u8(byte);
            if low == 0 && high == 0 {
                break;
            }
        }
    }

    /// Decodes a 65-bit LEB128 bitset (1..=10 bytes, rejecting bits >= 65).
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let mut out = Self::default();
        for i in 0..10 {
            let b = r.read_u8()?;
            let data = b & 0x7F;
            let shift = i * 7;
            if i == 9 {
                // Only bits 63 (0x01) and 64 (0x02) are valid in byte 9.
                if (data & !0x03) != 0 || (b & 0x80) != 0 {
                    return Err(ProtocolError::InvalidLoginPayload(
                        "InputFlags65 exceeded 65 bits",
                    ));
                }
                if (data & 0x01) != 0 {
                    out.low |= 1u64 << 63;
                }
                if (data & 0x02) != 0 {
                    out.high_bit64 = true;
                }
                return Ok(out);
            }
            out.low |= u64::from(data) << shift;
            if (b & 0x80) == 0 {
                return Ok(out);
            }
        }
        Err(ProtocolError::InvalidLoginPayload(
            "InputFlags65 exceeded 10 bytes",
        ))
    }
}

/// Leading fields of `StartGame` (`0x0B`) needed to capture authoritative player
/// runtime identity and initial spawn pose (`VER-004`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartGamePrefix {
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
}

impl StartGamePrefix {
    /// Decodes the leading 6 fields of a `StartGame` (`0x0B`) packet without
    /// requiring full registry-table parsing.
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
            return Err(ProtocolError::InvalidLoginPayload(
                "non-finite float in StartGamePrefix",
            ));
        }
        Ok(Self {
            entity_unique_id,
            entity_runtime_id,
            player_game_mode,
            player_position,
            pitch,
            yaw,
        })
    }

    /// Encodes this prefix (primarily for tests/loopback fixtures).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::new();
        PacketHeader::simple(START_GAME_ID)
            .expect("valid id")
            .encode(&mut w);
        w.write_var_i64(self.entity_unique_id);
        w.write_var_u64(self.entity_runtime_id);
        w.write_var_i32(self.player_game_mode);
        for v in self.player_position {
            w.write_f32_le(v);
        }
        w.write_f32_le(self.pitch);
        w.write_f32_le(self.yaw);
        w.into_bytes()
    }
}

/// Core `PlayerAuthInput` (`0x90`, C->S, protocol `766`) packet for non-vehicle
/// movement frames (without embedded `ItemInteractionData`/`ItemStackRequest`/`BlockActions`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAuthInput {
    /// Pitch angle (`f32 LE`).
    pub pitch: f32,
    /// Yaw angle (`f32 LE`).
    pub yaw: f32,
    /// Predicted player position (`Vec3f`).
    pub position: [f32; 3],
    /// Movement input vector `(strafe, forward)` (`Vec2f`).
    pub move_vector: [f32; 2],
    /// Head yaw angle (`f32 LE`).
    pub head_yaw: f32,
    /// 65-bit input flag set.
    pub input_data: InputFlags65,
    /// Input mode (`1` = Mouse/Keyboard, `2` = Touch, `3` = GamePad).
    pub input_mode: u32,
    /// Play mode (`0` = Normal).
    pub play_mode: u32,
    /// Interaction model (`0` = Touch, `1` = Crosshair, `2` = Classic).
    pub interaction_model: u32,
    /// Interaction pitch/yaw (`Vec2f`).
    pub interact_rotation: [f32; 2],
    /// Client simulation tick (`VarUInt64`).
    pub tick: u64,
    /// Position delta from previous tick (`Vec3f`).
    pub delta: [f32; 3],
    /// Analog move vector (`Vec2f`).
    pub analogue_move_vector: [f32; 2],
    /// Camera orientation unit vector (`Vec3f`).
    pub camera_orientation: [f32; 3],
    /// Raw unscaled move vector (`Vec2f`).
    pub raw_move_vector: [f32; 2],
}

impl PlayerAuthInput {
    /// Encodes a pure-movement `PlayerAuthInput` (`0x90`) packet.
    ///
    /// Rejects packets carrying conditional payload gate flags (`34`, `35`, `36`, `45`)
    /// so incomplete frames are never silently emitted.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.input_data.has(input_flag::PERFORM_ITEM_INTERACTION)
            || self.input_data.has(input_flag::PERFORM_BLOCK_ACTIONS)
            || self.input_data.has(input_flag::PERFORM_ITEM_STACK_REQUEST)
            || self.input_data.has(input_flag::CLIENT_PREDICTED_VEHICLE)
        {
            return Err(ProtocolError::InvalidStateTransition(
                "conditional PlayerAuthInput payloads require dedicated encoder",
            ));
        }
        let all_finite = self.pitch.is_finite()
            && self.yaw.is_finite()
            && self.head_yaw.is_finite()
            && self.position.iter().all(|v| v.is_finite())
            && self.move_vector.iter().all(|v| v.is_finite())
            && self.interact_rotation.iter().all(|v| v.is_finite())
            && self.delta.iter().all(|v| v.is_finite())
            && self.analogue_move_vector.iter().all(|v| v.is_finite())
            && self.camera_orientation.iter().all(|v| v.is_finite())
            && self.raw_move_vector.iter().all(|v| v.is_finite());
        if !all_finite {
            return Err(ProtocolError::InvalidLoginPayload(
                "non-finite float in PlayerAuthInput",
            ));
        }
        let mut w = ByteWriter::new();
        PacketHeader::simple(PLAYER_AUTH_INPUT_ID)
            .expect("valid id")
            .encode(&mut w);
        w.write_f32_le(self.pitch);
        w.write_f32_le(self.yaw);
        for v in self.position {
            w.write_f32_le(v);
        }
        for v in self.move_vector {
            w.write_f32_le(v);
        }
        w.write_f32_le(self.head_yaw);
        self.input_data.encode(&mut w);
        w.write_var_u32(self.input_mode);
        w.write_var_u32(self.play_mode);
        w.write_var_u32(self.interaction_model);
        for v in self.interact_rotation {
            w.write_f32_le(v);
        }
        w.write_var_u64(self.tick);
        for v in self.delta {
            w.write_f32_le(v);
        }
        for v in self.analogue_move_vector {
            w.write_f32_le(v);
        }
        for v in self.camera_orientation {
            w.write_f32_le(v);
        }
        for v in self.raw_move_vector {
            w.write_f32_le(v);
        }
        Ok(w.into_bytes())
    }

    /// Decodes a pure-movement `PlayerAuthInput` (`0x90`) packet, rejecting non-finite
    /// floats or conditional payload flags (`34`, `35`, `36`, `45`).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let hdr = PacketHeader::decode(&mut r)?;
        if hdr.packet_id != PLAYER_AUTH_INPUT_ID {
            return Err(ProtocolError::UnexpectedPacketId {
                expected: PLAYER_AUTH_INPUT_ID,
                actual: hdr.packet_id,
            });
        }
        let pitch = r.read_f32_le()?;
        let yaw = r.read_f32_le()?;
        let position = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        let move_vector = [r.read_f32_le()?, r.read_f32_le()?];
        let head_yaw = r.read_f32_le()?;
        let input_data = InputFlags65::decode(&mut r)?;
        let input_mode = r.read_var_u32()?;
        let play_mode = r.read_var_u32()?;
        let interaction_model = r.read_var_u32()?;
        let interact_rotation = [r.read_f32_le()?, r.read_f32_le()?];
        let tick = r.read_var_u64()?;
        let delta = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        if input_data.has(input_flag::PERFORM_ITEM_INTERACTION)
            || input_data.has(input_flag::PERFORM_BLOCK_ACTIONS)
            || input_data.has(input_flag::PERFORM_ITEM_STACK_REQUEST)
            || input_data.has(input_flag::CLIENT_PREDICTED_VEHICLE)
        {
            return Err(ProtocolError::InvalidStateTransition(
                "conditional PlayerAuthInput payloads not yet decoded",
            ));
        }
        let analogue_move_vector = [r.read_f32_le()?, r.read_f32_le()?];
        let camera_orientation = [r.read_f32_le()?, r.read_f32_le()?, r.read_f32_le()?];
        let raw_move_vector = [r.read_f32_le()?, r.read_f32_le()?];
        let all_finite = pitch.is_finite()
            && yaw.is_finite()
            && head_yaw.is_finite()
            && position.iter().all(|v| v.is_finite())
            && move_vector.iter().all(|v| v.is_finite())
            && interact_rotation.iter().all(|v| v.is_finite())
            && delta.iter().all(|v| v.is_finite())
            && analogue_move_vector.iter().all(|v| v.is_finite())
            && camera_orientation.iter().all(|v| v.is_finite())
            && raw_move_vector.iter().all(|v| v.is_finite());
        if !all_finite {
            return Err(ProtocolError::InvalidLoginPayload(
                "non-finite float in PlayerAuthInput",
            ));
        }
        ensure_eof(&r)?;
        Ok(Self {
            pitch,
            yaw,
            position,
            move_vector,
            head_yaw,
            input_data,
            input_mode,
            play_mode,
            interaction_model,
            interact_rotation,
            tick,
            delta,
            analogue_move_vector,
            camera_orientation,
            raw_move_vector,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_flags_65_bit_roundtrip() {
        let mut flags = InputFlags65::default();
        flags.set(input_flag::JUMPING);
        flags.set(input_flag::UP);
        flags.set(input_flag::VERTICAL_COLLISION);
        flags.set(64);
        let mut w = ByteWriter::new();
        flags.encode(&mut w);
        assert_eq!(w.len(), 10);
        let mut r = ByteReader::new(w.as_bytes());
        let dec = InputFlags65::decode(&mut r).unwrap();
        assert_eq!(dec, flags);
        assert!(dec.has(64));
        assert!(!dec.has(input_flag::SNEAKING));
    }

    #[test]
    fn start_game_prefix_and_player_auth_input_roundtrip() {
        let sg = StartGamePrefix {
            entity_unique_id: -42,
            entity_runtime_id: 12345,
            player_game_mode: 0,
            player_position: [12.5, 70.0, -3.25],
            pitch: 10.0,
            yaw: -90.0,
        };
        assert_eq!(StartGamePrefix::decode(&sg.encode()).unwrap(), sg);

        let mut flags = InputFlags65::default();
        flags.set(input_flag::UP);
        flags.set(input_flag::SPRINTING);
        let pai = PlayerAuthInput {
            pitch: 5.0,
            yaw: 45.0,
            position: [1.0, 64.0, 2.0],
            move_vector: [0.0, 1.0],
            head_yaw: 45.0,
            input_data: flags,
            input_mode: 1,
            play_mode: 0,
            interaction_model: 2,
            interact_rotation: [5.0, 45.0],
            tick: 77,
            delta: [0.1, -0.0784, 0.1],
            analogue_move_vector: [0.0, 1.0],
            camera_orientation: [0.0, 0.0, 1.0],
            raw_move_vector: [0.0, 1.0],
        };
        let encoded = pai.encode().unwrap();
        assert_eq!(PlayerAuthInput::decode(&encoded).unwrap(), pai);
    }

    #[test]
    fn player_auth_input_rejects_non_finite_encode_and_trailing_decode() {
        let mut flags = InputFlags65::default();
        flags.set(input_flag::UP);
        let pai = PlayerAuthInput {
            pitch: 5.0,
            yaw: 45.0,
            position: [1.0, 64.0, 2.0],
            move_vector: [0.0, 1.0],
            head_yaw: 45.0,
            input_data: flags,
            input_mode: 1,
            play_mode: 0,
            interaction_model: 2,
            interact_rotation: [5.0, 45.0],
            tick: 77,
            delta: [0.1, -0.0784, 0.1],
            analogue_move_vector: [0.0, 1.0],
            camera_orientation: [0.0, 0.0, 1.0],
            raw_move_vector: [0.0, 1.0],
        };
        let encoded = pai.encode().unwrap();
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(PlayerAuthInput::decode(&trailing).is_err());
        for bad in [
            PlayerAuthInput {
                pitch: f32::NAN,
                ..pai
            },
            PlayerAuthInput {
                position: [0.0, f32::INFINITY, 0.0],
                ..pai
            },
        ] {
            assert!(matches!(
                bad.encode(),
                Err(ProtocolError::InvalidLoginPayload(
                    "non-finite float in PlayerAuthInput"
                ))
            ));
        }
    }
}
