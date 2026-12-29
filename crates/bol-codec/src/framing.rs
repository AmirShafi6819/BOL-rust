//! Bedrock game-packet framing (`0xFE`), compression algorithm headers,
//! length-prefixed batch splitting, and 10-bit packet header bitfields.

use crate::error::{CodecError, Result};
use crate::reader::ByteReader;
use crate::writer::ByteWriter;

/// Outer RakNet wrapper byte for all Bedrock game-packet batches.
pub const GAME_PACKET_WRAPPER: u8 = 0xFE;

/// Bedrock batch compression header byte (post-`NetworkSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CompressionAlgorithm {
    /// Deflate/zlib stream (`0x00`).
    Deflate = 0x00,
    /// Snappy block compression (`0x01`).
    Snappy = 0x01,
    /// Uncompressed raw batch payload (`0xFF`).
    None = 0xFF,
}

impl CompressionAlgorithm {
    /// Decodes a compression header byte.
    pub const fn from_byte(b: u8) -> Result<Self> {
        match b {
            0x00 => Ok(Self::Deflate),
            0x01 => Ok(Self::Snappy),
            0xFF => Ok(Self::None),
            other => Err(CodecError::UnknownCompression(other)),
        }
    }

    /// Returns the wire byte value.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        self as u8
    }
}

/// Decoded Bedrock game-packet header (`VarUInt32`).
///
/// Layout: `packet_id` (10 bits `0..=1023`), `sender_sub_client` (2 bits `0..=3`),
/// `target_sub_client` (2 bits `0..=3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PacketHeader {
    /// 10-bit packet identifier (`0..=0x3FF`).
    pub packet_id: u16,
    /// 2-bit sender sub-client index (`0..=3`).
    pub sender_sub_client: u8,
    /// 2-bit target sub-client index (`0..=3`).
    pub target_sub_client: u8,
}

impl PacketHeader {
    /// Creates a validated header targeting the primary sub-client (`0 -> 0`).
    pub const fn simple(packet_id: u16) -> Result<Self> {
        Self::new(packet_id, 0, 0)
    }

    /// Creates a validated header.
    pub const fn new(packet_id: u16, sender_sub_client: u8, target_sub_client: u8) -> Result<Self> {
        if packet_id > 0x3FF || sender_sub_client > 0x03 || target_sub_client > 0x03 {
            return Err(CodecError::InvalidPacketHeader(packet_id as u32));
        }
        Ok(Self {
            packet_id,
            sender_sub_client,
            target_sub_client,
        })
    }

    /// Encodes the header as a `VarUInt32`.
    pub fn encode(&self, w: &mut ByteWriter) {
        let raw = u32::from(self.packet_id)
            | (u32::from(self.sender_sub_client) << 10)
            | (u32::from(self.target_sub_client) << 12);
        w.write_var_u32(raw);
    }

    /// Decodes a header from a `VarUInt32`, rejecting reserved high bits.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let raw = r.read_var_u32()?;
        if (raw & !0x3FFF) != 0 {
            return Err(CodecError::InvalidPacketHeader(raw));
        }
        Ok(Self {
            packet_id: (raw & 0x3FF) as u16,
            sender_sub_client: ((raw >> 10) & 0x03) as u8,
            target_sub_client: ((raw >> 12) & 0x03) as u8,
        })
    }
}

/// Wraps a game batch payload with `0xFE` and optional compression header byte.
///
/// Pre-`NetworkSettings` packets (`RequestNetworkSettings`, `NetworkSettings`) pass
/// `compression = None`.
#[must_use]
pub fn wrap_game_payload(compression: Option<CompressionAlgorithm>, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 2);
    out.push(GAME_PACKET_WRAPPER);
    if let Some(alg) = compression {
        out.push(alg.as_byte());
    }
    out.extend_from_slice(payload);
    out
}

/// Strips the `0xFE` wrapper byte and (if `expect_compression_header`) parses the
/// compression algorithm byte.
pub fn strip_game_wrapper(
    frame: &[u8],
    expect_compression_header: bool,
) -> Result<(Option<CompressionAlgorithm>, &[u8])> {
    let mut r = ByteReader::new(frame);
    let wrapper = r.read_u8()?;
    if wrapper != GAME_PACKET_WRAPPER {
        return Err(CodecError::InvalidWrapperByte(wrapper));
    }
    let alg = if expect_compression_header {
        Some(CompressionAlgorithm::from_byte(r.read_u8()?)?)
    } else {
        None
    };
    Ok((alg, r.rest()))
}

/// Encodes one or more raw game packets into `[VarUInt32 len][bytes]...` batch form.
#[must_use]
pub fn encode_raw_batch(packets: &[&[u8]]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    for pkt in packets {
        w.write_var_u32(pkt.len() as u32);
        w.write_bytes(pkt);
    }
    w.into_bytes()
}

/// Splits a decompressed batch payload into zero-copy packet slices, enforcing
/// per-batch packet count and per-packet size limits.
pub fn decode_raw_batch(
    batch: &[u8],
    max_packets: usize,
    max_packet_bytes: usize,
) -> Result<Vec<&[u8]>> {
    let mut r = ByteReader::new(batch);
    let mut out = Vec::new();
    while !r.is_empty() {
        if out.len() >= max_packets {
            return Err(CodecError::LengthLimitExceeded {
                actual: out.len() + 1,
                limit: max_packets,
            });
        }
        let len = r.read_var_u32()? as usize;
        if len > max_packet_bytes {
            return Err(CodecError::LengthLimitExceeded {
                actual: len,
                limit: max_packet_bytes,
            });
        }
        out.push(r.read_slice(len)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_and_zigzag_roundtrip() {
        let mut w = ByteWriter::new();
        for v in [0i32, -1, 1, -2, 2, i32::MIN, i32::MAX, 123_456, -987_654] {
            w.write_var_i32(v);
        }
        for v in [0i64, -1, 1, i64::MIN, i64::MAX, -42_000_000_000] {
            w.write_var_i64(v);
        }
        let mut r = ByteReader::new(w.as_bytes());
        for v in [0i32, -1, 1, -2, 2, i32::MIN, i32::MAX, 123_456, -987_654] {
            assert_eq!(r.read_var_i32().unwrap(), v);
        }
        for v in [0i64, -1, 1, i64::MIN, i64::MAX, -42_000_000_000] {
            assert_eq!(r.read_var_i64().unwrap(), v);
        }
        assert!(r.is_empty());
    }

    #[test]
    fn var_u32_rejects_overflow_fifth_byte() {
        let bad = [0x80, 0x80, 0x80, 0x80, 0x10];
        let mut r = ByteReader::new(&bad);
        assert_eq!(r.read_var_u32(), Err(CodecError::VarIntTooLong));
    }

    #[test]
    fn packet_header_bitfields_roundtrip() {
        let hdr = PacketHeader::new(0x90, 2, 3).unwrap();
        let mut w = ByteWriter::new();
        hdr.encode(&mut w);
        let mut r = ByteReader::new(w.as_bytes());
        assert_eq!(PacketHeader::decode(&mut r).unwrap(), hdr);
        assert!(PacketHeader::new(0x400, 0, 0).is_err());

        let mut bad_w = ByteWriter::new();
        bad_w.write_var_u32(0x4000);
        let mut bad_r = ByteReader::new(bad_w.as_bytes());
        assert!(PacketHeader::decode(&mut bad_r).is_err());
    }

    #[test]
    fn batch_framing_roundtrip_and_limits() {
        let raw = encode_raw_batch(&[b"\xC1\x00\x00\x02\xFE", b"\x01\x02\x03"]);
        let wrapped = wrap_game_payload(Some(CompressionAlgorithm::None), &raw);
        let (alg, body) = strip_game_wrapper(&wrapped, true).unwrap();
        assert_eq!(alg, Some(CompressionAlgorithm::None));
        let pkts = decode_raw_batch(body, 16, 1024).unwrap();
        assert_eq!(pkts.len(), 2);
        assert_eq!(pkts[1], b"\x01\x02\x03");
        assert!(decode_raw_batch(body, 1, 1024).is_err());
        assert!(strip_game_wrapper(b"\x01\xFF", true).is_err());
    }
}
