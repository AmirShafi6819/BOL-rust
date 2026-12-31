//! Protocol-766 container property update packets.
//!
//! Layouts are pinned to `pmmp/BedrockProtocol` tag
//! `35.0.3+bedrock-1.21.50` (`c4d62581cb62d29ec426914c6b4d7e0ff835da9c`):
//! `ContainerSetDataPacket` (`0x33`). `ContainerOpen` (`0x2E`) and
//! `ContainerClose` (`0x2F`) live in [`crate::gameplay_ui`].

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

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
    use crate::{CONTAINER_CLOSE_ID, CONTAINER_OPEN_ID, ContainerClose, ContainerOpen, UBlockPos};

    #[test]
    fn container_open_block_and_entity_roundtrip() {
        let block = ContainerOpen {
            window_id: 2,
            container_type: 1,
            container_position: UBlockPos::new(10, 64, -20),
            container_entity_unique_id: -1,
        };
        let bytes = block.encode();
        assert_eq!(bytes[0], CONTAINER_OPEN_ID as u8);
        assert_eq!(ContainerOpen::decode(&bytes).unwrap(), block);

        let entity = ContainerOpen {
            window_id: 3,
            container_type: 4,
            container_position: UBlockPos::new(0, 0, 0),
            container_entity_unique_id: 0x1234_5678_9abc,
        };
        let bytes = entity.encode();
        assert_eq!(ContainerOpen::decode(&bytes).unwrap(), entity);
    }

    #[test]
    fn container_close_and_set_data_roundtrip() {
        let close = ContainerClose {
            window_id: 3,
            container_type: 2,
            server_side: true,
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
        let mut trailing = ContainerSetData::default().encode();
        trailing.push(0);
        assert!(ContainerSetData::decode(&trailing).is_err());
        assert!(ContainerOpen::decode(&[CONTAINER_SET_DATA_ID as u8, 0, 0, 0, 0]).is_err());
    }
}
