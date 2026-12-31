//! RakNet ACK (`0xC0`) and NACK (`0xA0`) range codec with DoS expansion guards.

use crate::frame::U24_MASK;
use crate::{RakNetError, Result};
use bol_codec::{ByteReader, ByteWriter};

/// Default maximum total expanded sequence numbers accepted per ACK/NACK packet.
pub const DEFAULT_MAX_ACK_EXPANDED: usize = 4096;

/// Inclusive 24-bit sequence range (`min <= max`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqRange {
    /// First sequence number in range (inclusive).
    pub min: u32,
    /// Last sequence number in range (inclusive).
    pub max: u32,
}

impl SeqRange {
    /// Single-element range.
    #[must_use]
    pub const fn single(seq: u32) -> Self {
        let s = seq & U24_MASK;
        Self { min: s, max: s }
    }
}

/// Decoded ACK (`0xC0`) or NACK (`0xA0`) control datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckPacket {
    /// `true` for ACK (`0xC0`), `false` for NACK (`0xA0`).
    pub is_ack: bool,
    /// Encoded sequence ranges.
    pub ranges: Vec<SeqRange>,
}

impl AckPacket {
    /// Encodes this ACK/NACK packet.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        let count = u16::try_from(self.ranges.len()).map_err(|_| RakNetError::InvalidAckRange)?;
        if self
            .ranges
            .iter()
            .any(|r| r.min > r.max || r.max > U24_MASK)
        {
            return Err(RakNetError::InvalidAckRange);
        }
        w.write_u8(if self.is_ack { 0xC0 } else { 0xA0 });
        w.write_u16_be(count);
        for r in &self.ranges {
            if r.min == r.max {
                w.write_u8(1);
                w.write_u24_le(r.min);
            } else {
                w.write_u8(0);
                w.write_u24_le(r.min);
                w.write_u24_le(r.max);
            }
        }
        Ok(())
    }

    /// Decodes an ACK/NACK packet, rejecting inverted ranges and DoS expansion bombs.
    pub fn decode(bytes: &[u8], max_expanded: usize) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let id = r.read_u8()?;
        let is_ack = match id {
            0xC0 => true,
            0xA0 => false,
            other => return Err(RakNetError::UnknownPacketId(other)),
        };
        let count = usize::from(r.read_u16_be()?);
        let mut ranges = Vec::with_capacity(count.min(64));
        let mut expanded = 0usize;
        for _ in 0..count {
            let is_single = match r.read_u8()? {
                0 => false,
                1 => true,
                _ => return Err(RakNetError::InvalidAckRange),
            };
            let (min, max) = if is_single {
                let s = r.read_u24_le()?;
                (s, s)
            } else {
                let a = r.read_u24_le()?;
                let b = r.read_u24_le()?;
                if a > b {
                    return Err(RakNetError::InvalidAckRange);
                }
                (a, b)
            };
            let span = (max - min) as usize + 1;
            expanded = expanded
                .checked_add(span)
                .ok_or(RakNetError::InvalidAckRange)?;
            if expanded > max_expanded {
                return Err(RakNetError::InvalidAckRange);
            }
            ranges.push(SeqRange { min, max });
        }
        if !r.is_empty() {
            return Err(bol_codec::CodecError::TrailingBytes(r.remaining()).into());
        }
        Ok(Self { is_ack, ranges })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_last_range_keeps_writer_intact() {
        let mut w = ByteWriter::new();
        w.write_u8(42);
        let ack = AckPacket {
            is_ack: true,
            ranges: vec![SeqRange::single(1), SeqRange { min: 2, max: 1 }],
        };
        assert!(ack.encode(&mut w).is_err());
        assert_eq!(w.as_bytes(), &[42]);
    }

    #[test]
    fn ack_datagrams_require_exact_consumption() {
        for id in [0xa0, 0xc0] {
            let bytes = [id, 0, 1, 1, 7, 0, 0, 9];
            assert!(AckPacket::decode(&bytes[..7], 1).is_ok());
            assert!(AckPacket::decode(&bytes, 1).is_err());
        }
    }

    #[test]
    fn ack_nack_roundtrip_and_dos_rejection() {
        let pkt = AckPacket {
            is_ack: true,
            ranges: vec![SeqRange::single(3), SeqRange { min: 10, max: 15 }],
        };
        let mut w = ByteWriter::new();
        pkt.encode(&mut w).unwrap();
        assert_eq!(
            AckPacket::decode(w.as_bytes(), DEFAULT_MAX_ACK_EXPANDED).unwrap(),
            pkt
        );

        let bomb = AckPacket {
            is_ack: false,
            ranges: vec![SeqRange {
                min: 0,
                max: 0x00FF_FFFF,
            }],
        };
        let mut bw = ByteWriter::new();
        bomb.encode(&mut bw).unwrap();
        assert_eq!(
            AckPacket::decode(bw.as_bytes(), DEFAULT_MAX_ACK_EXPANDED),
            Err(RakNetError::InvalidAckRange)
        );
    }
}
