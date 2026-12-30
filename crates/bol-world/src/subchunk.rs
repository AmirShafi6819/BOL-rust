//! Bedrock SubChunk v8/v9 multi-layer paletted block storage (`YZX` order)
//! and `Data3D` heightmap parsing.

use bol_codec::{ByteReader, ByteWriter, CodecError};
use bol_nbt::{DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_named_root};
use std::collections::BTreeMap;
use std::fmt;

/// Number of blocks in one `16x16x16` subchunk.
pub const SUBCHUNK_VOLUME: usize = 16 * 16 * 16;

/// Valid non-zero palette bit widths in Bedrock SubChunk storage.
pub const VALID_BPB: [u8; 9] = [0, 1, 2, 3, 4, 5, 6, 8, 16];

/// Computes the Bedrock `YZX` linear block index inside a `16x16x16` subchunk.
///
/// Fastest axis is `Y`, middle is `Z`, slowest is `X`.
#[must_use]
pub const fn yzx_index(x: usize, y: usize, z: usize) -> usize {
    (x << 8) | (z << 4) | y
}

/// Errors produced when decoding SubChunk or `Data3D` payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubChunkError {
    /// Underlying codec error.
    Codec(CodecError),
    /// Underlying NBT error.
    Nbt(NbtError),
    /// Unsupported SubChunk version (expected `8` or `9`).
    UnsupportedVersion(u8),
    /// Invalid bits-per-block width.
    InvalidBitsPerBlock(u8),
    /// Empty or out-of-bounds palette index.
    InvalidPaletteIndex {
        /// Index decoded from packed words.
        index: u32,
        /// Actual palette length.
        palette_len: usize,
    },
    /// `Data3D` payload shorter than the 512-byte heightmap.
    TruncatedHeightmap,
    /// SubChunk version `9` payload omitted its embedded signed section Y.
    MissingSubchunkY,
    /// SubChunk version `8` payload carried an embedded section Y that v8 cannot encode.
    UnexpectedSubchunkY(i8),
    /// Extra bytes followed the last SubChunk layer.
    TrailingBytes(usize),
}

impl From<CodecError> for SubChunkError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl From<NbtError> for SubChunkError {
    fn from(value: NbtError) -> Self {
        Self::Nbt(value)
    }
}

impl fmt::Display for SubChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::Nbt(e) => write!(f, "NBT error: {e}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported subchunk version {v}"),
            Self::InvalidBitsPerBlock(b) => write!(f, "invalid bits-per-block width {b}"),
            Self::InvalidPaletteIndex { index, palette_len } => {
                write!(f, "palette index {index} out of bounds (len {palette_len})")
            }
            Self::TruncatedHeightmap => f.write_str("Data3D payload shorter than 512 bytes"),
            Self::MissingSubchunkY => {
                f.write_str("subchunk version 9 payload requires an embedded section Y")
            }
            Self::UnexpectedSubchunkY(y) => {
                write!(
                    f,
                    "subchunk version 8 payload cannot carry embedded section Y {y}"
                )
            }
            Self::TrailingBytes(left) => write!(f, "{left} trailing byte(s) after subchunk layers"),
        }
    }
}

impl std::error::Error for SubChunkError {}

/// Palette entry stored in a Bedrock SubChunk layer.
#[derive(Debug, Clone, PartialEq)]
pub enum PaletteEntry {
    /// Persistent disk entry (Disk LE NBT compound `{name, states, version}`).
    Persistent(BTreeMap<String, Tag>),
    /// Runtime network block ID (`ZigZag VarInt32`).
    Runtime(i32),
}

/// One `16x16x16` paletted block storage layer (layer `0` = blocks, layer `1` = waterlogging).
#[derive(Debug, Clone, PartialEq)]
pub struct PalettedStorage {
    /// Whether this layer uses runtime IDs (`true`) or persistent NBT (`false`).
    pub is_runtime: bool,
    /// Bits per block (`0, 1, 2, 3, 4, 5, 6, 8, 16`).
    pub bits_per_block: u8,
    /// Palette entries.
    pub palette: Vec<PaletteEntry>,
    /// Linear YZX indices into `palette` (`4096` entries).
    pub indices: Vec<u16>,
}

fn palette_limit(bpb: u8) -> usize {
    if bpb == 16 {
        SUBCHUNK_VOLUME
    } else {
        (1usize << bpb).min(SUBCHUNK_VOLUME)
    }
}

impl PalettedStorage {
    /// Decodes one paletted storage layer from `r`.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self, SubChunkError> {
        let header = r.read_u8()?;
        let is_runtime = (header & 0x01) != 0;
        let bpb = header >> 1;
        if !VALID_BPB.contains(&bpb) {
            return Err(SubChunkError::InvalidBitsPerBlock(bpb));
        }

        let indices = if bpb == 0 {
            vec![0u16; SUBCHUNK_VOLUME]
        } else {
            let blocks_per_word = 32usize / usize::from(bpb);
            let word_count = SUBCHUNK_VOLUME.div_ceil(blocks_per_word);
            let mask = (1u32 << bpb) - 1;
            let mut out = Vec::with_capacity(SUBCHUNK_VOLUME);
            for _ in 0..word_count {
                let word = r.read_u32_le()?;
                for slot in 0..blocks_per_word {
                    if out.len() == SUBCHUNK_VOLUME {
                        break;
                    }
                    let idx = (word >> (slot * usize::from(bpb))) & mask;
                    out.push(idx as u16);
                }
            }
            out
        };

        let palette_len = if bpb == 0 {
            1usize
        } else if is_runtime {
            let raw = r.read_var_i32()?;
            if raw <= 0 || raw as usize > palette_limit(bpb) {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: raw.max(0) as u32,
                    palette_len: 0,
                });
            }
            raw as usize
        } else {
            let raw = r.read_i32_le()?;
            if raw <= 0 || raw as usize > palette_limit(bpb) {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: raw.max(0) as u32,
                    palette_len: 0,
                });
            }
            raw as usize
        };

        let mut palette = Vec::with_capacity(palette_len.min(64));
        for _ in 0..palette_len {
            if is_runtime {
                palette.push(PaletteEntry::Runtime(r.read_var_i32()?));
            } else {
                let (_, tag) = read_named_root(r, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
                match tag {
                    Tag::Compound(map) => palette.push(PaletteEntry::Persistent(map)),
                    other => return Err(NbtError::ExpectedCompoundRoot(other.id()).into()),
                }
            }
        }

        for &idx in &indices {
            if usize::from(idx) >= palette.len() {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: u32::from(idx),
                    palette_len: palette.len(),
                });
            }
        }

        Ok(Self {
            is_runtime,
            bits_per_block: bpb,
            palette,
            indices,
        })
    }

    /// Encodes this storage layer into `w`, validating all structural and palette invariants.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<(), SubChunkError> {
        let bpb = self.bits_per_block;
        if !VALID_BPB.contains(&bpb) {
            return Err(SubChunkError::InvalidBitsPerBlock(bpb));
        }
        if self.indices.len() != SUBCHUNK_VOLUME {
            return Err(SubChunkError::InvalidPaletteIndex {
                index: self.indices.len() as u32,
                palette_len: SUBCHUNK_VOLUME,
            });
        }
        if bpb == 0 {
            if self.palette.len() != 1 {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: self.palette.len() as u32,
                    palette_len: 1,
                });
            }
        } else if self.palette.is_empty() || self.palette.len() > palette_limit(bpb) {
            return Err(SubChunkError::InvalidPaletteIndex {
                index: self.palette.len() as u32,
                palette_len: palette_limit(bpb),
            });
        }
        for entry in &self.palette {
            let matches_mode = matches!(
                (self.is_runtime, entry),
                (true, PaletteEntry::Runtime(_)) | (false, PaletteEntry::Persistent(_))
            );
            if !matches_mode {
                return Err(SubChunkError::InvalidBitsPerBlock(bpb));
            }
        }
        let max_bits_val = if bpb == 16 {
            u32::from(u16::MAX)
        } else {
            (1u32 << bpb) - 1
        };
        for &idx in &self.indices {
            if u32::from(idx) > max_bits_val || usize::from(idx) >= self.palette.len() {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: u32::from(idx),
                    palette_len: self.palette.len(),
                });
            }
        }

        let header = (bpb << 1) | u8::from(self.is_runtime);
        w.write_u8(header);
        if bpb > 0 {
            let blocks_per_word = 32usize / usize::from(bpb);
            let mut cursor = 0usize;
            while cursor < SUBCHUNK_VOLUME {
                let mut word = 0u32;
                for slot in 0..blocks_per_word {
                    if cursor >= SUBCHUNK_VOLUME {
                        break;
                    }
                    let val = u32::from(self.indices[cursor]);
                    word |= val << (slot * usize::from(bpb));
                    cursor += 1;
                }
                w.write_u32_le(word);
            }
            if self.is_runtime {
                w.write_var_i32(self.palette.len() as i32);
            } else {
                w.write_i32_le(self.palette.len() as i32);
            }
        }
        for entry in &self.palette {
            match entry {
                PaletteEntry::Runtime(id) => w.write_var_i32(*id),
                PaletteEntry::Persistent(map) => {
                    write_named_root(
                        w,
                        "",
                        &Tag::Compound(map.clone()),
                        NbtEncoding::LittleEndian,
                    );
                }
            }
        }
        Ok(())
    }

    /// Looks up the palette entry at local `(x, y, z)` coordinates (`0..16`).
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> Option<&PaletteEntry> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        let idx = *self.indices.get(yzx_index(x, y, z))?;
        self.palette.get(usize::from(idx))
    }
}

/// Decoded Bedrock SubChunk (version `8` or `9`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubChunk {
    /// Storage version (`8` or `9`).
    pub version: u8,
    /// Explicit subchunk Y index (present only in version `9`).
    pub subchunk_y: Option<i8>,
    /// Block layers (layer `0` = blocks, optional layer `1` = waterlogging/extra).
    pub layers: Vec<PalettedStorage>,
}

impl SubChunk {
    /// Decodes one SubChunk v8 or v9 record from the start of `bytes` and
    /// returns it with the exact number of bytes consumed — the network
    /// `LevelChunk` payload (protocol `766`) concatenates records, so the
    /// record length must be derived from the encoding. Unlike
    /// [`Self::decode`], trailing bytes after the record are allowed.
    pub fn decode_prefix(bytes: &[u8]) -> Result<(Self, usize), SubChunkError> {
        let mut r = ByteReader::new(bytes);
        let version = r.read_u8()?;
        let (layer_count, subchunk_y) = match version {
            8 => (r.read_u8()?, None),
            9 => (r.read_u8()?, Some(r.read_i8()?)),
            other => return Err(SubChunkError::UnsupportedVersion(other)),
        };
        let mut layers = Vec::with_capacity(usize::from(layer_count));
        for _ in 0..layer_count {
            layers.push(PalettedStorage::decode(&mut r)?);
        }
        Ok((
            Self {
                version,
                subchunk_y,
                layers,
            },
            r.position(),
        ))
    }

    /// Decodes a SubChunk v8 or v9 payload (exactly one record, no
    /// trailing bytes).
    pub fn decode(bytes: &[u8]) -> Result<Self, SubChunkError> {
        let (decoded, consumed) = Self::decode_prefix(bytes)?;
        if consumed != bytes.len() {
            return Err(SubChunkError::TrailingBytes(bytes.len() - consumed));
        }
        Ok(decoded)
    }

    /// Encodes a SubChunk v8 or v9 payload.
    pub fn encode(&self) -> Result<Vec<u8>, SubChunkError> {
        if self.version != 8 && self.version != 9 {
            return Err(SubChunkError::UnsupportedVersion(self.version));
        }
        let layer_count = u8::try_from(self.layers.len())
            .map_err(|_| SubChunkError::UnsupportedVersion(self.version))?;
        let mut w = ByteWriter::new();
        w.write_u8(self.version);
        w.write_u8(layer_count);
        match (self.version, self.subchunk_y) {
            (9, Some(y)) => w.write_i8(y),
            (9, None) => return Err(SubChunkError::MissingSubchunkY),
            (8, Some(y)) => return Err(SubChunkError::UnexpectedSubchunkY(y)),
            (8, None) => {}
            _ => return Err(SubChunkError::UnsupportedVersion(self.version)),
        }
        for layer in &self.layers {
            layer.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }
}

/// Decodes the leading 512-byte heightmap (`256 x i16 LE`) from a `Data3D` record (`0x2B`).
///
/// Returns `(heightmap, remaining_biome_bytes)`. 3D biome section decoding is gated
/// on `UNK-005` (verifying Y-fastest vs X-fastest axis ordering against a live `1.21.50` save).
pub fn decode_data3d_heightmap(bytes: &[u8]) -> Result<([i16; 256], &[u8]), SubChunkError> {
    if bytes.len() < 512 {
        return Err(SubChunkError::TruncatedHeightmap);
    }
    let mut r = ByteReader::new(bytes);
    let mut heights = [0i16; 256];
    for h in &mut heights {
        *h = r.read_i16_le()?;
    }
    Ok((heights, r.rest()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subchunk_v9_runtime_3bpb_roundtrip_yzx() {
        // 3 bpb => 10 blocks/word, 410 words total (no cross-word overflow).
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(2, 5, 11)] = 3;
        indices[yzx_index(15, 15, 15)] = 2;
        let sc = SubChunk {
            version: 9,
            subchunk_y: Some(-4),
            layers: vec![PalettedStorage {
                is_runtime: true,
                bits_per_block: 3,
                palette: vec![
                    PaletteEntry::Runtime(0),
                    PaletteEntry::Runtime(1),
                    PaletteEntry::Runtime(42),
                    PaletteEntry::Runtime(-7),
                ],
                indices,
            }],
        };
        let encoded = sc.encode().unwrap();
        let decoded = SubChunk::decode(&encoded).unwrap();
        assert_eq!(decoded.version, 9);
        assert_eq!(decoded.subchunk_y, Some(-4));
        assert_eq!(
            decoded.layers[0].get(2, 5, 11),
            Some(&PaletteEntry::Runtime(-7))
        );
        assert_eq!(
            decoded.layers[0].get(15, 15, 15),
            Some(&PaletteEntry::Runtime(42))
        );
        assert_eq!(
            decoded.layers[0].get(0, 0, 0),
            Some(&PaletteEntry::Runtime(0))
        );
        assert_eq!(decoded.layers[0].get(0, 16, 0), None);
        assert_eq!(decoded.layers[0].get(16, 0, 0), None);
    }

    #[test]
    fn subchunk_v8_persistent_single_block_bpb0() {
        let mut block = BTreeMap::new();
        block.insert("name".into(), Tag::String("minecraft:air".into()));
        let sc = SubChunk {
            version: 8,
            subchunk_y: None,
            layers: vec![PalettedStorage {
                is_runtime: false,
                bits_per_block: 0,
                palette: vec![PaletteEntry::Persistent(block)],
                indices: vec![0; SUBCHUNK_VOLUME],
            }],
        };
        let bytes = sc.encode().unwrap();
        assert_eq!(SubChunk::decode(&bytes).unwrap(), sc);
    }

    #[test]
    fn data3d_heightmap_splits_biome_tail() {
        let mut buf = vec![0u8; 516];
        buf[0..2].copy_from_slice(&(-64i16).to_le_bytes());
        buf[510..512].copy_from_slice(&319i16.to_le_bytes());
        let (heights, tail) = decode_data3d_heightmap(&buf).unwrap();
        assert_eq!(heights[0], -64);
        assert_eq!(heights[255], 319);
        assert_eq!(tail.len(), 4);
    }
}
