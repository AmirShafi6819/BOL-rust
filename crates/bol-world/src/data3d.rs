//! Bedrock `Data3D` record codec (`0x2B`): 512-byte heightmap followed by 24
//! paletted 3D biome sections (`IMPL-018`).
//!
//! Every structural decision below is verified against pinned in-source
//! references, not guessed:
//!
//! - **Layout** — `Data3D` = `256 x i16 LE` heightmap + one paletted biome
//!   section per subchunk: **24 sections** for chunk format versions `>= 40`
//!   (`1.18.30`), which covers our `1.21.50`/`1.21.51` targets (version byte
//!   `41`). Older betas wrote `25`/`32`/`65` sections; those are rejected
//!   here. `[VERIFIED]` `pmmp/PocketMine-MP@5.23.3`
//!   `src/world/format/io/leveldb/LevelDB.php` (`getExpected3dBiomesCount`,
//!   pinned to `bedrock-data ~2.15.0+bedrock-1.21.50` by its `composer.json`).
//! - **Axis order & word packing** — biome sections use the exact same
//!   `YZX` order (`(x << 8) | (z << 4) | y`, `y` fastest) and `u32 LE`
//!   no-overflow word packing as SubChunk block storage, because PMMP decodes
//!   both through the same `PalettedBlockArray::fromData` with no
//!   transposition. `[VERIFIED]`
//!   `pmmp/ext-chunkutils2` `lib/PalettedBlockArray.h`
//!   (`getArrayOffset`: `x << 8 | z << 4 | y`; `find`: word `idx / blocks`,
//!   shift `idx % blocks * bits`) and `LevelDB.php::deserializeBiomePalette`.
//!   This resolves `UNK-005`.
//! - **Section header** — one byte, `bits_per_block << 1`; PMMP reads it as
//!   `getByte() >> 1` and always writes `bpb << 1` (bit `0` is `0` on disk
//!   and ignored on read). `[VERIFIED]` same files.
//! - **`127` sentinel** — a header decoding to `bpb == 127` means "this
//!   section is a byte-identical copy of the previous one" and consumes no
//!   further bytes (palette *and* words are cloned). A sentinel as the first
//!   section is corruption. `[VERIFIED]` `LevelDB.php::deserialize3dBiomes`
//!   (`if($bitsPerBlock === 127){ ... clone $previous; }`). This resolves the
//!   sentinel half of `UNK-005`.
//! - **Palette** — `i32 LE` count followed by `i32 LE` biome IDs; the count
//!   is **omitted** when `bits_per_block == 0` (a single entry is implied but
//!   still present, and zero words are stored). `[VERIFIED]`
//!   `LevelDB.php::deserializeBiomePalette`
//!   (`$paletteSize = $bitsPerBlock === 0 ? 1 : $stream->getLInt();`) and
//!   `ext-chunkutils2` `PalettedBlockArray<BPB_0>` (`PAYLOAD_SIZE = 0`,
//!   "expected exactly 1 palette entry"). This resolves the `bpb == 0` half
//!   of `UNK-006` for the disk format.
//!
//! Heightmap index order (`[i16; 256]` over the 16x16 column) is not
//! interpreted here because PMMP discards the heightmap on read
//! (`$binaryStream->get(512)`); the raw array is exposed until the order is
//! verified against a live save (remaining `UNK-005` residue).

use bol_codec::{ByteReader, ByteWriter, CodecError};

use crate::subchunk::{SUBCHUNK_VOLUME, VALID_BPB, yzx_index};

/// Size of the `Data3D` heightmap prefix: `256 x i16 LE`.
pub const HEIGHTMAP_BYTES: usize = 512;

/// Number of biome sections in a `>= 1.18.30` chunk column (`24`, covering
/// the `-64..=319` overworld).
pub const BIOME_SECTION_COUNT: usize = 24;

/// World-space minimum Y of the modern overworld (`-64`).
pub const WORLD_MIN_Y: i32 = -64;

/// World-space exclusive maximum Y of the modern overworld (`320`).
pub const WORLD_MAX_Y_EXCLUSIVE: i32 = 320;

/// Sentinel `bits_per_block` value (`127`, header byte `254` or `255`):
/// repeat the previous section verbatim.
pub const BIOME_SENTINEL_BPB: u8 = 127;

/// Errors produced while decoding or encoding a `Data3D` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Data3DError {
    /// Underlying codec error (unexpected end of input).
    Codec(CodecError),
    /// Payload shorter than the 512-byte heightmap.
    TruncatedHeightmap,
    /// A section header carried an invalid bits-per-block width.
    InvalidBitsPerBlock(u8),
    /// A `127`-sentinel section appeared with no previous section to copy.
    SentinelWithoutPrevious {
        /// Zero-based index of the offending section.
        section: usize,
    },
    /// A section's palette length was `<= 0` or `> 4096`.
    InvalidPaletteLength {
        /// Zero-based index of the offending section.
        section: usize,
        /// The invalid length that was read.
        length: i32,
    },
    /// A packed index pointed past the palette.
    InvalidPaletteIndex {
        /// Zero-based index of the offending section.
        section: usize,
        /// The out-of-range palette index.
        index: u32,
        /// Actual palette length.
        palette_len: usize,
    },
    /// Fewer or more sections than the expected `24` were present.
    WrongSectionCount {
        /// Sections the caller asked [`Data3D::decode`] to read.
        expected: usize,
        /// Sections actually decoded before the input ran out.
        actual: usize,
    },
    /// Extra bytes remained after the heightmap and all sections.
    UnexpectedTrailingBytes {
        /// How many unconsumed bytes were left.
        left: usize,
    },
}

impl From<CodecError> for Data3DError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl std::fmt::Display for Data3DError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::TruncatedHeightmap => {
                write!(f, "Data3D payload shorter than {HEIGHTMAP_BYTES} bytes")
            }
            Self::InvalidBitsPerBlock(b) => write!(f, "invalid biome bits-per-block width {b}"),
            Self::SentinelWithoutPrevious { section } => write!(
                f,
                "biome section {section} repeats the previous palette but none exists yet"
            ),
            Self::InvalidPaletteLength { section, length } => write!(
                f,
                "biome section {section} has invalid palette length {length} (must be 1..=4096)"
            ),
            Self::InvalidPaletteIndex {
                section,
                index,
                palette_len,
            } => write!(
                f,
                "biome section {section} palette index {index} out of bounds (len {palette_len})"
            ),
            Self::WrongSectionCount { expected, actual } => write!(
                f,
                "Data3D held {actual} biome sections, expected {expected}"
            ),
            Self::UnexpectedTrailingBytes { left } => {
                write!(
                    f,
                    "{left} unexpected trailing bytes after Data3D biome sections"
                )
            }
        }
    }
}

impl std::error::Error for Data3DError {}

/// One `16x16x16` paletted biome section: biome IDs in the palette, packed
/// YZX indices (same layout as [`crate::subchunk::PalettedStorage`], minus
/// the runtime/NBT palette distinction — disk biome palettes are always plain
/// `i32` biome IDs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiomeSection {
    /// Bits per index (`0, 1, 2, 3, 4, 5, 6, 8, 16`).
    pub bits_per_block: u8,
    /// Palette entries: biome IDs (`plains = 1`, `pale_garden = 193`, ...).
    pub palette: Vec<i32>,
    /// Linear YZX indices into `palette` (`4096` entries).
    pub indices: Vec<u16>,
}

impl BiomeSection {
    /// A section where every position holds `biome` (`bits_per_block = 0`).
    #[must_use]
    pub fn uniform(biome: i32) -> Self {
        Self {
            bits_per_block: 0,
            palette: vec![biome],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }
    }

    /// The biome at local `(x, y, z)` (`0..16`), or `None` out of bounds.
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> Option<i32> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        let index = *self.indices.get(yzx_index(x, y, z))?;
        self.palette.get(usize::from(index)).copied()
    }

    /// Number of packed `u32 LE` words for `bits_per_block`.
    fn word_count(bits_per_block: u8) -> usize {
        if bits_per_block == 0 {
            return 0;
        }
        let blocks_per_word = 32usize / usize::from(bits_per_block);
        SUBCHUNK_VOLUME.div_ceil(blocks_per_word)
    }

    /// Decodes one section from `r`, cloning `previous` verbatim for a `127`
    /// sentinel header.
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
            for _ in 0..Self::word_count(bpb) {
                let word = r.read_u32_le()?;
                for slot in 0..blocks_per_word {
                    if out.len() == SUBCHUNK_VOLUME {
                        break;
                    }
                    out.push(
                        u16::try_from((word >> (slot * usize::from(bpb))) & mask)
                            .expect("masked value always fits u16"),
                    );
                }
            }
            out
        };

        // The palette length is omitted when `bpb == 0` (a single entry is
        // implied) but the entry itself is always present.
        let palette_len = if bpb == 0 {
            1
        } else {
            let raw = r.read_i32_le()?;
            if raw <= 0 || raw as usize > SUBCHUNK_VOLUME {
                return Err(Data3DError::InvalidPaletteLength {
                    section,
                    length: raw,
                });
            }
            raw as usize
        };
        let mut palette = Vec::with_capacity(palette_len.min(64));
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

    /// Encodes this section into `w`. Never emits the `127` repeat-sentinel
    /// (each section is written out explicitly, which decoders accept
    /// everywhere a sentinel would be).
    fn encode(&self, w: &mut ByteWriter) -> Result<(), Data3DError> {
        let bpb = self.bits_per_block;
        if !VALID_BPB.contains(&bpb) {
            return Err(Data3DError::InvalidBitsPerBlock(bpb));
        }
        if self.indices.len() != SUBCHUNK_VOLUME {
            return Err(Data3DError::InvalidPaletteIndex {
                section: 0,
                index: self.indices.len() as u32,
                palette_len: SUBCHUNK_VOLUME,
            });
        }
        let expected_len = if bpb == 0 { 1 } else { 1usize << bpb };
        if self.palette.is_empty() || self.palette.len() > expected_len.max(1) {
            return Err(Data3DError::InvalidPaletteLength {
                section: 0,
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
                    section: 0,
                    index: u32::from(index),
                    palette_len: self.palette.len(),
                });
            }
        }

        // Bit 0 is always 0 on disk (PMMP writes `bpb << 1`).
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

/// A decoded `Data3D` record: the column heightmap plus one biome section per
/// subchunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data3D {
    /// Raw `256 x i16 LE` heightmap (index order not yet verified against a
    /// live save; exposed as-is rather than guessed).
    pub heightmap: [i16; 256],
    /// `24` biome sections, section `i` covering world Y
    /// `WORLD_MIN_Y + i*16 .. WORLD_MIN_Y + i*16 + 16`.
    pub sections: Vec<BiomeSection>,
}

impl Data3D {
    /// Decodes a `Data3D` record for our target chunk versions (`24`
    /// sections). Rejects truncated input, invalid palettes, sentinel misuse,
    /// and trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Data3DError`] on any structural violation.
    pub fn decode(bytes: &[u8]) -> Result<Self, Data3DError> {
        Self::decode_with_section_count(bytes, BIOME_SECTION_COUNT)
    }

    /// Decodes a `Data3D` record expecting `section_count` biome sections
    /// (only `24` occurs in our target versions; other counts existed in
    /// `1.18` betas and are rejected by [`Data3D::decode`]).
    ///
    /// # Errors
    ///
    /// Returns [`Data3DError`] on any structural violation.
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
                // The record ended cleanly after fewer sections: distinguish
                // this from corruption mid-section.
                return Err(Data3DError::WrongSectionCount {
                    expected: section_count,
                    actual: section,
                });
            }
            let decoded = BiomeSection::decode(&mut r, sections.last(), section)?;
            sections.push(decoded);
        }

        if r.rest().is_empty() {
            Ok(Self {
                heightmap,
                sections,
            })
        } else {
            Err(Data3DError::UnexpectedTrailingBytes {
                left: r.rest().len(),
            })
        }
    }

    /// Encodes this record: heightmap + all sections (never the `127`
    /// sentinel). Inverse of [`Data3D::decode`].
    ///
    /// # Errors
    ///
    /// Returns [`Data3DError`] if any section violates the format
    /// invariants.
    pub fn encode(&self) -> Result<Vec<u8>, Data3DError> {
        if self.sections.len() != BIOME_SECTION_COUNT {
            return Err(Data3DError::WrongSectionCount {
                expected: BIOME_SECTION_COUNT,
                actual: self.sections.len(),
            });
        }
        let mut w = ByteWriter::with_capacity(HEIGHTMAP_BYTES + 32 * BIOME_SECTION_COUNT);
        for height in &self.heightmap {
            w.write_i16_le(*height);
        }
        for section in &self.sections {
            section.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// The biome at column-local `(x, world_y, z)`. `x`/`z` are `0..16`;
    /// `world_y` spans the full `-64..=319` column. Returns `None` outside
    /// those bounds.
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
        // bpb 1, palette [plains=1, pale_garden=193]; a few set positions.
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
        let mut sections = Vec::with_capacity(BIOME_SECTION_COUNT);
        sections.push(varied_section());
        for _ in 1..BIOME_SECTION_COUNT {
            sections.push(BiomeSection::uniform(1));
        }
        Data3D {
            heightmap,
            sections,
        }
    }

    #[test]
    fn uniform_record_roundtrips_with_expected_size() {
        let data = sample_data3d();
        let bytes = data.encode().expect("encode");
        // 512 heightmap + varied bpb-1 section (1 + 128 words + len + 2
        // entries) + 23 uniform bpb-0 sections (1 + 1 entry).
        let varied_size = 1 + 128 * 4 + 4 + 2 * 4;
        assert_eq!(bytes.len(), HEIGHTMAP_BYTES + varied_size + 23 * (1 + 4));
        let decoded = Data3D::decode(&bytes).expect("decode");
        assert_eq!(decoded, data);
    }

    #[test]
    fn biome_query_maps_world_y_into_sections() {
        let mut data = sample_data3d();
        // Put pale_garden only in the top section (world y 304..=319).
        data.sections[BIOME_SECTION_COUNT - 1] = BiomeSection::uniform(193);

        // Section 0 spans world y -64..=-49; the varied palette puts
        // pale_garden (193) at local (0,0,0), (7,3,9), and (15,15,15).
        assert_eq!(data.biome(0, -64, 0), Some(193), "local (0,0,0)");
        assert_eq!(
            data.biome(7, -61, 9),
            Some(193),
            "local (7,3,9) = world y -61"
        );
        assert_eq!(data.biome(15, -49, 15), Some(193), "local (15,15,15)");
        // Unset positions and other sections stay plains.
        assert_eq!(data.biome(0, -63, 0), Some(1));
        assert_eq!(data.biome(5, -48, 5), Some(1), "section 1 is uniform");
        assert_eq!(
            data.biome(3, 304, 3),
            Some(193),
            "top section local y 0 = world y 304"
        );
        assert_eq!(
            data.biome(3, 319, 3),
            Some(193),
            "top section local y 15 = world y 319"
        );
        // Out-of-column queries.
        assert_eq!(data.biome(0, -65, 0), None);
        assert_eq!(data.biome(0, 320, 0), None);
        assert_eq!(data.biome(16, 0, 0), None);
        assert_eq!(data.biome(0, 0, 16), None);
    }

    #[test]
    fn varied_section_roundtrips_through_words() {
        let data = sample_data3d();
        let bytes = data.encode().expect("encode");
        let decoded = Data3D::decode(&bytes).expect("decode");
        // bpb 1 packs 32 blocks per word -> 128 words (512 bytes).
        assert_eq!(
            bytes.len(),
            HEIGHTMAP_BYTES + (1 + 128 * 4 + 4 + 2 * 4) + 23 * (1 + 4)
        );
        assert_eq!(decoded.sections[0], varied_section());
        assert_eq!(decoded.sections[1], BiomeSection::uniform(1));
    }

    #[test]
    fn sentinel_section_clones_the_previous_one() {
        let data = sample_data3d();
        // Hand-encode: heightmap + explicit section + 23 sentinel headers.
        let mut bytes = Vec::with_capacity(HEIGHTMAP_BYTES + 4 * 64);
        bytes.extend_from_slice(
            &data
                .heightmap
                .iter()
                .flat_map(|h| h.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        let mut w = ByteWriter::new();
        varied_section().encode(&mut w).expect("encode section");
        bytes.extend_from_slice(&w.into_bytes());
        for _ in 1..BIOME_SECTION_COUNT {
            bytes.push(BIOME_SENTINEL_BPB << 1);
        }

        let decoded = Data3D::decode(&bytes).expect("sentinels are valid");
        for section in &decoded.sections {
            assert_eq!(
                *section,
                varied_section(),
                "every section must equal the first"
            );
        }
    }

    #[test]
    fn sentinel_as_first_section_is_rejected() {
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        bytes.push(BIOME_SENTINEL_BPB << 1);
        assert_eq!(
            Data3D::decode(&bytes),
            Err(Data3DError::SentinelWithoutPrevious { section: 0 })
        );
    }

    #[test]
    fn bpb0_section_omits_length_and_words_but_keeps_one_entry() {
        // Header 0 (bpb 0), then exactly one i32 LE biome id.
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        bytes.push(0u8);
        bytes.extend_from_slice(&193i32.to_le_bytes());
        // 23 more minimal sections.
        for _ in 1..BIOME_SECTION_COUNT {
            bytes.push(0u8);
            bytes.extend_from_slice(&1i32.to_le_bytes());
        }
        let decoded = Data3D::decode(&bytes).expect("decode");
        assert_eq!(decoded.sections[0], BiomeSection::uniform(193));
        // Encoding the same structure reproduces the minimal form.
        let re_encoded = decoded.encode().expect("encode");
        assert_eq!(re_encoded, bytes);
    }

    #[test]
    fn rejects_invalid_bits_per_block() {
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        bytes.push(9 << 1); // bpb 9 is not a valid width
        assert_eq!(
            Data3D::decode(&bytes),
            Err(Data3DError::InvalidBitsPerBlock(9))
        );
    }

    #[test]
    fn rejects_out_of_range_palette_index() {
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        // bpb 1: 128 words; the first holds 32 all-ones indices (index 1),
        // the palette only has one entry.
        bytes.push(1 << 1);
        bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        for _ in 0..127 {
            bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        }
        bytes.extend_from_slice(&1i32.to_le_bytes()); // palette len 1
        bytes.extend_from_slice(&1i32.to_le_bytes()); // entry plains
        assert!(matches!(
            Data3D::decode(&bytes),
            Err(Data3DError::InvalidPaletteIndex {
                index: 1,
                palette_len: 1,
                ..
            })
        ));
    }

    #[test]
    fn rejects_invalid_palette_length() {
        let mut bytes = vec![0u8; HEIGHTMAP_BYTES];
        bytes.push(1 << 1);
        for _ in 0..128 {
            bytes.extend_from_slice(&[0u8; 4]);
        }
        bytes.extend_from_slice(&(-3i32).to_le_bytes());
        assert!(matches!(
            Data3D::decode(&bytes),
            Err(Data3DError::InvalidPaletteLength { length: -3, .. })
        ));
    }

    #[test]
    fn rejects_truncated_and_trailing_input() {
        assert_eq!(
            Data3D::decode(&[0u8; 511]),
            Err(Data3DError::TruncatedHeightmap)
        );

        let bytes = sample_data3d().encode().expect("encode");
        // Truncate mid-way through section 1.
        let truncated = &bytes[..HEIGHTMAP_BYTES + 6];
        assert!(matches!(
            Data3D::decode(truncated),
            Err(Data3DError::Codec(_))
        ));

        // Extra trailing byte.
        let mut extended = bytes.clone();
        extended.push(0);
        assert_eq!(
            Data3D::decode(&extended),
            Err(Data3DError::UnexpectedTrailingBytes { left: 1 })
        );
    }

    #[test]
    fn rejects_wrong_section_count_in_record() {
        let data = sample_data3d();
        let mut bytes = data.encode().expect("encode");
        // Drop the final 5 bytes (one bpb-0 section) -> only 23 present.
        bytes.truncate(bytes.len() - 5);
        assert_eq!(
            Data3D::decode(&bytes),
            Err(Data3DError::WrongSectionCount {
                expected: BIOME_SECTION_COUNT,
                actual: 23,
            })
        );
        // decode_with_section_count accepts the 23-section record.
        assert!(
            Data3D::decode_with_section_count(&bytes, 23).is_ok(),
            "explicit count must accept a matching record"
        );
    }

    #[test]
    fn word_count_matches_no_overflow_packing() {
        assert_eq!(BiomeSection::word_count(0), 0);
        assert_eq!(BiomeSection::word_count(1), 128); // 32 blocks/word
        assert_eq!(BiomeSection::word_count(3), 410); // 10/word + remainder
        assert_eq!(BiomeSection::word_count(5), 683); // 6/word + remainder
        assert_eq!(BiomeSection::word_count(6), 820); // 5/word + remainder
        assert_eq!(BiomeSection::word_count(8), 1024);
        assert_eq!(BiomeSection::word_count(16), 2048);
        for bpb in [1u8, 3, 5, 6] {
            let blocks = 32usize / usize::from(bpb);
            assert!(
                BiomeSection::word_count(bpb) * blocks >= SUBCHUNK_VOLUME,
                "bpb {bpb} must have room for all blocks"
            );
        }
    }
}
