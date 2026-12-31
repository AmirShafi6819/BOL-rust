//! Bedrock LevelDB chunk and actor key encoding/decoding.

use bol_codec::{ByteReader, ByteWriter};
use bol_core::{ActorUniqueId, ChunkPos, DimensionId};

/// Known LevelDB chunk record tag bytes (`RES-005`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ChunkKeyTag {
    /// `0x2B` — 512-byte heightmap + 3D paletted biomes.
    Data3D = 0x2B,
    /// `0x2C` — 1-byte chunk format version.
    Version = 0x2C,
    /// `0x2D` — Legacy 2D heightmap + 2D biomes.
    Data2D = 0x2D,
    /// `0x2F` — 16x16x16 subchunk data (appends `subchunk_y: i8`).
    SubChunkPrefix = 0x2F,
    /// `0x31` — Concatenated LE NBT block entities.
    BlockEntity = 0x31,
    /// `0x32` — Legacy chunk-embedded entities.
    Entity = 0x32,
    /// `0x33` — Scheduled pending ticks.
    PendingTicks = 0x33,
    /// `0x35` — Biome state cache.
    BiomeState = 0x35,
    /// `0x36` — Chunk finalization state (one byte: `0`/`1`/`2`).
    FinalizedState = 0x36,
    /// `0x3A` — Random ticks.
    RandomTicks = 0x3A,
    /// `0x41` — Actor digest version.
    ActorDigestVersion = 0x41,
    /// `0x76` — Legacy version tag.
    VersionLegacy = 0x76,
}

impl ChunkKeyTag {
    /// Converts a raw tag byte to a known [`ChunkKeyTag`].
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        match b {
            0x2B => Some(Self::Data3D),
            0x2C => Some(Self::Version),
            0x2D => Some(Self::Data2D),
            0x2F => Some(Self::SubChunkPrefix),
            0x31 => Some(Self::BlockEntity),
            0x32 => Some(Self::Entity),
            0x33 => Some(Self::PendingTicks),
            0x35 => Some(Self::BiomeState),
            0x36 => Some(Self::FinalizedState),
            0x3A => Some(Self::RandomTicks),
            0x41 => Some(Self::ActorDigestVersion),
            0x76 => Some(Self::VersionLegacy),
            _ => None,
        }
    }
}

/// Decoded LevelDB chunk key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LevelDbKey {
    /// Chunk column coordinate.
    pub chunk: ChunkPos,
    /// Dimension (`Overworld` is omitted on wire).
    pub dimension: DimensionId,
    /// Record tag byte.
    pub tag: u8,
    /// Signed subchunk Y section index (present when `tag == 0x2F`).
    pub subchunk_y: Option<i8>,
}

/// Encodes a chunk key into `9`, `10`, `13`, or `14` bytes.
#[must_use]
pub fn encode_chunk_key(key: LevelDbKey) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(14);
    w.write_i32_le(key.chunk.x);
    w.write_i32_le(key.chunk.z);
    if key.dimension != DimensionId::Overworld {
        w.write_i32_le(key.dimension.as_i32());
    }
    w.write_u8(key.tag);
    if key.tag == ChunkKeyTag::SubChunkPrefix as u8
        && let Some(y) = key.subchunk_y
    {
        w.write_i8(y);
    }
    w.into_bytes()
}

/// Decodes a LevelDB chunk key (`9`, `10`, `13`, or `14` bytes).
#[must_use]
pub fn decode_chunk_key(raw: &[u8]) -> Option<LevelDbKey> {
    let (dimension, tag_offset) = match raw.len() {
        9 | 10 => (DimensionId::Overworld, 8),
        13 | 14 => {
            let mut dr = ByteReader::new(&raw[8..12]);
            let dim = DimensionId::from_i32(dr.read_i32_le().ok()?)?;
            if dim == DimensionId::Overworld {
                return None; // Overworld (0) must be omitted from canonical chunk keys.
            }
            (dim, 12)
        }
        _ => return None,
    };
    let mut r = ByteReader::new(raw);
    let x = r.read_i32_le().ok()?;
    let z = r.read_i32_le().ok()?;
    let tag = raw[tag_offset];
    let has_y = raw.len() == tag_offset + 2;
    let subchunk_y = if tag == ChunkKeyTag::SubChunkPrefix as u8 && has_y {
        Some(raw[tag_offset + 1] as i8)
    } else if !has_y && tag != ChunkKeyTag::SubChunkPrefix as u8 {
        None
    } else {
        return None;
    };
    Some(LevelDbKey {
        chunk: ChunkPos::new(x, z),
        dimension,
        tag,
        subchunk_y,
    })
}

/// Encodes a `digp` chunk actor digest key.
#[must_use]
pub fn encode_digp_key(chunk: ChunkPos, dimension: DimensionId) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(16);
    w.write_bytes(b"digp");
    w.write_i32_le(chunk.x);
    w.write_i32_le(chunk.z);
    if dimension != DimensionId::Overworld {
        w.write_i32_le(dimension.as_i32());
    }
    w.into_bytes()
}

/// Encodes an `actorprefix` entity storage key.
#[must_use]
pub fn encode_actor_key(id: ActorUniqueId) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(11 + 8);
    w.write_bytes(b"actorprefix");
    w.write_i64_le(id.0);
    w.into_bytes()
}

/// Decodes an `actorprefix` entity storage key.
#[must_use]
pub fn decode_actor_key(raw: &[u8]) -> Option<ActorUniqueId> {
    let rest = raw.strip_prefix(b"actorprefix")?;
    if rest.len() != 8 {
        return None;
    }
    let mut r = ByteReader::new(rest);
    Some(ActorUniqueId(r.read_i64_le().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_keys_never_alias_between_dimensions() {
        let mut seen = std::collections::BTreeSet::new();
        for dimension in [
            DimensionId::Overworld,
            DimensionId::Nether,
            DimensionId::End,
        ] {
            let chunk = ChunkPos::new(-1, i32::MIN);
            assert!(seen.insert(encode_digp_key(chunk, dimension)));
            for y in dimension.min_y() / 16..dimension.max_y_exclusive() / 16 {
                let key = LevelDbKey {
                    chunk,
                    dimension,
                    tag: ChunkKeyTag::SubChunkPrefix as u8,
                    subchunk_y: Some(y as i8),
                };
                let raw = encode_chunk_key(key);
                assert_eq!(decode_chunk_key(&raw), Some(key));
                assert!(seen.insert(raw));
            }
        }
    }

    #[test]
    fn chunk_key_lengths_and_negative_subchunk_y() {
        let ow = LevelDbKey {
            chunk: ChunkPos::new(-3, 12),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::SubChunkPrefix as u8,
            subchunk_y: Some(-4),
        };
        let ow_bytes = encode_chunk_key(ow);
        assert_eq!(ow_bytes.len(), 10);
        assert_eq!(decode_chunk_key(&ow_bytes), Some(ow));

        let nether = LevelDbKey {
            chunk: ChunkPos::new(1, -2),
            dimension: DimensionId::Nether,
            tag: ChunkKeyTag::Data3D as u8,
            subchunk_y: None,
        };
        let n_bytes = encode_chunk_key(nether);
        assert_eq!(n_bytes.len(), 13);
        assert_eq!(decode_chunk_key(&n_bytes), Some(nether));

        // Reject non-canonical 13-byte Overworld (dim=0) key.
        let mut non_canonical = vec![0u8; 13];
        non_canonical[12] = ChunkKeyTag::Data3D as u8;
        assert_eq!(decode_chunk_key(&non_canonical), None);
    }

    #[test]
    fn actor_and_digp_keys_roundtrip() {
        let id = ActorUniqueId(-987_654_321);
        assert_eq!(decode_actor_key(&encode_actor_key(id)), Some(id));
        assert_eq!(
            encode_digp_key(ChunkPos::new(0, 0), DimensionId::Overworld).len(),
            12
        );
        assert_eq!(
            encode_digp_key(ChunkPos::new(0, 0), DimensionId::End).len(),
            16
        );
    }
}
