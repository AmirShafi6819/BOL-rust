//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) entity/actor
//! lifecycle, movement, motion, and animation packet codecs.
//!
//! Pinned against `Sandertv/gophertunnel@e181313e71` and
//! `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`.

use crate::Result;
use crate::world_events::{
    ensure_eof, read_expected_header, read_finite_f32_le, read_vec3, write_header, write_vec3,
};

/// `RemoveActor` packet ID (`0x0E` / `14`).
pub const REMOVE_ACTOR_ID: u16 = 0x0E;
/// `MoveActorAbsolute` packet ID (`0x12` / `18`).
pub const MOVE_ACTOR_ABSOLUTE_ID: u16 = 0x12;
/// `SetActorMotion` packet ID (`0x28` / `40`).
pub const SET_ACTOR_MOTION_ID: u16 = 0x28;
/// `Animate` packet ID (`0x2C` / `44`).
pub const ANIMATE_ID: u16 = 0x2C;

/// `MoveActorAbsolute` flag bits (`0x12`).
pub mod move_actor_flag {
    /// Actor is on the ground.
    pub const ON_GROUND: u8 = 0x01;
    /// Actor teleported to the target position.
    pub const TELEPORT: u8 = 0x02;
    /// Force move even if the actor is the local player.
    pub const FORCE_MOVE_LOCAL_ENTITY: u8 = 0x04;
}

/// `Animate` action type constants (`0x2C`).
pub mod animate_action {
    /// Swing main hand arm (`1`).
    pub const SWING_ARM: i32 = 1;
    /// Stop sleeping (`3`).
    pub const STOP_SLEEP: i32 = 3;
    /// Critical hit particles (`4`).
    pub const CRITICAL_HIT: i32 = 4;
    /// Magic/enchanted critical hit particles (`5`).
    pub const MAGIC_CRITICAL_HIT: i32 = 5;
    /// Boat right oar animation (`128`, includes `boat_rowing_time`).
    pub const ROW_RIGHT: i32 = 128;
    /// Boat left oar animation (`129`, includes `boat_rowing_time`).
    pub const ROW_LEFT: i32 = 129;
}

/// `RemoveActor` (`0x0E`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveActor {
    /// Unique entity ID to remove (`VarInt64`).
    pub entity_unique_id: i64,
}

impl RemoveActor {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(REMOVE_ACTOR_ID);
        w.write_var_i64(self.entity_unique_id);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, REMOVE_ACTOR_ID)?;
        let entity_unique_id = r.read_var_i64()?;
        ensure_eof(&r)?;
        Ok(Self { entity_unique_id })
    }
}

/// `MoveActorAbsolute` (`0x12`, S->C / C->S, protocol `766`).
///
/// Angles are wire `ByteFloat`s where `angle_deg = raw_byte * (360.0 / 256.0)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveActorAbsolute {
    /// Entity runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Flags bitfield (see [`move_actor_flag`]).
    pub flags: u8,
    /// Absolute world position (`Vec3` in `f32 LE`).
    pub position: [f32; 3],
    /// Quantized pitch (`u8` `ByteFloat`).
    pub pitch_byte: u8,
    /// Quantized yaw (`u8` `ByteFloat`).
    pub yaw_byte: u8,
    /// Quantized head yaw (`u8` `ByteFloat`).
    pub head_yaw_byte: u8,
}

impl MoveActorAbsolute {
    /// Converts a wire `ByteFloat` rotation byte to degrees (`[0.0, 360.0)`).
    #[must_use]
    pub fn byte_to_degrees(b: u8) -> f32 {
        f32::from(b) * (360.0 / 256.0)
    }

    /// Converts degrees to a wire `ByteFloat` rotation byte, wrapping modulo `256`.
    #[must_use]
    pub fn degrees_to_byte(deg: f32) -> u8 {
        if !deg.is_finite() {
            return 0;
        }
        (((deg.rem_euclid(360.0)) * (256.0 / 360.0)).round() as i32).rem_euclid(256) as u8
    }

    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(MOVE_ACTOR_ABSOLUTE_ID);
        w.write_var_u64(self.entity_runtime_id);
        w.write_u8(self.flags);
        write_vec3(&mut w, self.position);
        w.write_u8(self.pitch_byte);
        w.write_u8(self.yaw_byte);
        w.write_u8(self.head_yaw_byte);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, MOVE_ACTOR_ABSOLUTE_ID)?;
        let entity_runtime_id = r.read_var_u64()?;
        let flags = r.read_u8()?;
        let position = read_vec3(&mut r)?;
        let pitch_byte = r.read_u8()?;
        let yaw_byte = r.read_u8()?;
        let head_yaw_byte = r.read_u8()?;
        ensure_eof(&r)?;
        Ok(Self {
            entity_runtime_id,
            flags,
            position,
            pitch_byte,
            yaw_byte,
            head_yaw_byte,
        })
    }
}

/// `SetActorMotion` (`0x28`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetActorMotion {
    /// Entity runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Motion velocity vector (`Vec3` in `f32 LE`).
    pub velocity: [f32; 3],
    /// Server/client tick (`VarUInt64`).
    pub tick: u64,
}

impl SetActorMotion {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(SET_ACTOR_MOTION_ID);
        w.write_var_u64(self.entity_runtime_id);
        write_vec3(&mut w, self.velocity);
        w.write_var_u64(self.tick);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SET_ACTOR_MOTION_ID)?;
        let entity_runtime_id = r.read_var_u64()?;
        let velocity = read_vec3(&mut r)?;
        let tick = r.read_var_u64()?;
        ensure_eof(&r)?;
        Ok(Self {
            entity_runtime_id,
            velocity,
            tick,
        })
    }
}

/// `Animate` (`0x2C`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animate {
    /// Action type (`VarInt32`; see [`animate_action`]).
    pub action_type: i32,
    /// Entity runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Boat rowing time (`f32 LE`), encoded only when `(action_type & 0x80) != 0`.
    pub boat_rowing_time: Option<f32>,
}

impl Animate {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(ANIMATE_ID);
        w.write_var_i32(self.action_type);
        w.write_var_u64(self.entity_runtime_id);
        if (self.action_type & 0x80) != 0 {
            w.write_f32_le(self.boat_rowing_time.unwrap_or(0.0));
        }
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, ANIMATE_ID)?;
        let action_type = r.read_var_i32()?;
        let entity_runtime_id = r.read_var_u64()?;
        let boat_rowing_time = if (action_type & 0x80) != 0 {
            Some(read_finite_f32_le(&mut r)?)
        } else {
            None
        };
        ensure_eof(&r)?;
        Ok(Self {
            action_type,
            entity_runtime_id,
            boat_rowing_time,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rowing_requires_finite_time_and_combat_actions_omit_it() {
        for action_type in [animate_action::ROW_LEFT, animate_action::ROW_RIGHT] {
            let row = Animate {
                action_type,
                entity_runtime_id: u64::MAX,
                boat_rowing_time: Some(1.25),
            };
            let bytes = row.encode();
            assert_eq!(Animate::decode(&bytes).unwrap(), row);
            for length in 0..bytes.len() {
                assert!(Animate::decode(&bytes[..length]).is_err());
            }
            assert!(
                Animate::decode(
                    &Animate {
                        boat_rowing_time: Some(f32::NAN),
                        ..row
                    }
                    .encode()
                )
                .is_err()
            );
        }
        for action_type in [
            animate_action::CRITICAL_HIT,
            animate_action::MAGIC_CRITICAL_HIT,
        ] {
            let event = Animate {
                action_type,
                entity_runtime_id: 9,
                boat_rowing_time: None,
            };
            let mut bytes = event.encode();
            assert_eq!(Animate::decode(&bytes).unwrap(), event);
            bytes.extend([0; 4]);
            assert!(Animate::decode(&bytes).is_err());
        }
    }

    #[test]
    fn actor_rotation_roundtrips_all_byte_values_and_full_turns() {
        for byte in 0..=u8::MAX {
            let degrees = MoveActorAbsolute::byte_to_degrees(byte);
            for turn in [-360., 0., 360.] {
                assert_eq!(MoveActorAbsolute::degrees_to_byte(degrees + turn), byte);
            }
        }
    }
}
