//! Bedrock Edition `1.21.50` / `1.21.51` `Data3D` (tag `0x2B`) heightmap and
//! 3D paletted biome section codecs.
//!
//! Layout notes (`RES-005` / `UNK-005` update):
//! - Heightmap: `512` bytes (`256` entries × 2-byte LE, column index `(z << 4) | x`).
//!   Stored raw as `[i16; 256]` (caller applies dimension `min_y` semantics; verify
//!   raw `u16` offset vs signed `i16` against a live `1.21.50`/`1.21.51` save).
//! - Followed by bottom-to-top `16x16x16` 3D biome sections (`YZX` order).
//!   Modern chunk versions (`>= 40`, including `1.21.50`/`1.21.51`) carry `24`
//!   sections covering world Y `-64..=319`; older `1.18` betas carried
//!   `25`/`32`/`65`. This standalone codec is version-agnostic and accepts any
//!   count up to [`MAX_BIOME_SECTIONS`]; the chunk/version layer enforces the
//!   per-version count.
//!   - Header byte is `bpb << 1` (bit `0 == 0` on disk); decoders take
//!     `header >> 1` as the bits-per-block value.
//!   - `bpb == 127` (header `0xFE` or `0xFF`): inherit/copy the previous section
//!     verbatim, consuming no further bytes. A sentinel in the first section is
//!     invalid.
//!   - `bpb == 0` (header `0x00`): no packed words and **no palette length**;
//!     one `i32 LE` biome ID follows and is repeated for all 4096 cells.
//!   - `bpb > 0` (header `bpb << 1`): `word_count` × `u32 LE` packed `YZX`
//!     indices, `i32 LE` palette length, then `palette_len` × `i32 LE` biome IDs.
//!
//! Wire format verified against pinned `pmmp/PocketMine-MP@5.44.3`
//! `src/world/format/io/leveldb/LevelDB.php` (`deserialize3dBiomes`,
//! `deserializeBiomePalette`, `serializeBiomePalette`,
//! `getExpected3dBiomesCount`) and `src/world/format/Chunk.php`
//! (`MIN_SUBCHUNK_INDEX = -4`, `MAX_SUBCHUNK_INDEX = 19`).

use crate::subchunk::{SUBCHUNK_VOLUME, SubChunkError, VALID_BPB, yzx_index};
use bol_codec::{ByteReader, ByteWriter};

/// Wire header byte marking a biome section that inherits/copies the previous section.
///
/// Decoding checks `header >> 1 == 127`, so both `0xFE` and `0xFF` are
/// accepted as the sentinel; encoding canonicalizes to `0xFF`.
pub const BIOME_SECTION_INHERIT_HEADER: u8 = 0xFF;

/// Sentinel bits-per-block value (`header >> 1 == 127`) meaning "copy the
/// previous biome section verbatim".
pub const BIOME_SENTINEL_BPB: u8 = 127;

/// Number of 3D biome sections in a modern (`>= 1.18.30`) chunk column,
/// covering overworld world Y `-64..=319` (signed section Y `-4..=19`).
pub const BIOME_SECTION_COUNT: usize = 24;

/// Maximum number of biome sections accepted when decoding an untrusted `Data3D` record.
pub const MAX_BIOME_SECTIONS: usize = 32;

/// One `16x16x16` 3D biome section inside a `Data3D` (`0x2B`) record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BiomeSection {
    /// Wire header `0xFF`: inherit/copy biome data from the preceding subchunk section.
    Inherit,
    /// Paletted 3D numeric biome IDs (`YZX` order, `4096` entries).
    Paletted {
        /// Packing bit width (`0, 1, 2, 3, 4, 5, 6, 8, 16`).
        bits_per_block: u8,
        /// Numeric Bedrock biome ID palette (`i32 LE` on disk).
        palette: Vec<i32>,
        /// Linear `YZX` indices into `palette` (`4096` entries).
        indices: Vec<u16>,
    },
}

impl BiomeSection {
    /// Constructs a uniform single-biome section (`bits_per_block == 0`).
    #[must_use]
    pub fn uniform(biome_id: i32) -> Self {
        Self::Paletted {
            bits_per_block: 0,
            palette: vec![biome_id],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }
    }

    /// Decodes one `Data3D` biome section from `r`.
    ///
    /// The disk header is `bpb << 1`; decoding uses `header >> 1`, so the
    /// inherit sentinel matches both `0xFE` and `0xFF` (PMMP-compatible).
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self, SubChunkError> {
        let header = r.read_u8()?;
        let bpb = header >> 1;
        if bpb == BIOME_SENTINEL_BPB {
            return Ok(Self::Inherit);
        }
        if !VALID_BPB.contains(&bpb) {
            return Err(SubChunkError::InvalidBitsPerBlock(bpb));
        }

        if bpb == 0 {
            let biome_id = r.read_i32_le()?;
            return Ok(Self::Paletted {
                bits_per_block: 0,
                palette: vec![biome_id],
                indices: vec![0u16; SUBCHUNK_VOLUME],
            });
        }

        let blocks_per_word = 32usize / usize::from(bpb);
        let word_count = SUBCHUNK_VOLUME.div_ceil(blocks_per_word);
        let mask = (1u32 << bpb) - 1;
        let mut indices = Vec::with_capacity(SUBCHUNK_VOLUME);
        for _ in 0..word_count {
            let word = r.read_u32_le()?;
            for slot in 0..blocks_per_word {
                if indices.len() == SUBCHUNK_VOLUME {
                    break;
                }
                indices.push(((word >> (slot * usize::from(bpb))) & mask) as u16);
            }
        }

        let palette_len = r.read_u32_le()? as usize;
        if palette_len == 0 || palette_len > SUBCHUNK_VOLUME {
            return Err(SubChunkError::InvalidPaletteIndex {
                index: palette_len as u32,
                palette_len: 0,
            });
        }
        let mut palette = Vec::with_capacity(palette_len.min(64));
        for _ in 0..palette_len {
            palette.push(r.read_i32_le()?);
        }
        for &idx in &indices {
            if usize::from(idx) >= palette.len() {
                return Err(SubChunkError::InvalidPaletteIndex {
                    index: u32::from(idx),
                    palette_len: palette.len(),
                });
            }
        }

        Ok(Self::Paletted {
            bits_per_block: bpb,
            palette,
            indices,
        })
    }

    /// Encodes this biome section into `w` using disk `Data3D` format (`bpb << 1`).
    pub fn encode(&self, w: &mut ByteWriter) -> Result<(), SubChunkError> {
        match self {
            Self::Inherit => {
                w.write_u8(BIOME_SECTION_INHERIT_HEADER);
                Ok(())
            }
            Self::Paletted {
                bits_per_block,
                palette,
                indices,
            } => {
                let bpb = *bits_per_block;
                if !VALID_BPB.contains(&bpb) {
                    return Err(SubChunkError::InvalidBitsPerBlock(bpb));
                }
                if indices.len() != SUBCHUNK_VOLUME {
                    return Err(SubChunkError::InvalidPaletteIndex {
                        index: indices.len() as u32,
                        palette_len: SUBCHUNK_VOLUME,
                    });
                }
                if bpb == 0 {
                    if palette.len() != 1 {
                        return Err(SubChunkError::InvalidPaletteIndex {
                            index: palette.len() as u32,
                            palette_len: 1,
                        });
                    }
                    if let Some(&bad) = indices.iter().find(|&&i| i != 0) {
                        return Err(SubChunkError::InvalidPaletteIndex {
                            index: u32::from(bad),
                            palette_len: 1,
                        });
                    }
                    w.write_u8(0x00);
                    w.write_i32_le(palette[0]);
                    return Ok(());
                }
                if palette.is_empty() || palette.len() > SUBCHUNK_VOLUME {
                    return Err(SubChunkError::InvalidPaletteIndex {
                        index: palette.len() as u32,
                        palette_len: SUBCHUNK_VOLUME,
                    });
                }
                let max_bits_val = if bpb == 16 {
                    u32::from(u16::MAX)
                } else {
                    (1u32 << bpb) - 1
                };
                for &idx in indices {
                    if u32::from(idx) > max_bits_val || usize::from(idx) >= palette.len() {
                        return Err(SubChunkError::InvalidPaletteIndex {
                            index: u32::from(idx),
                            palette_len: palette.len(),
                        });
                    }
                }

                w.write_u8(bpb << 1);
                let blocks_per_word = 32usize / usize::from(bpb);
                let mut cursor = 0usize;
                while cursor < SUBCHUNK_VOLUME {
                    let mut word = 0u32;
                    for slot in 0..blocks_per_word {
                        if cursor >= SUBCHUNK_VOLUME {
                            break;
                        }
                        word |= u32::from(indices[cursor]) << (slot * usize::from(bpb));
                        cursor += 1;
                    }
                    w.write_u32_le(word);
                }
                w.write_u32_le(palette.len() as u32);
                for &biome_id in palette {
                    w.write_i32_le(biome_id);
                }
                Ok(())
            }
        }
    }
}

/// Decoded Bedrock `Data3D` (`0x2B`) chunk column record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data3D {
    /// Raw 256-entry (`16x16`) heightmap (`(z << 4) | x`).
    pub heightmap: [i16; 256],
    /// Bottom-to-top 3D biome sections (`24` for modern chunk versions `>= 40`,
    /// older betas used `25`/`32`/`65`).
    pub biome_sections: Vec<BiomeSection>,
}

impl Data3D {
    /// Decodes a complete `Data3D` payload (512-byte heightmap + biome sections).
    pub fn decode(bytes: &[u8]) -> Result<Self, SubChunkError> {
        if bytes.len() < 512 {
            return Err(SubChunkError::TruncatedHeightmap);
        }
        let mut r = ByteReader::new(bytes);
        let mut heightmap = [0i16; 256];
        for h in &mut heightmap {
            *h = r.read_i16_le()?;
        }
        let mut biome_sections = Vec::new();
        while !r.is_empty() {
            if biome_sections.len() >= MAX_BIOME_SECTIONS {
                return Err(SubChunkError::TooManyBiomeSections(
                    biome_sections.len() + 1,
                ));
            }
            let section = BiomeSection::decode(&mut r)?;
            if biome_sections.is_empty() && matches!(section, BiomeSection::Inherit) {
                return Err(SubChunkError::InvalidBiomeHeader(
                    BIOME_SECTION_INHERIT_HEADER,
                ));
            }
            biome_sections.push(section);
        }
        Ok(Self {
            heightmap,
            biome_sections,
        })
    }

    /// Encodes this `Data3D` record into bytes.
    pub fn encode(&self) -> Result<Vec<u8>, SubChunkError> {
        if self.biome_sections.len() > MAX_BIOME_SECTIONS {
            return Err(SubChunkError::TooManyBiomeSections(
                self.biome_sections.len(),
            ));
        }
        let mut w = ByteWriter::with_capacity(512 + self.biome_sections.len() * 5);
        for &h in &self.heightmap {
            w.write_i16_le(h);
        }
        for section in &self.biome_sections {
            section.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// Looks up the raw heightmap entry at column `(x, z)` (`0..16`).
    #[must_use]
    pub fn height_at(&self, x: usize, z: usize) -> Option<i16> {
        if x >= 16 || z >= 16 {
            return None;
        }
        Some(self.heightmap[(z << 4) | x])
    }

    /// Resolves the numeric biome ID at `(subchunk_index, x, y, z)`, following
    /// [`BiomeSection::Inherit`] backwards to the nearest preceding explicit section.
    #[must_use]
    pub fn biome_at(&self, subchunk_index: usize, x: usize, y: usize, z: usize) -> Option<i32> {
        if x >= 16 || y >= 16 || z >= 16 || subchunk_index >= self.biome_sections.len() {
            return None;
        }
        for idx in (0..=subchunk_index).rev() {
            match &self.biome_sections[idx] {
                BiomeSection::Inherit => continue,
                BiomeSection::Paletted {
                    palette, indices, ..
                } => {
                    let pal_idx = *indices.get(yzx_index(x, y, z))?;
                    return palette.get(usize::from(pal_idx)).copied();
                }
            }
        }
        None
    }
}
