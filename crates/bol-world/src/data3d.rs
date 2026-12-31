//! Bedrock `Data3D` record codec (`0x2B`): 512-byte heightmap followed by 24
//! paletted 3D biome sections covering world Y `-64..=319`.
//!
//! Verified format facts (see `EV-046`):
//! - Layout: `256 x i16 LE` heightmap + 24 sections for chunk versions `>= 40`.
//! - Section header: one byte; `bpb = header >> 1`.
//! - `bpb == 127`: inherit the previous section verbatim (no payload); invalid
//!   for the first section.
//! - `bpb == 0`: no palette length and no words; exactly one `i32 LE` biome ID
//!   follows.
//! - `bpb > 0`: packed YZX `u32 LE` words (no cross-word overflow), then an
//!   `i32 LE` palette length and that many `i32 LE` biome IDs.
//! - `bpb` is one of `0, 1, 2, 3, 4, 5, 6, 8, 16`.
//! - Decoding ends exactly at the end of section 24 (no trailing bytes).

use bol_codec::{ByteReader, ByteWriter, CodecError};
use bol_core::DimensionId;
use std::fmt;

use crate::subchunk::{SUBCHUNK_VOLUME, VALID_BPB, yzx_index};

/// Size of the `Data3D` heightmap prefix (`256 x i16 LE`).
pub const HEIGHTMAP_BYTES: usize = 512;

/// Number of biome sections in a modern (`>= 1.18.30`) chunk column.
pub const BIOME_SECTION_COUNT: usize = 24;

/// World-space minimum Y of the modern overworld.
pub const WORLD_MIN_Y: i32 = -64;

/// World-space exclusive maximum Y of the modern overworld.
pub const WORLD_MAX_Y_EXCLUSIVE: i32 = 320;

/// Sentinel `bpb` meaning "copy the previous section".
pub const BIOME_SENTINEL_BPB: u8 = 127;

/// Errors produced while decoding or encoding a `Data3D` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Data3DError {
    /// Underlying codec error (truncated input).
    Codec(CodecError),
    /// Payload shorter than the 512-byte heightmap.
    TruncatedHeightmap,
    /// Section header carried an unsupported bits-per-block width.
    InvalidBitsPerBlock(u8),
    /// A repeat sentinel appeared with no previous section to copy.
    SentinelWithoutPrevious {
        /// Zero-based section index.
        section: usize,
    },
    /// Palette length was `<= 0`, above `4096`, or above what `bpb` can address.
    InvalidPaletteLength {
        /// Zero-based section index.
        section: usize,
        /// Offending palette length.
        length: i32,
    },
    /// A packed palette index referenced a missing palette entry.
    InvalidPaletteIndex {
        /// Zero-based section index.
        section: usize,
        /// Out-of-range index.
        index: u32,
        /// Actual palette length.
        palette_len: usize,
    },
    /// Record had a different number of sections than expected.
    WrongSectionCount {
        /// Expected section count.
        expected: usize,
        /// Actual section count.
        actual: usize,
    },
    /// Extra bytes remained after the final section.
    UnexpectedTrailingBytes {
        /// Number of unconsumed bytes.
        left: usize,
    },
    /// `indices` length was not 4096 during encoding.
    InvalidIndexCount {
        /// Zero-based section index.
        section: usize,
        /// Actual index count.
        count: usize,
    },
}

impl From<CodecError> for Data3DError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl fmt::Display for Data3DError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::TruncatedHeightmap => {
                write!(f, "Data3D payload shorter than {HEIGHTMAP_BYTES} bytes")
            }
            Self::InvalidBitsPerBlock(b) => write!(f, "invalid biome bits-per-block width {b}"),
            Self::SentinelWithoutPrevious { section } => write!(
                f,
                "biome section {section} repeats the previous section but none exists"
            ),
            Self::InvalidPaletteLength { section, length } => write!(
                f,
                "biome section {section} has invalid palette length {length}"
            ),
            Self::InvalidPaletteIndex {
                section,
                index,
                palette_len,
            } => write!(
                f,
                "biome section {section} palette index {index} out of bounds (len {palette_len})"
            ),
            Self::WrongSectionCount { expected, actual } => {
                write!(
                    f,
                    "Data3D held {actual} biome sections, expected {expected}"
                )
            }
            Self::UnexpectedTrailingBytes { left } => {
                write!(f, "{left} unexpected trailing bytes after Data3D sections")
            }
            Self::InvalidIndexCount { section, count } => write!(
                f,
                "biome section {section} has {count} indices (expected {SUBCHUNK_VOLUME})"
            ),
        }
    }
}

impl std::error::Error for Data3DError {}

/// One `16x16x16` paletted biome section (`YZX` index order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiomeSection {
    /// Bits per index (`0, 1, 2, 3, 4, 5, 6, 8, 16`).
    pub bits_per_block: u8,
    /// Biome IDs.
    pub palette: Vec<i32>,
    /// 4096 linear `YZX` palette indices.
    pub indices: Vec<u16>,
}

impl BiomeSection {
    /// A uniform section holding `biome` everywhere.
    #[must_use]
    pub fn uniform(biome: i32) -> Self {
        Self {
            bits_per_block: 0,
            palette: vec![biome],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }
    }

    /// Biome ID at local `(x, y, z)` (`0..16`), or `None` out of bounds.
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> Option<i32> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        let index = *self.indices.get(yzx_index(x, y, z))?;
        self.palette.get(usize::from(index)).copied()
    }

    fn words_for(bpb: u8) -> usize {
        if bpb == 0 {
            return 0;
        }
        let blocks_per_word = 32usize / usize::from(bpb);
        SUBCHUNK_VOLUME.div_ceil(blocks_per_word)
    }

    fn max_palette_len(bpb: u8) -> usize {
        if bpb == 0 {
            1
        } else if bpb == 16 {
            SUBCHUNK_VOLUME
        } else {
            (1usize << bpb).min(SUBCHUNK_VOLUME)
        }
    }

    /// Decodes one section; `previous` supports the `127` repeat sentinel.
    fn decode(
        r: &mut ByteReader<'_>,
        previous: Option<&Self>,
        section: usize,
    ) -> Result<Self, Data3DError> {
        let header = r.read_u8()?;
        let bpb = header >> 1;
        if bpb == BIOME_SENTINEL_BPB {
            let previous = previous.ok_or(Data3DError::SentinelWithoutPrevious { section })?;
            return Ok(previous.clone());
        }
        if !VALID_BPB.contains(&bpb) {
            return Err(Data3DError::InvalidBitsPerBlock(bpb));
        }

        let indices = if bpb == 0 {
            vec![0u16; SUBCHUNK_VOLUME]
        } else {
            let blocks_per_word = 32usize / usize::from(bpb);
            let mask = (1u32 << bpb) - 1;
            let mut out = Vec::with_capacity(SUBCHUNK_VOLUME);
            for _ in 0..Self::words_for(bpb) {
                let word = r.read_u32_le()?;
                for slot in 0..blocks_per_word {
                    if out.len() == SUBCHUNK_VOLUME {
                        break;
                    }
                    out.push(((word >> (slot * usize::from(bpb))) & mask) as u16);
                }
            }
            out
        };

        let palette_len = if bpb == 0 {
            1
        } else {
            let raw = r.read_i32_le()?;
            let max = Self::max_palette_len(bpb);
            if raw <= 0 || raw as usize > max {
                return Err(Data3DError::InvalidPaletteLength {
                    section,
                    length: raw,
                });
            }
            raw as usize
        };
        let mut palette = Vec::with_capacity(palette_len);
        for _ in 0..palette_len {
            palette.push(r.read_i32_le()?);
        }
        for &index in &indices {
            if usize::from(index) >= palette.len() {
                return Err(Data3DError::InvalidPaletteIndex {
                    section,
                    index: u32::from(index),
                    palette_len: palette.len(),
                });
            }
        }
        Ok(Self {
            bits_per_block: bpb,
            palette,
            indices,
        })
    }

    /// Decodes one network biome palette section (`LevelChunk` payload).
    ///
    /// Verified against pinned PMMP `5.24.0`
    /// `ChunkSerializer::serializeBiomePalette`: one header byte
    /// `(bpb << 1) | runtime_bit`, packed YZX `u32 LE` words when `bpb > 0`,
    /// a zigzag-varint palette count when `bpb > 0`, and zigzag-varint biome
    /// IDs (no disk heightmap and no fixed-width `i32 LE` palette).
    pub fn decode_network(r: &mut ByteReader<'_>, section: usize) -> Result<Self, Data3DError> {
        let header = r.read_u8()?;
        let bpb = header >> 1;
        if !VALID_BPB.contains(&bpb) {
            return Err(Data3DError::InvalidBitsPerBlock(bpb));
        }

        let indices = if bpb == 0 {
            vec![0u16; SUBCHUNK_VOLUME]
        } else {
            let blocks_per_word = 32usize / usize::from(bpb);
            let mask = (1u32 << bpb) - 1;
            let mut out = Vec::with_capacity(SUBCHUNK_VOLUME);
            for _ in 0..Self::words_for(bpb) {
                let word = r.read_u32_le()?;
                for slot in 0..blocks_per_word {
                    if out.len() == SUBCHUNK_VOLUME {
                        break;
                    }
                    out.push(((word >> (slot * usize::from(bpb))) & mask) as u16);
                }
            }
            out
        };

        let palette_len = if bpb == 0 {
            1
        } else {
            let raw = r.read_var_i32()?;
            let max = Self::max_palette_len(bpb);
            if raw <= 0 || raw as usize > max {
                return Err(Data3DError::InvalidPaletteLength {
                    section,
                    length: raw,
                });
            }
            raw as usize
        };
        let mut palette = Vec::with_capacity(palette_len.min(64));
        for _ in 0..palette_len {
            palette.push(r.read_var_i32()?);
        }
        for &index in &indices {
            if usize::from(index) >= palette.len() {
                return Err(Data3DError::InvalidPaletteIndex {
                    section,
                    index: u32::from(index),
                    palette_len: palette.len(),
                });
            }
        }
        Ok(Self {
            bits_per_block: bpb,
            palette,
            indices,
        })
    }

    /// Encodes this section in network biome-palette form (runtime flag set,
    /// zigzag-varint palette count and IDs).
    pub fn encode_network(&self, w: &mut ByteWriter, section: usize) -> Result<(), Data3DError> {
        let bpb = self.bits_per_block;
        if !VALID_BPB.contains(&bpb) {
            return Err(Data3DError::InvalidBitsPerBlock(bpb));
        }
        if self.indices.len() != SUBCHUNK_VOLUME {
            return Err(Data3DError::InvalidIndexCount {
                section,
                count: self.indices.len(),
            });
        }
        let max = Self::max_palette_len(bpb);
        if self.palette.is_empty() || self.palette.len() > max {
            return Err(Data3DError::InvalidPaletteLength {
                section,
                length: self.palette.len() as i32,
            });
        }
        let max_index = if bpb == 16 {
            u32::from(u16::MAX)
        } else {
            (1u32 << bpb) - 1
        };
        for &index in &self.indices {
            if u32::from(index) > max_index || usize::from(index) >= self.palette.len() {
                return Err(Data3DError::InvalidPaletteIndex {
                    section,
                    index: u32::from(index),
                    palette_len: self.palette.len(),
                });
            }
        }

        w.write_u8((bpb << 1) | 1);
        if bpb > 0 {
            let blocks_per_word = 32usize / usize::from(bpb);
            let mut cursor = 0usize;
            while cursor < SUBCHUNK_VOLUME {
                let mut word = 0u32;
                for slot in 0..blocks_per_word {
                    if cursor >= SUBCHUNK_VOLUME {
                        break;
                    }
                    word |= u32::from(self.indices[cursor]) << (slot * usize::from(bpb));
                    cursor += 1;
                }
                w.write_u32_le(word);
            }
            w.write_var_i32(self.palette.len() as i32);
        }
        for biome in &self.palette {
            w.write_var_i32(*biome);
        }
        Ok(())
    }

    /// Encodes this section explicitly (never emits the repeat sentinel).
    fn encode(&self, w: &mut ByteWriter, section: usize) -> Result<(), Data3DError> {
        let bpb = self.bits_per_block;
        if !VALID_BPB.contains(&bpb) {
            return Err(Data3DError::InvalidBitsPerBlock(bpb));
        }
        if self.indices.len() != SUBCHUNK_VOLUME {
            return Err(Data3DError::InvalidIndexCount {
                section,
                count: self.indices.len(),
            });
        }
        let max = Self::max_palette_len(bpb);
        if self.palette.is_empty() || self.palette.len() > max {
            return Err(Data3DError::InvalidPaletteLength {
                section,
                length: self.palette.len() as i32,
            });
        }
        let max_index = if bpb == 16 {
            u32::from(u16::MAX)
        } else {
            (1u32 << bpb) - 1
        };
        for &index in &self.indices {
            if u32::from(index) > max_index || usize::from(index) >= self.palette.len() {
                return Err(Data3DError::InvalidPaletteIndex {
                    section,
                    index: u32::from(index),
                    palette_len: self.palette.len(),
                });
            }
        }

        w.write_u8(bpb << 1);
        if bpb > 0 {
            let blocks_per_word = 32usize / usize::from(bpb);
            let mut cursor = 0usize;
            while cursor < SUBCHUNK_VOLUME {
                let mut word = 0u32;
                for slot in 0..blocks_per_word {
                    if cursor >= SUBCHUNK_VOLUME {
                        break;
                    }
                    word |= u32::from(self.indices[cursor]) << (slot * usize::from(bpb));
                    cursor += 1;
                }
                w.write_u32_le(word);
            }
            w.write_i32_le(self.palette.len() as i32);
        }
        for biome in &self.palette {
            w.write_i32_le(*biome);
        }
        Ok(())
    }
}

/// Decoded `Data3D` record: heightmap + 24 biome sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data3D {
    /// Raw `256 x i16 LE` heightmap (order not yet verified against a live save).
    pub heightmap: [i16; 256],
    /// 24 biome sections; section `i` covers world Y `-64 + i*16 .. -64 + i*16 + 16`.
    pub sections: Vec<BiomeSection>,
}

impl Data3D {
    /// Builds a 24-section overworld `Data3D` from network biome sections.
    ///
    /// Network `LevelChunk` payloads carry dimension-specific biome sections
    /// (Overworld 24, Nether 8, End 16) and no heightmap; the heightmap is
    /// zero-filled until computed from blocks.
    pub fn from_network_sections(
        dimension: DimensionId,
        sections: Vec<BiomeSection>,
    ) -> Result<Self, Data3DError> {
        let expected = match dimension {
            DimensionId::Overworld => BIOME_SECTION_COUNT,
            DimensionId::Nether => 8,
            DimensionId::End => 16,
        };
        if sections.len() != expected {
            return Err(Data3DError::WrongSectionCount {
                expected,
                actual: sections.len(),
            });
        }
        let fallback = sections
            .first()
            .and_then(|section| section.palette.first().copied())
            .unwrap_or(0);
        let mut out = vec![BiomeSection::uniform(fallback); BIOME_SECTION_COUNT];
        let base_index = match dimension {
            DimensionId::Overworld => 0,
            DimensionId::Nether | DimensionId::End => 4,
        };
        for (offset, section) in sections.into_iter().enumerate() {
            let index = base_index + offset;
            if index < BIOME_SECTION_COUNT {
                out[index] = section;
            }
        }
        Ok(Self {
            heightmap: [0i16; 256],
            sections: out,
        })
    }
    /// Decodes a `Data3D` record expecting exactly 24 sections.
    pub fn decode(bytes: &[u8]) -> Result<Self, Data3DError> {
        Self::decode_with_section_count(bytes, BIOME_SECTION_COUNT)
    }

    /// Decodes exactly one `Data3D` (heightmap + 24 sections) from the
    /// start of `bytes` and returns it with the unconsumed remainder.
    ///
    /// The network `LevelChunk` payload (protocol `766`) embeds the
    /// biome/heightmap section **without a leading tag** and continues with
    /// Network LE NBT block entities, so the record length must be derived
    /// from the encoding itself instead of demanding an exact slice.
    pub fn decode_prefix(bytes: &[u8]) -> Result<(Self, &[u8]), Data3DError> {
        if bytes.len() < HEIGHTMAP_BYTES {
            return Err(Data3DError::TruncatedHeightmap);
        }
        let mut r = ByteReader::new(bytes);
        let mut heightmap = [0i16; 256];
        for height in &mut heightmap {
            *height = r.read_i16_le()?;
        }
        let mut sections = Vec::with_capacity(BIOME_SECTION_COUNT);
        for section in 0..BIOME_SECTION_COUNT {
            if r.rest().is_empty() {
                return Err(Data3DError::WrongSectionCount {
                    expected: BIOME_SECTION_COUNT,
                    actual: section,
                });
            }
            let decoded = BiomeSection::decode(&mut r, sections.last(), section)?;
            sections.push(decoded);
        }
        Ok((
            Self {
                heightmap,
                sections,
            },
            r.rest(),
        ))
    }

    /// Decodes a `Data3D` record expecting `section_count` sections.
    pub fn decode_with_section_count(
        bytes: &[u8],
        section_count: usize,
    ) -> Result<Self, Data3DError> {
        if bytes.len() < HEIGHTMAP_BYTES {
            return Err(Data3DError::TruncatedHeightmap);
        }
        let mut r = ByteReader::new(bytes);
        let mut heightmap = [0i16; 256];
        for height in &mut heightmap {
            *height = r.read_i16_le()?;
        }
        let mut sections = Vec::with_capacity(section_count);
        for section in 0..section_count {
            if r.rest().is_empty() {
                return Err(Data3DError::WrongSectionCount {
                    expected: section_count,
                    actual: section,
                });
            }
            let decoded = BiomeSection::decode(&mut r, sections.last(), section)?;
            sections.push(decoded);
        }
        if !r.rest().is_empty() {
            return Err(Data3DError::UnexpectedTrailingBytes {
                left: r.rest().len(),
            });
        }
        Ok(Self {
            heightmap,
            sections,
        })
    }

    /// Encodes heightmap + all 24 sections; inverse of [`Data3D::decode`].
    pub fn encode(&self) -> Result<Vec<u8>, Data3DError> {
        if self.sections.len() != BIOME_SECTION_COUNT {
            return Err(Data3DError::WrongSectionCount {
                expected: BIOME_SECTION_COUNT,
                actual: self.sections.len(),
            });
        }
        let mut w = ByteWriter::new();
        for height in &self.heightmap {
            w.write_i16_le(*height);
        }
        for (index, section) in self.sections.iter().enumerate() {
            section.encode(&mut w, index)?;
        }
        Ok(w.into_bytes())
    }

    /// Biome ID at column-local `(x, world_y, z)`; `world_y` in `-64..=319`.
    #[must_use]
    pub fn biome(&self, x: usize, world_y: i32, z: usize) -> Option<i32> {
        if x >= 16 || z >= 16 {
            return None;
        }
        let offset = world_y.checked_sub(WORLD_MIN_Y)?;
        if !(0..WORLD_MAX_Y_EXCLUSIVE - WORLD_MIN_Y).contains(&offset) {
            return None;
        }
        let section = self.sections.get(usize::try_from(offset).ok()? >> 4)?;
        section.get(x, (offset & 0x0F) as usize, z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varied_section() -> BiomeSection {
        let mut section = BiomeSection {
            bits_per_block: 1,
            palette: vec![1, 193],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        };
        section.indices[yzx_index(0, 0, 0)] = 1;
        section.indices[yzx_index(15, 15, 15)] = 1;
        section.indices[yzx_index(7, 3, 9)] = 1;
        section
    }

    fn sample_data3d() -> Data3D {
        let mut heightmap = [0i16; 256];
        heightmap[0] = -64;
        heightmap[255] = 319;
        let mut sections = vec![varied_section()];
        for _ in 1..BIOME_SECTION_COUNT {
            sections.push(BiomeSection::uniform(1));
        }
        Data3D {
            heightmap,
            sections,
        }
    }

    #[test]
    fn uniform_and_varied_sections_roundtrip() {
        let data = sample_data3d();
        let bytes = data.encode().expect("encode");
        let varied_size = 1 + 128 * 4 + 4 + 2 * 4;
        assert_eq!(bytes.len(), HEIGHTMAP_BYTES + varied_size + 23 * (1 + 4));
        let decoded = Data3D::decode(&bytes).expect("decode");
        assert_eq!(decoded, data);
    }

    #[test]
    fn biome_query_maps_world_y_into_sections() {
        let mut data = sample_data3d();
        data.sections[BIOME_SECTION_COUNT - 1] = BiomeSection::uniform(193);
        assert_eq!(data.biome(0, -64, 0), Some(193));
        assert_eq!(data.biome(7, -61, 9), Some(193));
        assert_eq!(data.biome(15, -49, 15), Some(193));
        assert_eq!(data.biome(0, -63, 0), Some(1));
        assert_eq!(data.biome(5, -48, 5), Some(1));
        assert_eq!(data.biome(3, 304, 3), Some(193));
        assert_eq!(data.biome(3, 319, 3), Some(193));
        assert_eq!(data.biome(0, -65, 0), None);
        assert_eq!(data.biome(0, 320, 0), None);
        assert_eq!(data.biome(16, 0, 0), None);
        assert_eq!(data.biome(0, 0, 16), None);
    }

    #[test]
    fn sentinel_section_copies_previous_and_cannot_lead() {
        let data = sample_data3d();
        let mut bytes = Vec::new();
        for h in &data.heightmap {
            bytes.extend_from_slice(&h.to_le_bytes());
        }
        let mut w = ByteWriter::new();
        varied_section().encode(&mut w, 0).unwrap();
        bytes.extend_from_slice(&w.into_bytes());
        for _ in 1..BIOME_SECTION_COUNT {
            bytes.push(BIOME_SENTINEL_BPB << 1);
        }
        let decoded = Data3D::decode(&bytes).expect("sentinels decode");
        assert!(decoded.sections.iter().all(|s| *s == varied_section()));

        let mut leading = vec![0u8; HEIGHTMAP_BYTES];
        leading.push(BIOME_SENTINEL_BPB << 1);
        assert_eq!(
            Data3D::decode(&leading),
            Err(Data3DError::SentinelWithoutPrevious { section: 0 })
        );
    }

    #[test]
    fn bpb0_roundtrips_minimal_form_and_rejects_bad_payloads() {
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        for section in 0..BIOME_SECTION_COUNT {
            bytes.push(0u8);
            bytes.extend_from_slice(&(if section == 0 { 193i32 } else { 1 }).to_le_bytes());
        }
        let decoded = Data3D::decode(&bytes).expect("decode");
        assert_eq!(decoded.sections[0], BiomeSection::uniform(193));
        assert_eq!(decoded.encode().unwrap(), bytes);

        let mut bad_bpb = vec![0u8; HEIGHTMAP_BYTES];
        bad_bpb.push(9 << 1);
        assert_eq!(
            Data3D::decode(&bad_bpb),
            Err(Data3DError::InvalidBitsPerBlock(9))
        );

        let mut bad_index = vec![0u8; HEIGHTMAP_BYTES];
        bad_index.push(1 << 1);
        bad_index.extend_from_slice(&[0xFF; 4]);
        for _ in 0..127 {
            bad_index.extend_from_slice(&[0u8; 4]);
        }
        bad_index.extend_from_slice(&1i32.to_le_bytes());
        bad_index.extend_from_slice(&1i32.to_le_bytes());
        assert!(matches!(
            Data3D::decode(&bad_index),
            Err(Data3DError::InvalidPaletteIndex { index: 1, .. })
        ));

        let mut bad_palette = vec![0u8; HEIGHTMAP_BYTES];
        bad_palette.push(1 << 1);
        for _ in 0..128 {
            bad_palette.extend_from_slice(&[0u8; 4]);
        }
        bad_palette.extend_from_slice(&0i32.to_le_bytes());
        assert!(matches!(
            Data3D::decode(&bad_palette),
            Err(Data3DError::InvalidPaletteLength { length: 0, .. })
        ));
    }

    #[test]
    fn rejects_truncation_trailing_and_wrong_section_count() {
        assert_eq!(
            Data3D::decode(&[0u8; 511]),
            Err(Data3DError::TruncatedHeightmap)
        );
        let bytes = sample_data3d().encode().unwrap();
        assert!(matches!(
            Data3D::decode(&bytes[..HEIGHTMAP_BYTES + 6]),
            Err(Data3DError::Codec(_))
        ));
        let mut extended = bytes.clone();
        extended.push(0);
        assert_eq!(
            Data3D::decode(&extended),
            Err(Data3DError::UnexpectedTrailingBytes { left: 1 })
        );
        let mut short = bytes.clone();
        short.truncate(short.len() - 5);
        assert_eq!(
            Data3D::decode(&short),
            Err(Data3DError::WrongSectionCount {
                expected: BIOME_SECTION_COUNT,
                actual: 23
            })
        );
        assert!(Data3D::decode_with_section_count(&short, 23).is_ok());
    }

    #[test]
    fn encode_validates_section_invariants() {
        let mut data = sample_data3d();
        data.sections.truncate(23);
        assert_eq!(
            data.encode(),
            Err(Data3DError::WrongSectionCount {
                expected: 24,
                actual: 23
            })
        );
        let mut data = sample_data3d();
        data.sections[0].bits_per_block = 7;
        assert_eq!(data.encode(), Err(Data3DError::InvalidBitsPerBlock(7)));
        let mut data = sample_data3d();
        data.sections[0].indices.pop();
        assert_eq!(
            data.encode(),
            Err(Data3DError::InvalidIndexCount {
                section: 0,
                count: SUBCHUNK_VOLUME - 1
            })
        );
        let mut data = sample_data3d();
        data.sections[0].palette = vec![1, 2, 3];
        assert_eq!(
            data.encode(),
            Err(Data3DError::InvalidPaletteLength {
                section: 0,
                length: 3
            })
        );
    }

    #[test]
    fn word_counts_cover_all_palette_widths() {
        for bpb in [1u8, 2, 3, 4, 5, 6, 8, 16] {
            let blocks = 32usize / usize::from(bpb);
            assert!(BiomeSection::words_for(bpb) * blocks >= SUBCHUNK_VOLUME);
        }
        assert_eq!(BiomeSection::words_for(0), 0);
        assert_eq!(BiomeSection::words_for(1), 128);
        assert_eq!(BiomeSection::words_for(3), 410);
        assert_eq!(BiomeSection::words_for(16), 2048);
    }
    #[test]
    fn network_biome_sections_match_pmpm_varint_layout() {
        let uniform = BiomeSection::uniform(7);
        let mut w = ByteWriter::new();
        uniform.encode_network(&mut w, 0).unwrap();
        assert_eq!(w.as_bytes(), &[0x01, 0x0E]);
        let mut r = ByteReader::new(w.as_bytes());
        assert_eq!(BiomeSection::decode_network(&mut r, 0).unwrap(), uniform);
        assert!(r.is_empty());

        let mut varied = BiomeSection::uniform(1);
        varied.bits_per_block = 1;
        varied.palette = vec![1, 2];
        varied.indices[0] = 1;
        let mut w = ByteWriter::new();
        varied.encode_network(&mut w, 3).unwrap();
        let bytes = w.as_bytes();
        assert_eq!(bytes.len(), 1 + 128 * 4 + 1 + 2);
        assert_eq!(&bytes[..5], &[0x03, 0x01, 0x00, 0x00, 0x00]);
        assert_eq!(&bytes[bytes.len() - 3..], &[0x04, 0x02, 0x04]);
        let mut r = ByteReader::new(bytes);
        assert_eq!(BiomeSection::decode_network(&mut r, 3).unwrap(), varied);
        assert!(r.is_empty());
    }
}
