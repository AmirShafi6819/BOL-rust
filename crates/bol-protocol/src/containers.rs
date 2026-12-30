//! Protocol-766 container open/close and property update packets.
//!
//! Layouts are pinned to `pmmp/BedrockProtocol` tag
//! `35.0.3+bedrock-1.21.50` (`c4d62581cb62d29ec426914c6b4d7e0ff835da9c`):
//! `ContainerOpenPacket` (`0x2E`), `ContainerClosePacket` (`0x2F`), and
//! `ContainerSetDataPacket` (`0x33`).

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `ContainerOpen` packet ID (`0x2E` / `46`, S->C).
pub const CONTAINER_OPEN_ID: u16 = 0x2E;
/// `ContainerClose` packet ID (`0x2F` / `47`, both directions).
pub const CONTAINER_CLOSE_ID: u16 = 0x2F;
/// `ContainerSetData` packet ID (`0x33` / `51`, S->C).
pub const CONTAINER_SET_DATA_ID: u16 = 0x33;

/// Furnace smelt progress property (`ContainerSetData`).
pub const CONTAINER_DATA_FURNACE_SMELT_PROGRESS: i32 = 0;
/// Furnace remaining fuel burn time property.
pub const CONTAINER_DATA_FURNACE_REMAINING_FUEL_TIME: i32 = 1;
/// Furnace maximum fuel burn time property.
pub const CONTAINER_DATA_FURNACE_MAX_FUEL_TIME: i32 = 2;
/// Furnace stored experience property.
pub const CONTAINER_DATA_FURNACE_STORED_XP: i32 = 3;
/// Furnace fuel auxiliary property.
pub const CONTAINER_DATA_FURNACE_FUEL_AUX: i32 = 4;
/// Brewing stand brew time property.
pub const CONTAINER_DATA_BREWING_BREW_TIME: i32 = 0;
/// Brewing stand fuel amount property.
pub const CONTAINER_DATA_BREWING_FUEL_AMOUNT: i32 = 1;
/// Brewing stand total fuel property.
pub const CONTAINER_DATA_BREWING_FUEL_TOTAL: i32 = 2;

/// Block position encoded with signed `VarInt` X/Z and unsigned `VarUInt` Y.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPosition {
    /// Block X coordinate.
    pub x: i32,
    /// Block Y coordinate (wire uses unsigned VarUInt holding two's-complement bits).
    pub y: i32,
    /// Block Z coordinate.
    pub z: i32,
}

impl BlockPosition {
    /// Creates a block position.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Encodes a block position.
    pub fn encode(&self, w: &mut ByteWriter) {
        w.write_var_i32(self.x);
        w.write_var_u32(self.y as u32);
        w.write_var_i32(self.z);
    }

    /// Decodes a block position.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let x = r.read_var_i32()?;
        let y = r.read_var_u32()? as i32;
        let z = r.read_var_i32()?;
        Ok(Self { x, y, z })
    }
}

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

fn ensure_exhausted(r: &ByteReader<'_>) -> Result<()> {
    if r.remaining() != 0 {
        return Err(ProtocolError::InvalidContainerPayload(
            "trailing bytes after payload",
        ));
    }
    Ok(())
}

/// `ContainerOpen` packet (`0x2E`, S->C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerOpen {
    /// Window ID (`u8`).
    pub window_id: u8,
    /// Container window type (`u8`; legacy `ContainerIds`/window type IDs).
    pub window_type: u8,
    /// Block position for block containers (`(0, 0, 0)` for entity inventories).
    pub block_position: BlockPosition,
    /// Actor unique ID for entity inventories (`-1` for block containers, `VarLong`).
    pub actor_unique_id: i64,
}

impl ContainerOpen {
    /// Creates a block-container open packet (`actor_unique_id = -1`).
    #[must_use]
    pub const fn block_inventory(
        window_id: u8,
        window_type: u8,
        block_position: BlockPosition,
    ) -> Self {
        Self {
            window_id,
            window_type,
            block_position,
            actor_unique_id: -1,
        }
    }

    /// Creates an entity-container open packet with zero block position.
    #[must_use]
    pub const fn entity_inventory(window_id: u8, window_type: u8, actor_unique_id: i64) -> Self {
        Self {
            window_id,
            window_type,
            block_position: BlockPosition::new(0, 0, 0),
            actor_unique_id,
        }
    }

    /// Encodes this packet including its packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CONTAINER_OPEN_ID);
        w.write_u8(self.window_id);
        w.write_u8(self.window_type);
        self.block_position.encode(&mut w);
        w.write_var_i64(self.actor_unique_id);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CONTAINER_OPEN_ID)?;
        let window_id = r.read_u8()?;
        let window_type = r.read_u8()?;
        let block_position = BlockPosition::decode(&mut r)?;
        let actor_unique_id = r.read_var_i64()?;
        ensure_exhausted(&r)?;
        Ok(Self {
            window_id,
            window_type,
            block_position,
            actor_unique_id,
        })
    }
}

/// `ContainerClose` packet (`0x2F`, both directions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContainerClose {
    /// Window ID (`u8`).
    pub window_id: u8,
    /// Window/container type (`u8`).
    pub window_type: u8,
    /// Whether the server initiated the close.
    pub server: bool,
}

impl ContainerClose {
    /// Encodes this packet including its packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CONTAINER_CLOSE_ID);
        w.write_u8(self.window_id);
        w.write_u8(self.window_type);
        w.write_bool(self.server);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CONTAINER_CLOSE_ID)?;
        let window_id = r.read_u8()?;
        let window_type = r.read_u8()?;
        let server = r.read_bool()?;
        ensure_exhausted(&r)?;
        Ok(Self {
            window_id,
            window_type,
            server,
        })
    }
}

/// `ContainerSetData` packet (`0x33`, S->C).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContainerSetData {
    /// Window ID (`u8`).
    pub window_id: u8,
    /// Property ID (`VarInt`).
    pub property: i32,
    /// Property value (`VarInt`).
    pub value: i32,
}

impl ContainerSetData {
    /// Encodes this packet including its packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CONTAINER_SET_DATA_ID);
        w.write_u8(self.window_id);
        w.write_var_i32(self.property);
        w.write_var_i32(self.value);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CONTAINER_SET_DATA_ID)?;
        let window_id = r.read_u8()?;
        let property = r.read_var_i32()?;
        let value = r.read_var_i32()?;
        ensure_exhausted(&r)?;
        Ok(Self {
            window_id,
            property,
            value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_position_exact_bytes_and_negative_y() {
        let mut w = ByteWriter::new();
        BlockPosition::new(1, -64, -1).encode(&mut w);
        // x=1 -> signed VarInt zigzag 02; y=-64 as u32 -> VarUInt
        // C0 FF FF FF 0F; z=-1 -> signed VarInt zigzag 01.
        assert_eq!(w.as_bytes(), &[0x02, 0xC0, 0xFF, 0xFF, 0xFF, 0x0F, 0x01]);
        let mut r = ByteReader::new(w.as_bytes());
        assert_eq!(
            BlockPosition::decode(&mut r).unwrap(),
            BlockPosition::new(1, -64, -1)
        );
        assert!(r.is_empty());
    }

    #[test]
    fn container_open_block_and_entity_roundtrip() {
        let block = ContainerOpen::block_inventory(2, 1, BlockPosition::new(10, 64, -20));
        let bytes = block.encode();
        assert_eq!(bytes[0], CONTAINER_OPEN_ID as u8);
        assert_eq!(ContainerOpen::decode(&bytes).unwrap(), block);

        let entity = ContainerOpen::entity_inventory(3, 4, -1);
        let bytes = entity.encode();
        assert_eq!(ContainerOpen::decode(&bytes).unwrap(), entity);
        assert_eq!(entity.actor_unique_id, -1);
        assert_eq!(entity.block_position, BlockPosition::new(0, 0, 0));

        let entity_id = ContainerOpen::entity_inventory(3, 4, 0x1234_5678_9abc);
        let bytes = entity_id.encode();
        assert_eq!(ContainerOpen::decode(&bytes).unwrap(), entity_id);
    }

    #[test]
    fn container_close_and_set_data_roundtrip() {
        let close = ContainerClose {
            window_id: 3,
            window_type: 2,
            server: true,
        };
        assert_eq!(
            close.encode(),
            vec![CONTAINER_CLOSE_ID as u8, 0x03, 0x02, 0x01]
        );
        assert_eq!(ContainerClose::decode(&close.encode()).unwrap(), close);

        let data = ContainerSetData {
            window_id: 2,
            property: CONTAINER_DATA_FURNACE_SMELT_PROGRESS,
            value: 123,
        };
        let bytes = data.encode();
        assert_eq!(bytes[0], CONTAINER_SET_DATA_ID as u8);
        assert_eq!(ContainerSetData::decode(&bytes).unwrap(), data);

        let negative = ContainerSetData {
            window_id: 2,
            property: -1,
            value: -200,
        };
        assert_eq!(
            ContainerSetData::decode(&negative.encode()).unwrap(),
            negative
        );
    }

    #[test]
    fn container_packets_reject_trailing_and_wrong_ids() {
        let mut trailing = ContainerClose::default().encode();
        trailing.push(0);
        assert!(ContainerClose::decode(&trailing).is_err());
        assert!(ContainerOpen::decode(&[CONTAINER_CLOSE_ID as u8, 0, 0, 0, 0]).is_err());
    }
}
