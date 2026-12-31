//! RakNet `FrameSet` (`0x80..=0x8F`), encapsulated `Frame` headers, reliability
//! modes `0..=7`, and wrap-safe 24-bit sequence arithmetic.

use crate::{RakNetError, Result};
use bol_codec::{ByteReader, ByteWriter};

/// Maximum number of ordered streams/channels in RakNet (`0..=31`).
pub const MAX_ORDER_CHANNELS: u8 = 32;

/// Bitmask for 24-bit sequence/message/order indices.
pub const U24_MASK: u32 = 0x00FF_FFFF;

/// Computes the signed shortest circular distance `a - b` modulo `2^24`.
#[must_use]
pub const fn seq_diff_u24(a: u32, b: u32) -> i32 {
    let raw = (a.wrapping_sub(b)) & U24_MASK;
    if raw >= 0x0080_0000 {
        raw as i32 - 0x0100_0000
    } else {
        raw as i32
    }
}

/// RakNet frame reliability mode (`0..=7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Reliability {
    /// Raw UDP delivery (`0`).
    Unreliable = 0,
    /// Drops older/late frames per order channel (`1`).
    UnreliableSequenced = 1,
    /// Retransmitted until ACKed, unordered (`2`).
    Reliable = 2,
    /// Retransmitted + strictly ordered per channel (`3`, Bedrock default).
    ReliableOrdered = 3,
    /// Retransmitted, drops older unreceived frames (`4`).
    ReliableSequenced = 4,
    /// Unreliable with local send receipt (`5`).
    UnreliableWithAckReceipt = 5,
    /// Reliable with local send receipt (`6`).
    ReliableWithAckReceipt = 6,
    /// ReliableOrdered with local send receipt (`7`).
    ReliableOrderedWithAckReceipt = 7,
}

impl Reliability {
    /// Decodes a reliability value (`0..=7`).
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x07 {
            0 => Self::Unreliable,
            1 => Self::UnreliableSequenced,
            2 => Self::Reliable,
            3 => Self::ReliableOrdered,
            4 => Self::ReliableSequenced,
            5 => Self::UnreliableWithAckReceipt,
            6 => Self::ReliableWithAckReceipt,
            _ => Self::ReliableOrderedWithAckReceipt,
        }
    }

    /// Returns `true` if `reliable_index` (`u24 LE`) is present.
    #[must_use]
    pub const fn is_reliable(self) -> bool {
        matches!(
            self,
            Self::Reliable
                | Self::ReliableOrdered
                | Self::ReliableSequenced
                | Self::ReliableWithAckReceipt
                | Self::ReliableOrderedWithAckReceipt
        )
    }

    /// Returns `true` if `sequence_index` (`u24 LE`) is present.
    #[must_use]
    pub const fn is_sequenced(self) -> bool {
        matches!(self, Self::UnreliableSequenced | Self::ReliableSequenced)
    }

    /// Returns `true` if `order_index` (`u24 LE`) and `order_channel` (`u8`) are present.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        matches!(
            self,
            Self::UnreliableSequenced
                | Self::ReliableOrdered
                | Self::ReliableSequenced
                | Self::ReliableOrderedWithAckReceipt
        )
    }
}

/// Optional split/fragmentation metadata (all encoded Big-Endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SplitInfo {
    /// Total fragments in the reassembled payload (`> 0`).
    pub count: u32,
    /// Split group identifier.
    pub id: u16,
    /// Zero-based fragment index (`0..count`).
    pub index: u32,
}

/// A single encapsulated frame inside a RakNet `FrameSet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Delivery guarantee mode.
    pub reliability: Reliability,
    /// Reliable message index (`u24 LE`).
    pub reliable_index: Option<u32>,
    /// Sequenced index (`u24 LE`).
    pub sequence_index: Option<u32>,
    /// Order index (`u24 LE`).
    pub order_index: Option<u32>,
    /// Order channel (`0..32`).
    pub order_channel: Option<u8>,
    /// Split fragment metadata when fragmented.
    pub split: Option<SplitInfo>,
    /// Frame payload bytes.
    pub body: Vec<u8>,
}

impl Frame {
    /// Encodes the frame into `w`.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        let bit_len = self.checked_bit_len()?;
        self.write_body(w, bit_len);
        Ok(())
    }
    fn checked_bit_len(&self) -> Result<u16> {
        if self.reliability.is_ordered()
            && let Some(ch) = self.order_channel
            && ch >= MAX_ORDER_CHANNELS
        {
            return Err(RakNetError::InvalidOrderChannel(ch));
        }
        if let Some(split) = self.split
            && (split.count == 0 || split.index >= split.count)
        {
            return Err(RakNetError::InvalidSplit("split_index >= split_count"));
        }
        self.body
            .len()
            .checked_mul(8)
            .and_then(|b| u16::try_from(b).ok())
            .ok_or(RakNetError::InvalidFrameLength(self.body.len()))
    }
    fn write_body(&self, w: &mut ByteWriter, bit_len: u16) {
        let mut flags = (self.reliability as u8) << 5;
        if self.split.is_some() {
            flags |= 0x10;
        }
        w.write_u8(flags);
        w.write_u16_be(bit_len);
        if self.reliability.is_reliable() {
            w.write_u24_le(self.reliable_index.unwrap_or(0));
        }
        if self.reliability.is_sequenced() {
            w.write_u24_le(self.sequence_index.unwrap_or(0));
        }
        if self.reliability.is_ordered() {
            let ch = self.order_channel.unwrap_or(0);
            w.write_u24_le(self.order_index.unwrap_or(0));
            w.write_u8(ch);
        }
        if let Some(split) = self.split {
            w.write_u32_be(split.count);
            w.write_u16_be(split.id);
            w.write_u32_be(split.index);
        }
        w.write_bytes(&self.body);
    }

    /// Decodes a single frame from `r`.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let flags = r.read_u8()?;
        let reliability = Reliability::from_bits(flags >> 5);
        let is_split = (flags & 0x10) != 0;
        let bit_len = usize::from(r.read_u16_be()?);
        let byte_len = bit_len.div_ceil(8);
        let reliable_index = if reliability.is_reliable() {
            Some(r.read_u24_le()?)
        } else {
            None
        };
        let sequence_index = if reliability.is_sequenced() {
            Some(r.read_u24_le()?)
        } else {
            None
        };
        let (order_index, order_channel) = if reliability.is_ordered() {
            let oi = r.read_u24_le()?;
            let ch = r.read_u8()?;
            if ch >= MAX_ORDER_CHANNELS {
                return Err(RakNetError::InvalidOrderChannel(ch));
            }
            (Some(oi), Some(ch))
        } else {
            (None, None)
        };
        let split = if is_split {
            Some(SplitInfo {
                count: r.read_u32_be()?,
                id: r.read_u16_be()?,
                index: r.read_u32_be()?,
            })
        } else {
            None
        };
        let body = r.read_slice(byte_len)?.to_vec();
        Ok(Self {
            reliability,
            reliable_index,
            sequence_index,
            order_index,
            order_channel,
            split,
            body,
        })
    }
}

/// A connected RakNet Data Datagram (`0x80..=0x8F`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSet {
    /// Datagram header byte (`0x80..=0x8F`).
    pub header: u8,
    /// 24-bit LE datagram sequence number.
    pub seq_num: u32,
    /// Encapsulated frames inside this datagram.
    pub frames: Vec<Frame>,
}

impl FrameSet {
    /// Encodes this datagram.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if !(0x80..=0x8F).contains(&self.header) {
            return Err(RakNetError::UnknownPacketId(self.header));
        }
        for frame in &self.frames {
            frame.checked_bit_len()?;
        }
        w.write_u8(self.header);
        w.write_u24_le(self.seq_num);
        for frame in &self.frames {
            frame.write_body(w, (frame.body.len() * 8) as u16);
        }
        Ok(())
    }

    /// Decodes a `FrameSet` datagram.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let header = r.read_u8()?;
        if !(0x80..=0x8F).contains(&header) {
            return Err(RakNetError::UnknownPacketId(header));
        }
        let seq_num = r.read_u24_le()?;
        let mut frames = Vec::new();
        while !r.is_empty() {
            frames.push(Frame::decode(&mut r)?);
        }
        Ok(Self {
            header,
            seq_num,
            frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_tail_frame_does_not_emit_a_partial_datagram() {
        let mut set = FrameSet::decode(&[0x84, 0, 0, 0, 0, 0, 8, 1, 0, 0, 8, 2]).unwrap();
        set.frames[1].body.resize(8192, 0);
        let mut w = ByteWriter::new();
        assert!(set.encode(&mut w).is_err());
        assert!(w.is_empty());
    }

    #[test]
    fn invalid_split_leaves_writer_untouched() {
        let mut f = Frame::decode(&mut ByteReader::new(&[0, 0, 8, 1])).unwrap();
        f.split = Some(SplitInfo {
            count: 1,
            id: 0,
            index: 1,
        });
        let mut w = ByteWriter::new();
        assert!(f.encode(&mut w).is_err());
        assert!(w.is_empty());
    }

    #[test]
    fn u24_wrap_around_distance() {
        assert_eq!(seq_diff_u24(0, 0x00FF_FFFF), 1);
        assert_eq!(seq_diff_u24(0x00FF_FFFF, 0), -1);
        assert_eq!(seq_diff_u24(5, 5), 0);
    }

    #[test]
    fn frameset_roundtrip_and_channel_validation() {
        let fs = FrameSet {
            header: 0x84,
            seq_num: 0x00AB_CDEF,
            frames: vec![Frame {
                reliability: Reliability::ReliableOrdered,
                reliable_index: Some(7),
                sequence_index: None,
                order_index: Some(3),
                order_channel: Some(0),
                split: Some(SplitInfo {
                    count: 2,
                    id: 42,
                    index: 1,
                }),
                body: vec![0xFE, 0xFF, 0x01],
            }],
        };
        let mut w = ByteWriter::new();
        fs.encode(&mut w).unwrap();
        assert_eq!(FrameSet::decode(w.as_bytes()).unwrap(), fs);

        let bad = FrameSet {
            header: 0x80,
            seq_num: 0,
            frames: vec![Frame {
                reliability: Reliability::ReliableOrdered,
                reliable_index: Some(0),
                sequence_index: None,
                order_index: Some(0),
                order_channel: Some(32),
                split: None,
                body: vec![],
            }],
        };
        let mut bw = ByteWriter::new();
        assert!(matches!(
            bad.encode(&mut bw),
            Err(RakNetError::InvalidOrderChannel(32))
        ));

        let oversized = Frame {
            reliability: Reliability::Unreliable,
            reliable_index: None,
            sequence_index: None,
            order_index: None,
            order_channel: None,
            split: None,
            body: vec![0u8; 8192],
        };
        let mut ow = ByteWriter::new();
        assert!(matches!(
            oversized.encode(&mut ow),
            Err(RakNetError::InvalidFrameLength(8192))
        ));
    }
}
