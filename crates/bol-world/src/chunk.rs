//! Bedrock chunk column assembly (`IMPL-033`): loads, stores, and deletes a
//! complete chunk column (version, `Data3D`, signed-Y subchunks, finalization
//! state, block entities) through a raw key/value record store.
//!
//! LevelDB layout (`RES-005` / `EV-046`):
//!
//! | Tag | Record |
//! |---|---|
//! | `0x2C` | Chunk format version: exactly one byte (`40` or `41`) |
//! | `0x2B` | `Data3D`: heightmap + 24 biome sections |
//! | `0x2F` + `i8` | SubChunk v8/v9 keyed by signed section Y (`-4..=19`, e.g. `-4` is `0xFC`) |
//! | `0x36` | Finalization state: exactly one byte (`0`/`1`/`2`) |
//! | `0x31` | Block entities: concatenated uncompressed Disk LE NBT compounds |
//!
//! Legacy `0x76` version and `0x2D` `Data2D` chunks are rejected with typed
//! errors instead of being silently misread. Modern actor storage (`digp` /
//! `actorprefix`) is owned by [`crate::actors`] and [`crate::storage`], not by
//! this module.

use bol_codec::{ByteReader, ByteWriter};
use bol_core::{ChunkPos, DimensionId};
use bol_nbt::{
    DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_disk_compound,
    write_named_root,
};
use std::collections::BTreeMap;
use std::fmt;

use crate::data3d::{
    BIOME_SECTION_COUNT, BiomeSection, Data3D, Data3DError, WORLD_MAX_Y_EXCLUSIVE, WORLD_MIN_Y,
};
use crate::keys::{ChunkKeyTag, LevelDbKey, encode_chunk_key};
use crate::subchunk::{PaletteEntry, PalettedStorage, SubChunk, SubChunkError};

/// Chunk format version byte of `1.18.30` (`24`-section modern layout).
pub const CHUNK_VERSION_1_18_30: u8 = 40;
/// Chunk format version byte of `1.21.40` (used by `1.21.50`/`1.51`).
pub const CHUNK_VERSION_1_21_40: u8 = 41;
/// Lowest signed subchunk section Y in a modern overworld (`-64 >> 4`).
pub const MIN_SUBCHUNK_Y: i8 = -4;
/// Highest signed subchunk section Y in a modern overworld (`319 >> 4`).
pub const MAX_SUBCHUNK_Y: i8 = 19;
/// Number of signed-Y subchunk sections in a modern post-1.18 overworld column.
pub const SUBCHUNK_SECTION_COUNT: usize = BIOME_SECTION_COUNT;
/// Maximum accepted concatenated block-entity NBT payload size (`16 MiB`).
pub const MAX_BLOCK_ENTITIES_BYTES: usize = 16 * 1024 * 1024;

/// A raw record-store failure surfaced through [`ChunkRecordStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRecordError(pub String);

impl ChunkRecordError {
    /// Creates a record-store failure from any displayable message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ChunkRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "chunk record store failure: {}", self.0)
    }
}

impl std::error::Error for ChunkRecordError {}

/// One mutation in an atomic [`ChunkRecordStore::apply_chunk_writes`] batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkRecordWrite {
    /// Write `value` at `key`, replacing any previous value.
    Put {
        /// Record key.
        key: Vec<u8>,
        /// Record value.
        value: Vec<u8>,
    },
    /// Remove `key`, if present.
    Delete {
        /// Record key.
        key: Vec<u8>,
    },
}

/// Raw key/value access implemented by `WorldStore` under `leveldb-storage`.
pub trait ChunkRecordStore {
    /// Reads the value at `key`, or `None` if absent.
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError>;

    /// Atomically applies every mutation in `writes` in order.
    ///
    /// Either all mutations become visible or, on error, none of them do.
    /// Implementations backed by a database must use a native atomic batch
    /// (for `WorldStore`, a LevelDB `WriteBatch`) rather than sequential puts
    /// and deletes.
    fn apply_chunk_writes(&mut self, writes: &[ChunkRecordWrite]) -> Result<(), ChunkRecordError>;

    /// Writes `value` at `key` as a single-record atomic batch.
    fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError> {
        self.apply_chunk_writes(&[ChunkRecordWrite::Put {
            key: key.to_vec(),
            value: value.to_vec(),
        }])
    }

    /// Deletes `key` as a single-record atomic batch.
    fn delete_record(&mut self, key: &[u8]) -> Result<(), ChunkRecordError> {
        self.apply_chunk_writes(&[ChunkRecordWrite::Delete { key: key.to_vec() }])
    }
}

/// Chunk terrain generation finalization state (`0x36`, one byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ChunkFinalization {
    /// Needs ticking (`0`).
    NeedsInstaticking = 0,
    /// Needs population (`1`).
    NeedsPopulation = 1,
    /// Fully populated/finalized (`2`); also the default when `0x36` is absent.
    #[default]
    Done = 2,
}

impl ChunkFinalization {
    /// Decodes a raw `0x36` byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::NeedsInstaticking),
            1 => Some(Self::NeedsPopulation),
            2 => Some(Self::Done),
            _ => None,
        }
    }

    /// Returns the canonical `0x36` byte.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        self as u8
    }
}

/// Errors from loading, storing, deleting, or querying a chunk column.
#[derive(Debug, Clone, PartialEq)]
pub enum ChunkError {
    /// Record store I/O failed.
    Record(ChunkRecordError),
    /// `0x2C` version record was not exactly one byte.
    MalformedVersionRecord {
        /// Actual record length.
        len: usize,
    },
    /// Only the legacy `0x76` version record existed.
    LegacyVersionRecord(u8),
    /// Chunk format version is not supported (`40`/`41` only).
    UnsupportedChunkVersion(u8),
    /// Legacy `0x2D` 2D-biome/heightmap chunk without usable `Data3D`.
    LegacyData2D,
    /// `0x36` finalization record was not exactly one byte.
    MalformedFinalizationRecord {
        /// Actual record length.
        len: usize,
    },
    /// `0x36` finalization byte was not `0`, `1`, or `2`.
    InvalidFinalization(u8),
    /// `Data3D` codec failure.
    Data3D(Data3DError),
    /// SubChunk codec failure.
    SubChunk(SubChunkError),
    /// Setter/key passed a signed section Y outside `-4..=19`.
    SubChunkKeyOutOfRange(i8),
    /// SubChunk payload embedded Y did not match its signed key/slot.
    SubChunkSectionMismatch {
        /// Signed section Y requested/keyed.
        section_y: i8,
        /// Signed Y embedded in the payload, if any.
        embedded: Option<i8>,
    },
    /// Concatenated block-entity payload exceeded [`MAX_BLOCK_ENTITIES_BYTES`].
    BlockEntitiesTooLarge {
        /// Offending byte length.
        len: usize,
        /// Maximum accepted length.
        limit: usize,
    },
    /// A block-entity root was not a compound tag.
    BlockEntityNotCompound(u8),
    /// NBT decode failure.
    Nbt(NbtError),
    /// A network `LevelChunk` payload ended mid-record (fewer subchunk
    /// record bytes than the declared count needs).
    NetworkPayloadTruncated {
        /// Bytes the next record needed.
        needed: usize,
        /// Bytes actually left in the payload.
        remaining: usize,
    },
    /// Network chunk payload carried a non-zero legacy border-block array
    /// count, which this decoder does not support.
    UnsupportedBorderBlocks(u8),
}

impl fmt::Display for ChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Record(e) => write!(f, "{e}"),
            Self::MalformedVersionRecord { len } => {
                write!(
                    f,
                    "chunk version record must be exactly one byte, got {len}"
                )
            }
            Self::LegacyVersionRecord(v) => {
                write!(
                    f,
                    "legacy chunk version record (0x76) version {v} is unsupported"
                )
            }
            Self::UnsupportedChunkVersion(v) => write!(
                f,
                "unsupported chunk format version {v} (expected 40 or 41)"
            ),
            Self::LegacyData2D => {
                f.write_str("legacy 0x2D Data2D chunk record is unsupported without Data3D")
            }
            Self::MalformedFinalizationRecord { len } => {
                write!(f, "finalization record must be exactly one byte, got {len}")
            }
            Self::InvalidFinalization(b) => write!(f, "invalid finalization byte {b}"),
            Self::Data3D(e) => write!(f, "Data3D error: {e}"),
            Self::SubChunk(e) => write!(f, "subchunk error: {e}"),
            Self::SubChunkKeyOutOfRange(y) => {
                write!(f, "subchunk section Y {y} outside -4..=19")
            }
            Self::SubChunkSectionMismatch {
                section_y,
                embedded,
            } => write!(
                f,
                "subchunk embedded section Y {embedded:?} does not match keyed section Y {section_y}"
            ),
            Self::BlockEntitiesTooLarge { len, limit } => {
                write!(f, "block entities too large: {len} bytes (limit {limit})")
            }
            Self::BlockEntityNotCompound(tag) => {
                write!(f, "block entity root tag id {tag} is not a compound")
            }
            Self::Nbt(e) => write!(f, "NBT error: {e}"),
            Self::NetworkPayloadTruncated { needed, remaining } => {
                write!(
                    f,
                    "network chunk payload ended mid-record: needed {needed} bytes, {remaining} left"
                )
            }
            Self::UnsupportedBorderBlocks(count) => write!(
                f,
                "network chunk border-block array count {count} is unsupported (expected 0)"
            ),
        }
    }
}

impl std::error::Error for ChunkError {}

impl From<ChunkRecordError> for ChunkError {
    fn from(value: ChunkRecordError) -> Self {
        Self::Record(value)
    }
}

impl From<Data3DError> for ChunkError {
    fn from(value: Data3DError) -> Self {
        Self::Data3D(value)
    }
}

impl From<SubChunkError> for ChunkError {
    fn from(value: SubChunkError) -> Self {
        Self::SubChunk(value)
    }
}

impl From<NbtError> for ChunkError {
    fn from(value: NbtError) -> Self {
        Self::Nbt(value)
    }
}

/// A complete or partially loaded chunk column.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkColumn {
    /// Chunk format version byte (`40` or `41`).
    pub version: u8,
    /// Column chunk coordinate.
    pub pos: ChunkPos,
    /// Dimension the column belongs to.
    pub dimension: DimensionId,
    /// `Data3D` heightmap + 24 biome sections, when stored.
    pub data3d: Option<Data3D>,
    /// Subchunks keyed by signed section Y (`-4..=19`).
    pub subchunks: BTreeMap<i8, SubChunk>,
    /// Terrain finalization state (`Done` when `0x36` was absent).
    pub finalization: ChunkFinalization,
    /// Block entities stored in chunk record `0x31`, in on-disk order.
    pub block_entities: Vec<BTreeMap<String, Tag>>,
}

impl ChunkColumn {
    /// Creates an empty column (no `Data3D`, no subchunks, no block entities).
    pub fn new(version: u8, pos: ChunkPos, dimension: DimensionId) -> Result<Self, ChunkError> {
        if version != CHUNK_VERSION_1_18_30 && version != CHUNK_VERSION_1_21_40 {
            return Err(ChunkError::UnsupportedChunkVersion(version));
        }
        Ok(Self {
            version,
            pos,
            dimension,
            data3d: None,
            subchunks: BTreeMap::new(),
            finalization: ChunkFinalization::Done,
            block_entities: Vec::new(),
        })
    }

    /// Approximate retained memory footprint of this column in bytes.
    ///
    /// Counts inline struct storage plus heap buffers of biome sections,
    /// paletted subchunk layers, and block-entity NBT values. Intended for
    /// memory budgets on long-lived decoded-column stores, not exact allocator
    /// accounting.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let mut total = std::mem::size_of::<Self>();
        if let Some(data3d) = &self.data3d {
            total = total.saturating_add(std::mem::size_of::<Data3D>());
            total = total.saturating_add(
                data3d
                    .sections
                    .len()
                    .saturating_mul(std::mem::size_of::<BiomeSection>()),
            );
            for section in &data3d.sections {
                total = total.saturating_add(
                    section
                        .indices
                        .len()
                        .saturating_mul(std::mem::size_of::<u16>()),
                );
                total = total.saturating_add(
                    section
                        .palette
                        .len()
                        .saturating_mul(std::mem::size_of::<i32>()),
                );
            }
        }
        for subchunk in self.subchunks.values() {
            total = total.saturating_add(std::mem::size_of::<SubChunk>());
            total = total.saturating_add(
                subchunk
                    .layers
                    .len()
                    .saturating_mul(std::mem::size_of::<PalettedStorage>()),
            );
            for layer in &subchunk.layers {
                total = total.saturating_add(
                    layer
                        .indices
                        .len()
                        .saturating_mul(std::mem::size_of::<u16>()),
                );
                total = total.saturating_add(
                    layer
                        .palette
                        .len()
                        .saturating_mul(std::mem::size_of::<PaletteEntry>()),
                );
                for entry in &layer.palette {
                    if let PaletteEntry::Persistent(map) = entry {
                        total = total.saturating_add(compound_heap_bytes(map));
                    }
                }
            }
        }
        for entity in &self.block_entities {
            total = total.saturating_add(std::mem::size_of::<BTreeMap<String, Tag>>());
            total = total.saturating_add(compound_heap_bytes(entity));
        }
        total
    }

    /// Maps a world Y coordinate (`-64..=319`) to its signed section Y (`-4..=19`).
    #[must_use]
    pub fn section_y_for_world_y(world_y: i32) -> Option<i8> {
        let offset = world_y.checked_sub(WORLD_MIN_Y)?;
        if !(0..WORLD_MAX_Y_EXCLUSIVE - WORLD_MIN_Y).contains(&offset) {
            return None;
        }
        i8::try_from(offset / 16)
            .ok()
            .and_then(|slot| MIN_SUBCHUNK_Y.checked_add(slot))
    }

    /// Returns whether `section_y` is in the modern overworld range `-4..=19`.
    #[must_use]
    pub const fn is_valid_section_y(section_y: i8) -> bool {
        section_y >= MIN_SUBCHUNK_Y && section_y <= MAX_SUBCHUNK_Y
    }

    /// Installs `subchunk` at signed section Y, validating range/version/Y.
    pub fn set_subchunk(&mut self, section_y: i8, subchunk: SubChunk) -> Result<(), ChunkError> {
        Self::validate_subchunk(section_y, &subchunk)?;
        self.subchunks.insert(section_y, subchunk);
        Ok(())
    }

    /// Removes and returns the subchunk at `section_y`, if present.
    pub fn remove_subchunk(&mut self, section_y: i8) -> Option<SubChunk> {
        self.subchunks.remove(&section_y)
    }

    /// Returns the subchunk at signed section Y, if present.
    #[must_use]
    pub fn subchunk(&self, section_y: i8) -> Option<&SubChunk> {
        self.subchunks.get(&section_y)
    }

    /// Encodes this column as a network `LevelChunk` payload matching PMMP
    /// `ChunkSerializer::serializeFullChunk`: contiguous SubChunk records
    /// bottom-up from the dimension minimum section Y, dimension biome
    /// palette sections, one zero border-block count byte, and concatenated
    /// Network LE NBT block entities. Runtime-palette subchunks are required
    /// for vanilla network payloads.
    pub fn encode_network_payload(&self) -> Result<Vec<u8>, ChunkError> {
        let data3d =
            self.data3d
                .as_ref()
                .ok_or(ChunkError::Data3D(Data3DError::WrongSectionCount {
                    expected: BIOME_SECTION_COUNT,
                    actual: 0,
                }))?;
        if data3d.sections.len() != BIOME_SECTION_COUNT {
            return Err(ChunkError::Data3D(Data3DError::WrongSectionCount {
                expected: BIOME_SECTION_COUNT,
                actual: data3d.sections.len(),
            }));
        }
        let mut out = Vec::new();
        let min_y = min_section_y(self.dimension);
        if let Some(&max_y) = self.subchunks.keys().next_back() {
            for section_y in min_y..=max_y {
                let empty = SubChunk {
                    version: 8,
                    subchunk_y: None,
                    layers: Vec::new(),
                };
                let subchunk = self.subchunks.get(&section_y).unwrap_or(&empty);
                out.extend_from_slice(&subchunk.encode()?);
            }
        }
        let mut writer = ByteWriter::new();
        let biome_sections: &[BiomeSection] = match self.dimension {
            DimensionId::Overworld => &data3d.sections,
            DimensionId::Nether => &data3d.sections[4..12],
            DimensionId::End => &data3d.sections[4..20],
        };
        for (index, section) in biome_sections.iter().enumerate() {
            section.encode_network(&mut writer, index)?;
        }
        out.extend_from_slice(writer.as_bytes());
        out.push(0);
        let mut writer = ByteWriter::new();
        for entity in &self.block_entities {
            write_named_root(
                &mut writer,
                "",
                &Tag::Compound(entity.clone()),
                NbtEncoding::NetworkLittleEndian,
            )?;
        }
        out.extend_from_slice(writer.as_bytes());
        Ok(out)
    }

    /// Block palette entry at column-local `(x, world_y, z)`.
    #[must_use]
    pub fn block(&self, x: usize, world_y: i32, z: usize) -> Option<&PaletteEntry> {
        if x >= 16 || z >= 16 {
            return None;
        }
        let section_y = Self::section_y_for_world_y(world_y)?;
        let subchunk = self.subchunks.get(&section_y)?;
        let local_y = usize::try_from(world_y.rem_euclid(16)).ok()?;
        subchunk.layers.first()?.get(x, local_y, z)
    }

    /// Biome ID at column-local `(x, world_y, z)`.
    #[must_use]
    pub fn biome(&self, x: usize, world_y: i32, z: usize) -> Option<i32> {
        self.data3d.as_ref()?.biome(x, world_y, z)
    }

    /// Raw `256 x i16` heightmap, when `Data3D` exists.
    #[must_use]
    pub fn heightmap(&self) -> Option<&[i16; 256]> {
        self.data3d.as_ref().map(|data| &data.heightmap)
    }

    fn validate_subchunk(section_y: i8, subchunk: &SubChunk) -> Result<(), ChunkError> {
        if !Self::is_valid_section_y(section_y) {
            return Err(ChunkError::SubChunkKeyOutOfRange(section_y));
        }
        match subchunk.version {
            8 => {
                if let Some(embedded) = subchunk.subchunk_y {
                    return Err(ChunkError::SubChunkSectionMismatch {
                        section_y,
                        embedded: Some(embedded),
                    });
                }
            }
            9 => {
                if subchunk.subchunk_y != Some(section_y) {
                    return Err(ChunkError::SubChunkSectionMismatch {
                        section_y,
                        embedded: subchunk.subchunk_y,
                    });
                }
            }
            other => {
                return Err(ChunkError::SubChunk(SubChunkError::UnsupportedVersion(
                    other,
                )));
            }
        }
        Ok(())
    }
}

fn column_key(
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Vec<u8> {
    encode_chunk_key(LevelDbKey {
        chunk: pos,
        dimension,
        tag: tag as u8,
        subchunk_y,
    })
}

fn get_record(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Result<Option<Vec<u8>>, ChunkError> {
    let key = column_key(pos, dimension, tag, subchunk_y);
    store.get_record(&key).map_err(ChunkError::Record)
}

fn decode_block_entities(bytes: &[u8]) -> Result<Vec<BTreeMap<String, Tag>>, ChunkError> {
    if bytes.len() > MAX_BLOCK_ENTITIES_BYTES {
        return Err(ChunkError::BlockEntitiesTooLarge {
            len: bytes.len(),
            limit: MAX_BLOCK_ENTITIES_BYTES,
        });
    }
    let mut reader = ByteReader::new(bytes);
    let mut entities = Vec::new();
    while !reader.is_empty() {
        let (_, tag) = read_named_root(&mut reader, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
        match tag {
            Tag::Compound(map) => entities.push(map),
            other => return Err(ChunkError::BlockEntityNotCompound(other.id())),
        }
    }
    Ok(entities)
}

fn encode_block_entities(entities: &[BTreeMap<String, Tag>]) -> Result<Vec<u8>, ChunkError> {
    let mut writer = ByteWriter::new();
    for entity in entities {
        write_disk_compound(&mut writer, entity, MAX_BLOCK_ENTITIES_BYTES).map_err(
            |err| match err {
                NbtError::OutputTooLarge { len, limit } => {
                    ChunkError::BlockEntitiesTooLarge { len, limit }
                }
                other => ChunkError::Nbt(other),
            },
        )?;
    }
    Ok(writer.into_bytes())
}

/// Loads a chunk column from `store`.
///
/// Returns `Ok(None)` only when no version record exists. A legacy `0x76`
/// Minimum section Y per dimension (Overworld `-4`, Nether `0`, End `0`),
/// the bottom-up start of the network `LevelChunk` subchunk order.
const fn min_section_y(dimension: DimensionId) -> i8 {
    match dimension {
        DimensionId::Overworld => MIN_SUBCHUNK_Y,
        DimensionId::Nether | DimensionId::End => 0,
    }
}

/// Decodes Network LE NBT compounds (block entities) until `bytes` is
/// exhausted; mirrors the on-disk decoder but with Bedrock network string
/// length prefixes. Every root must be a compound.
fn decode_block_entities_network(bytes: &[u8]) -> Result<Vec<BTreeMap<String, Tag>>, ChunkError> {
    if bytes.len() > MAX_BLOCK_ENTITIES_BYTES {
        return Err(ChunkError::BlockEntitiesTooLarge {
            len: bytes.len(),
            limit: MAX_BLOCK_ENTITIES_BYTES,
        });
    }
    let mut reader = ByteReader::new(bytes);
    let mut entities = Vec::new();
    while !reader.is_empty() {
        let (_, tag) = read_named_root(
            &mut reader,
            NbtEncoding::NetworkLittleEndian,
            DEFAULT_MAX_DEPTH,
        )?;
        match tag {
            Tag::Compound(map) => entities.push(map),
            other => return Err(ChunkError::BlockEntityNotCompound(other.id())),
        }
    }
    Ok(entities)
}

/// Assembles a [`ChunkColumn`] from a network `LevelChunk` payload
/// (protocol `766`, blob cache disabled): `sub_chunk_count` SubChunk
/// records (version byte + v8/v9 data), one biome palette section per
/// dimension section (Overworld 24, Nether 8, End 16; no heightmap and no
/// disk `i32 LE` palette), one legacy border-block count byte (must be 0),
/// then trailing Network LE NBT block entities.
///
/// Layout verified against pinned PMMP `5.24.0`
/// `ChunkSerializer::{serializeFullChunk, serializeSubChunk, serializeBiomePalette}`.
/// Subchunk placement: v9 records carry their own signed section Y; v8
/// records are placed bottom-up from the dimension's minimum section Y in
/// payload order. The column is version [`CHUNK_VERSION_1_21_40`] (the
/// network always sends modern chunks); its `data3d` heightmap is
/// zero-filled because network payloads do not carry one.
///
/// # Errors
///
/// Typed [`ChunkError`]s for truncated/malformed subchunk records, invalid
/// network biome palettes, a non-zero border-block count, v9 embedded-Y
/// mismatches, out-of-range section placement, and malformed or
/// non-compound block entities.
pub fn chunk_from_network_payload(
    sub_chunk_count: usize,
    pos: ChunkPos,
    dimension: DimensionId,
    payload: &[u8],
) -> Result<ChunkColumn, ChunkError> {
    let mut reader = ByteReader::new(payload);
    let mut column = ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, dimension)?;
    for index in 0..sub_chunk_count {
        let (decoded, consumed) = SubChunk::decode_prefix(reader.rest())?;
        reader
            .advance(consumed)
            .map_err(|_| ChunkError::NetworkPayloadTruncated {
                needed: consumed,
                remaining: reader.remaining(),
            })?;
        let section_y = decoded.subchunk_y.unwrap_or_else(|| {
            min_section_y(dimension).saturating_add(i8::try_from(index).unwrap_or(i8::MAX))
        });
        column.set_subchunk(section_y, decoded)?;
    }
    let biome_section_count = match dimension {
        DimensionId::Overworld => BIOME_SECTION_COUNT,
        DimensionId::Nether => 8,
        DimensionId::End => 16,
    };
    let mut biomes = Vec::with_capacity(biome_section_count);
    for section in 0..biome_section_count {
        biomes.push(BiomeSection::decode_network(&mut reader, section)?);
    }
    column.data3d = Some(Data3D::from_network_sections(dimension, biomes)?);
    let border_blocks = reader.read_u8().map_err(Data3DError::from)?;
    if border_blocks != 0 {
        return Err(ChunkError::UnsupportedBorderBlocks(border_blocks));
    }
    column.block_entities = decode_block_entities_network(reader.rest())?;
    Ok(column)
}

/// Loads a chunk column from `store`.
///
/// Returns `Ok(None)` only when no version record exists. A legacy `0x76`
/// version record or `0x2D` `Data2D`-only chunk returns a typed legacy error.
/// Malformed records are never silently skipped.
pub fn load_chunk(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
) -> Result<Option<ChunkColumn>, ChunkError> {
    let version = match get_record(store, pos, dimension, ChunkKeyTag::Version, None)? {
        Some(bytes) => {
            if bytes.len() != 1 {
                return Err(ChunkError::MalformedVersionRecord { len: bytes.len() });
            }
            bytes[0]
        }
        None => {
            if let Some(legacy) =
                get_record(store, pos, dimension, ChunkKeyTag::VersionLegacy, None)?
            {
                if legacy.len() != 1 {
                    return Err(ChunkError::MalformedVersionRecord { len: legacy.len() });
                }
                return Err(ChunkError::LegacyVersionRecord(legacy[0]));
            }
            if get_record(store, pos, dimension, ChunkKeyTag::Data2D, None)?.is_some() {
                return Err(ChunkError::LegacyData2D);
            }
            return Ok(None);
        }
    };
    let mut column = ChunkColumn::new(version, pos, dimension)?;

    match get_record(store, pos, dimension, ChunkKeyTag::Data3D, None)? {
        Some(bytes) => column.data3d = Some(Data3D::decode(&bytes)?),
        None => {
            if get_record(store, pos, dimension, ChunkKeyTag::Data2D, None)?.is_some() {
                return Err(ChunkError::LegacyData2D);
            }
        }
    }

    for section_y in MIN_SUBCHUNK_Y..=MAX_SUBCHUNK_Y {
        let Some(bytes) = get_record(
            store,
            pos,
            dimension,
            ChunkKeyTag::SubChunkPrefix,
            Some(section_y),
        )?
        else {
            continue;
        };
        let subchunk = SubChunk::decode(&bytes)?;
        column.set_subchunk(section_y, subchunk)?;
    }

    if let Some(bytes) = get_record(store, pos, dimension, ChunkKeyTag::FinalizedState, None)? {
        if bytes.len() != 1 {
            return Err(ChunkError::MalformedFinalizationRecord { len: bytes.len() });
        }
        column.finalization = ChunkFinalization::from_byte(bytes[0])
            .ok_or(ChunkError::InvalidFinalization(bytes[0]))?;
    }

    if let Some(bytes) = get_record(store, pos, dimension, ChunkKeyTag::BlockEntity, None)? {
        column.block_entities = decode_block_entities(&bytes)?;
    }

    Ok(Some(column))
}

/// Writes a complete chunk column to `store` in one atomic batch.
///
/// Every record is encoded and validated before the first write; absent
/// subchunks/Data3D/block entities delete any stale records, and legacy
/// `0x76`/`0x2D` keys are removed. The `0x2C` version record is ordered last
/// inside the batch. [`ChunkRecordStore::apply_chunk_writes`] must apply the
/// whole batch atomically, so a failed write leaves the previous column intact.
pub fn store_chunk(
    store: &mut impl ChunkRecordStore,
    column: &ChunkColumn,
) -> Result<(), ChunkError> {
    if column.version != CHUNK_VERSION_1_18_30 && column.version != CHUNK_VERSION_1_21_40 {
        return Err(ChunkError::UnsupportedChunkVersion(column.version));
    }

    let data3d_bytes = match &column.data3d {
        Some(data) => Some(data.encode()?),
        None => None,
    };
    let mut subchunk_bytes = BTreeMap::new();
    for (&section_y, subchunk) in &column.subchunks {
        ChunkColumn::validate_subchunk(section_y, subchunk)?;
        subchunk_bytes.insert(section_y, subchunk.encode()?);
    }
    let block_entity_bytes = encode_block_entities(&column.block_entities)?;

    fn put_or_delete(key: Vec<u8>, value: Option<Vec<u8>>) -> ChunkRecordWrite {
        match value {
            Some(value) => ChunkRecordWrite::Put { key, value },
            None => ChunkRecordWrite::Delete { key },
        }
    }

    let mut writes = Vec::with_capacity(30);
    writes.push(put_or_delete(
        column_key(column.pos, column.dimension, ChunkKeyTag::Data3D, None),
        data3d_bytes,
    ));
    for section_y in MIN_SUBCHUNK_Y..=MAX_SUBCHUNK_Y {
        writes.push(put_or_delete(
            column_key(
                column.pos,
                column.dimension,
                ChunkKeyTag::SubChunkPrefix,
                Some(section_y),
            ),
            subchunk_bytes.remove(&section_y),
        ));
    }
    writes.push(put_or_delete(
        column_key(column.pos, column.dimension, ChunkKeyTag::BlockEntity, None),
        (!block_entity_bytes.is_empty()).then_some(block_entity_bytes),
    ));
    writes.push(ChunkRecordWrite::Put {
        key: column_key(
            column.pos,
            column.dimension,
            ChunkKeyTag::FinalizedState,
            None,
        ),
        value: vec![column.finalization.as_byte()],
    });
    for tag in [ChunkKeyTag::VersionLegacy, ChunkKeyTag::Data2D] {
        writes.push(ChunkRecordWrite::Delete {
            key: column_key(column.pos, column.dimension, tag, None),
        });
    }
    writes.push(ChunkRecordWrite::Put {
        key: column_key(column.pos, column.dimension, ChunkKeyTag::Version, None),
        value: vec![column.version],
    });

    store
        .apply_chunk_writes(&writes)
        .map_err(ChunkError::Record)
}

/// Deletes all chunk-column records for `pos`/`dimension`.
///
/// Returns `true` if a chunk version (`0x2C`, legacy `0x76`) or `0x2D` record
/// existed before deletion. Chunk-scoped tags (`0x2B`, `0x2D`, `0x2F` ×24,
/// `0x31`, `0x32`, `0x33`, `0x35`, `0x36`, `0x3A`, `0x41`, `0x76`, `0x2C`) are
/// removed. Global `actorprefix` records and `digp` digests are managed through
/// the actor storage API and are left untouched.
pub fn delete_chunk(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
) -> Result<bool, ChunkError> {
    let existed = get_record(store, pos, dimension, ChunkKeyTag::Version, None)?.is_some()
        || get_record(store, pos, dimension, ChunkKeyTag::VersionLegacy, None)?.is_some()
        || get_record(store, pos, dimension, ChunkKeyTag::Data2D, None)?.is_some();

    let mut writes = Vec::with_capacity(35);
    for tag in [
        ChunkKeyTag::Data3D,
        ChunkKeyTag::Version,
        ChunkKeyTag::Data2D,
        ChunkKeyTag::BlockEntity,
        ChunkKeyTag::Entity,
        ChunkKeyTag::PendingTicks,
        ChunkKeyTag::BiomeState,
        ChunkKeyTag::FinalizedState,
        ChunkKeyTag::RandomTicks,
        ChunkKeyTag::ActorDigestVersion,
        ChunkKeyTag::VersionLegacy,
    ] {
        writes.push(ChunkRecordWrite::Delete {
            key: column_key(pos, dimension, tag, None),
        });
    }
    for section_y in MIN_SUBCHUNK_Y..=MAX_SUBCHUNK_Y {
        writes.push(ChunkRecordWrite::Delete {
            key: column_key(pos, dimension, ChunkKeyTag::SubChunkPrefix, Some(section_y)),
        });
    }
    store
        .apply_chunk_writes(&writes)
        .map_err(ChunkError::Record)?;
    Ok(existed)
}

fn tag_heap_bytes(tag: &Tag) -> usize {
    let inline = std::mem::size_of::<Tag>();
    inline.saturating_add(match tag {
        Tag::Byte(_)
        | Tag::Short(_)
        | Tag::Int(_)
        | Tag::Long(_)
        | Tag::Float(_)
        | Tag::Double(_) => 0,
        Tag::ByteArray(bytes) | Tag::RawString(bytes) => bytes.len(),
        Tag::String(text) => text.len(),
        Tag::List(items) => items
            .iter()
            .fold(0usize, |acc, item| acc.saturating_add(tag_heap_bytes(item))),
        Tag::Compound(map) => compound_heap_bytes(map),
        Tag::IntArray(items) => items.len().saturating_mul(std::mem::size_of::<i32>()),
        Tag::LongArray(items) => items.len().saturating_mul(std::mem::size_of::<i64>()),
    })
}

fn compound_heap_bytes(map: &BTreeMap<String, Tag>) -> usize {
    map.iter().fold(0usize, |acc, (key, tag)| {
        acc.saturating_add(std::mem::size_of::<(String, Tag)>())
            .saturating_add(key.len())
            .saturating_add(tag_heap_bytes(tag))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data3d::BiomeSection;
    use crate::subchunk::{PalettedStorage, SUBCHUNK_VOLUME, yzx_index};
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct MemRecords(BTreeMap<Vec<u8>, Vec<u8>>);

    impl ChunkRecordStore for MemRecords {
        fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
            Ok(self.0.get(key).cloned())
        }
        fn apply_chunk_writes(
            &mut self,
            writes: &[ChunkRecordWrite],
        ) -> Result<(), ChunkRecordError> {
            for write in writes {
                match write {
                    ChunkRecordWrite::Put { key, value } => {
                        self.0.insert(key.clone(), value.clone());
                    }
                    ChunkRecordWrite::Delete { key } => {
                        self.0.remove(key);
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FaultyRecords {
        inner: MemRecords,
        fail_batch: bool,
        batch_calls: usize,
    }

    impl ChunkRecordStore for FaultyRecords {
        fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
            self.inner.get_record(key)
        }
        fn apply_chunk_writes(
            &mut self,
            writes: &[ChunkRecordWrite],
        ) -> Result<(), ChunkRecordError> {
            self.batch_calls += 1;
            if self.fail_batch {
                return Err(ChunkRecordError::new("injected atomic batch failure"));
            }
            self.inner.apply_chunk_writes(writes)
        }
    }

    fn persistent_block(name: &str) -> BTreeMap<String, Tag> {
        let mut block = BTreeMap::new();
        block.insert("name".into(), Tag::String(name.into()));
        block.insert("version".into(), Tag::Int(18_100_000));
        block
    }

    fn persistent_subchunk(
        version: u8,
        section_y: i8,
        palette: Vec<BTreeMap<String, Tag>>,
    ) -> SubChunk {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        if palette.len() > 1 {
            indices[yzx_index(1, 2, 3)] = 1;
        }
        SubChunk {
            version,
            subchunk_y: (version == 9).then_some(section_y),
            layers: vec![PalettedStorage {
                is_runtime: false,
                bits_per_block: if palette.len() > 1 { 1 } else { 0 },
                palette: palette.into_iter().map(PaletteEntry::Persistent).collect(),
                indices,
            }],
        }
    }

    fn runtime_subchunk(version: u8, section_y: i8, palette: Vec<i32>) -> SubChunk {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        if palette.len() > 1 {
            indices[yzx_index(1, 2, 3)] = 1;
        }
        SubChunk {
            version,
            subchunk_y: (version == 9).then_some(section_y),
            layers: vec![PalettedStorage {
                is_runtime: true,
                bits_per_block: if palette.len() > 1 { 1 } else { 0 },
                palette: palette.into_iter().map(PaletteEntry::Runtime).collect(),
                indices,
            }],
        }
    }

    fn sample_network_biomes() -> Vec<BiomeSection> {
        let mut sections = vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT];
        sections[0] = BiomeSection::uniform(193);
        sections[23] = BiomeSection::uniform(42);
        let mut varied = BiomeSection::uniform(1);
        varied.bits_per_block = 1;
        varied.palette = vec![1, 2];
        varied.indices[yzx_index(1, 2, 3)] = 1;
        sections[5] = varied;
        sections
    }

    fn build_network_payload(
        subchunks: &[SubChunk],
        biomes: &[BiomeSection],
        block_entities: &[BTreeMap<String, Tag>],
        border_count: u8,
    ) -> Vec<u8> {
        let mut payload = Vec::new();
        for subchunk in subchunks {
            payload.extend_from_slice(&subchunk.encode().unwrap());
        }
        let mut writer = ByteWriter::new();
        for (index, biome) in biomes.iter().enumerate() {
            biome.encode_network(&mut writer, index).unwrap();
        }
        payload.extend_from_slice(writer.as_bytes());
        payload.push(border_count);
        let mut writer = ByteWriter::new();
        for entity in block_entities {
            write_named_root(
                &mut writer,
                "",
                &Tag::Compound(entity.clone()),
                NbtEncoding::NetworkLittleEndian,
            )
            .unwrap();
        }
        payload.extend_from_slice(writer.as_bytes());
        payload
    }

    fn network_payload_roundtrip_case(v9: bool) {
        let first_y = if v9 { 0 } else { -4 };
        let second_y = if v9 { 1 } else { -3 };
        let sc = runtime_subchunk(if v9 { 9 } else { 8 }, first_y, vec![10]);
        let second = runtime_subchunk(if v9 { 9 } else { 8 }, second_y, vec![10, 11]);
        let biomes = sample_network_biomes();
        let block = persistent_block("minecraft:chest");
        let payload = build_network_payload(&[sc.clone(), second.clone()], &biomes, &[block], 0);

        let parsed =
            chunk_from_network_payload(2, ChunkPos::new(3, -7), DimensionId::Overworld, &payload)
                .unwrap();
        assert_eq!(parsed.pos, ChunkPos::new(3, -7));
        assert_eq!(parsed.dimension, DimensionId::Overworld);
        assert_eq!(parsed.subchunks.len(), 2);
        assert_eq!(parsed.subchunks[&first_y], sc);
        assert_eq!(parsed.subchunks[&second_y], second);
        let data3d = parsed.data3d.as_ref().unwrap();
        assert_eq!(data3d.sections, biomes);
        assert_eq!(data3d.heightmap, [0i16; 256]);
        assert_eq!(parsed.block_entities.len(), 1);
        assert_eq!(
            parsed.block_entities[0].get("name").unwrap(),
            &Tag::String("minecraft:chest".into())
        );
    }

    #[test]
    fn network_payload_encoder_roundtrips_through_decoder() {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(2, -5),
            DimensionId::Overworld,
        )
        .unwrap();
        column
            .set_subchunk(-4, runtime_subchunk(8, -4, vec![10, 11]))
            .unwrap();
        column
            .set_subchunk(-3, runtime_subchunk(8, -3, vec![10]))
            .unwrap();
        let biomes = sample_network_biomes();
        column.data3d = Some(Data3D {
            heightmap: [0i16; 256],
            sections: biomes.clone(),
        });
        column.block_entities = vec![persistent_block("minecraft:chest")];
        let payload = column.encode_network_payload().unwrap();
        let parsed =
            chunk_from_network_payload(2, ChunkPos::new(2, -5), DimensionId::Overworld, &payload)
                .unwrap();
        assert_eq!(parsed.subchunks, column.subchunks);
        assert_eq!(parsed.data3d.unwrap().sections, biomes);
        assert_eq!(parsed.block_entities, column.block_entities);
    }

    #[test]
    fn network_payload_roundtrips_v9_and_v8() {
        network_payload_roundtrip_case(true);
        network_payload_roundtrip_case(false);
    }

    #[test]
    fn network_payload_decodes_compact_uniform_biomes_without_heightmap() {
        let sc = runtime_subchunk(8, -4, vec![0]);
        let biomes = vec![BiomeSection::uniform(7); BIOME_SECTION_COUNT];
        let payload = build_network_payload(&[sc], &biomes, &[], 0);
        let biome_start = payload.len() - 1 - 2 * BIOME_SECTION_COUNT;
        assert_eq!(&payload[biome_start..biome_start + 2], &[0x01, 0x0E]);
        let parsed =
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Overworld, &payload)
                .unwrap();
        let data3d = parsed.data3d.unwrap();
        assert_eq!(data3d.sections.len(), BIOME_SECTION_COUNT);
        assert!(data3d.sections.iter().all(|s| s.palette == vec![7]));
        assert_eq!(data3d.sections[0].bits_per_block, 0);
    }

    #[test]
    fn network_payload_decodes_nether_and_end_biome_counts() {
        let nether_biomes = vec![BiomeSection::uniform(8); 8];
        let payload =
            build_network_payload(&[runtime_subchunk(8, 0, vec![0])], &nether_biomes, &[], 0);
        let parsed =
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Nether, &payload)
                .unwrap();
        assert!(parsed.subchunk(0).is_some());
        let data3d = parsed.data3d.unwrap();
        assert_eq!(data3d.sections[4], BiomeSection::uniform(8));
        assert_eq!(data3d.sections[11], BiomeSection::uniform(8));
        assert_eq!(data3d.sections[0], BiomeSection::uniform(8));

        let end_biomes = vec![BiomeSection::uniform(9); 16];
        let payload =
            build_network_payload(&[runtime_subchunk(8, 0, vec![0])], &end_biomes, &[], 0);
        let parsed =
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::End, &payload).unwrap();
        let data3d = parsed.data3d.unwrap();
        assert_eq!(data3d.sections[4], BiomeSection::uniform(9));
        assert_eq!(data3d.sections[19], BiomeSection::uniform(9));
    }

    #[test]
    fn network_payload_rejects_nonzero_border_blocks() {
        let payload = build_network_payload(
            &[runtime_subchunk(8, -4, vec![0])],
            &vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
            &[],
            2,
        );
        assert_eq!(
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Overworld, &payload),
            Err(ChunkError::UnsupportedBorderBlocks(2))
        );
    }

    #[test]
    fn network_payload_without_block_entities_has_no_leftovers() {
        let payload = build_network_payload(
            &[runtime_subchunk(8, -4, vec![0])],
            &vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
            &[],
            0,
        );
        let parsed =
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Overworld, &payload)
                .unwrap();
        assert_eq!(parsed.subchunks.len(), 1);
        assert!(parsed.block_entities.is_empty());
    }

    #[test]
    fn network_payload_rejects_truncated_and_foreign_block_entities() {
        let payload = build_network_payload(
            &[runtime_subchunk(8, -4, vec![0])],
            &vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
            &[],
            0,
        );
        let mut bad = payload.clone();
        bad.push(0x7F);
        assert!(
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Overworld, &bad)
                .is_err()
        );
        let truncated = &payload[..payload.len() - 1 - 2 * BIOME_SECTION_COUNT];
        assert!(
            chunk_from_network_payload(1, ChunkPos::new(0, 0), DimensionId::Overworld, truncated)
                .is_err()
        );
        assert!(
            chunk_from_network_payload(2, ChunkPos::new(0, 0), DimensionId::Overworld, &payload)
                .is_err()
        );
    }

    fn sample_data3d() -> Data3D {
        let mut heightmap = [0i16; 256];
        heightmap[0] = -64;
        heightmap[255] = 319;
        let mut sections = vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT];
        sections[0] = BiomeSection::uniform(193);
        sections[23] = BiomeSection::uniform(42);
        Data3D {
            heightmap,
            sections,
        }
    }

    fn sample_column() -> ChunkColumn {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(-3, 7),
            DimensionId::Overworld,
        )
        .expect("valid version");
        column.data3d = Some(sample_data3d());
        column
            .set_subchunk(
                -4,
                persistent_subchunk(9, -4, vec![persistent_block("minecraft:stone")]),
            )
            .expect("section -4");
        column
            .set_subchunk(
                19,
                persistent_subchunk(
                    8,
                    19,
                    vec![
                        persistent_block("minecraft:air"),
                        persistent_block("minecraft:oak_log"),
                    ],
                ),
            )
            .expect("section 19");
        column.finalization = ChunkFinalization::NeedsPopulation;
        let mut chest = BTreeMap::new();
        chest.insert("id".into(), Tag::String("minecraft:chest".into()));
        chest.insert("x".into(), Tag::Int(5));
        chest.insert("y".into(), Tag::Int(-60));
        chest.insert("z".into(), Tag::Int(9));
        column.block_entities = vec![chest];
        column
    }

    fn key_bytes(pos: ChunkPos, dim: DimensionId, tag: u8, y: Option<i8>) -> Vec<u8> {
        encode_chunk_key(LevelDbKey {
            chunk: pos,
            dimension: dim,
            tag,
            subchunk_y: y,
        })
    }

    #[test]
    fn section_y_mapping_covers_modern_overworld() {
        assert_eq!(ChunkColumn::section_y_for_world_y(-65), None);
        assert_eq!(ChunkColumn::section_y_for_world_y(-64), Some(-4));
        assert_eq!(ChunkColumn::section_y_for_world_y(-49), Some(-4));
        assert_eq!(ChunkColumn::section_y_for_world_y(-48), Some(-3));
        assert_eq!(ChunkColumn::section_y_for_world_y(0), Some(0));
        assert_eq!(ChunkColumn::section_y_for_world_y(319), Some(19));
        assert_eq!(ChunkColumn::section_y_for_world_y(320), None);
        for world_y in (-64..=319).step_by(7) {
            let section_y = ChunkColumn::section_y_for_world_y(world_y).unwrap();
            assert!(ChunkColumn::is_valid_section_y(section_y));
            assert_eq!(i32::from(section_y) * 16, world_y - world_y.rem_euclid(16));
        }
    }

    #[test]
    fn chunk_column_roundtrips_with_signed_y_version_and_block_entities() {
        let mut store = MemRecords::default();
        let mut column = sample_column();
        store_chunk(&mut store, &column).expect("store column");

        // Signed section Y is encoded as i8 in the 10-byte Overworld key: -4 -> 0xFC.
        let key_minus_four = key_bytes(
            column.pos,
            column.dimension,
            ChunkKeyTag::SubChunkPrefix as u8,
            Some(-4),
        );
        assert_eq!(key_minus_four.len(), 10);
        assert_eq!(key_minus_four[9], 0xFC);
        assert!(store.0.contains_key(&key_minus_four));
        // Slot-indexed mistaken key (y=0) must not hold section -4.
        let key_slot_zero = key_bytes(
            column.pos,
            column.dimension,
            ChunkKeyTag::SubChunkPrefix as u8,
            Some(0),
        );
        assert!(!store.0.contains_key(&key_slot_zero));

        let loaded = load_chunk(&mut store, column.pos, column.dimension)
            .expect("load column")
            .expect("column exists");
        assert_eq!(loaded, column);
        assert_eq!(loaded.biome(0, -64, 0), Some(193));
        assert_eq!(loaded.biome(15, 319, 15), Some(42));
        assert_eq!(loaded.heightmap().unwrap()[255], 319);
        assert!(matches!(
            loaded.block(1, -64 + 2, 3),
            Some(PaletteEntry::Persistent(map)) if map.get("name") == Some(&Tag::String("minecraft:stone".into()))
        ));
        assert!(loaded.block(2, -64 + 2, 3).is_some());
        assert_eq!(loaded.block(16, 0, 0), None);

        // Updating to an empty column deletes stale Data3D/subchunks/entities.
        let empty = ChunkColumn::new(CHUNK_VERSION_1_18_30, column.pos, column.dimension).unwrap();
        store_chunk(&mut store, &empty).expect("store empty column");
        assert_eq!(
            load_chunk(&mut store, column.pos, column.dimension)
                .unwrap()
                .unwrap(),
            empty
        );
        assert!(!store.0.contains_key(&key_minus_four));
        assert!(!store.0.contains_key(&key_bytes(
            column.pos,
            column.dimension,
            ChunkKeyTag::BlockEntity as u8,
            None
        )));

        // Page-cache-independent roundtrip with populated column again, then delete.
        column.block_entities.clear();
        column.finalization = ChunkFinalization::Done;
        store_chunk(&mut store, &column).unwrap();
        assert!(delete_chunk(&mut store, column.pos, column.dimension).unwrap());
        assert!(
            store.0.is_empty(),
            "delete_chunk must remove all chunk keys"
        );
        assert!(!delete_chunk(&mut store, column.pos, column.dimension).unwrap());
        assert_eq!(
            load_chunk(&mut store, column.pos, column.dimension),
            Ok(None)
        );
    }

    #[test]
    fn dimensions_and_coordinates_are_isolated() {
        let mut store = MemRecords::default();
        let ow_pos = ChunkPos::new(2, -5);
        let ow = ChunkColumn::new(CHUNK_VERSION_1_21_40, ow_pos, DimensionId::Overworld).unwrap();
        let nether = ChunkColumn::new(CHUNK_VERSION_1_18_30, ow_pos, DimensionId::Nether).unwrap();
        store_chunk(&mut store, &ow).unwrap();
        assert_eq!(
            load_chunk(&mut store, ow_pos, DimensionId::Nether).unwrap(),
            None
        );
        store_chunk(&mut store, &nether).unwrap();
        assert_eq!(
            load_chunk(&mut store, ow_pos, DimensionId::Overworld).unwrap(),
            Some(ow)
        );
        assert_eq!(
            load_chunk(&mut store, ow_pos, DimensionId::Nether).unwrap(),
            Some(nether)
        );
        assert_eq!(
            load_chunk(&mut store, ChunkPos::new(2, -4), DimensionId::Overworld).unwrap(),
            None
        );
    }

    #[test]
    fn rejects_legacy_and_malformed_chunk_records() {
        let pos = ChunkPos::new(1, 1);
        let dim = DimensionId::Overworld;

        // Legacy 0x76 version.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::VersionLegacy as u8, None),
                &[22],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::LegacyVersionRecord(22))
        );
        // Malformed legacy length.
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::VersionLegacy as u8, None),
                &[22, 0],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::MalformedVersionRecord { len: 2 })
        );

        // Data2D-only chunk.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Data2D as u8, None),
                &[0u8; 256],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::LegacyData2D)
        );

        // Version present but Data3D absent + stale Data2D -> legacy error.
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::LegacyData2D)
        );

        // Malformed / unsupported version records.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41, 0],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::MalformedVersionRecord { len: 2 })
        );
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[42],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::UnsupportedChunkVersion(42))
        );

        // Finalization malformed/invalid.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41],
            )
            .unwrap();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::FinalizedState as u8, None),
                &[2, 0],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::MalformedFinalizationRecord { len: 2 })
        );
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::FinalizedState as u8, None),
                &[9],
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::InvalidFinalization(9))
        );

        // Malformed Data3D payload.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41],
            )
            .unwrap();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Data3D as u8, None),
                &[0u8; 10],
            )
            .unwrap();
        assert!(matches!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::Data3D(_))
        ));

        // Malformed subchunk and mismatched embedded Y.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41],
            )
            .unwrap();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::SubChunkPrefix as u8, Some(-4)),
                &[9, 1, 0],
            )
            .unwrap();
        assert!(matches!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::SubChunk(_))
        ));
        let mismatch = persistent_subchunk(9, 0, vec![persistent_block("minecraft:stone")]);
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::SubChunkPrefix as u8, Some(-4)),
                &mismatch.encode().unwrap(),
            )
            .unwrap();
        assert!(matches!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::SubChunkSectionMismatch {
                section_y: -4,
                embedded: Some(0)
            })
        ));

        // Non-compound block entity root.
        let mut store = MemRecords::default();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::Version as u8, None),
                &[41],
            )
            .unwrap();
        let mut bad_entity = ByteWriter::new();
        bol_nbt::write_named_root(&mut bad_entity, "", &Tag::Int(7), NbtEncoding::LittleEndian)
            .unwrap();
        store
            .put_record(
                &key_bytes(pos, dim, ChunkKeyTag::BlockEntity as u8, None),
                bad_entity.as_bytes(),
            )
            .unwrap();
        assert_eq!(
            load_chunk(&mut store, pos, dim),
            Err(ChunkError::BlockEntityNotCompound(Tag::Int(7).id()))
        );

        // Oversize block entities rejected on decode.
        let mut big = vec![0u8; MAX_BLOCK_ENTITIES_BYTES + 1];
        big[0] = 0;
        assert!(matches!(
            decode_block_entities(&big),
            Err(ChunkError::BlockEntitiesTooLarge { .. })
        ));
    }

    #[test]
    fn set_subchunk_and_store_validate_before_any_write() {
        let pos = ChunkPos::new(0, 0);
        let dim = DimensionId::Overworld;
        let mut column = ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, dim).unwrap();

        // Out-of-range section Y.
        let stone = persistent_subchunk(9, 20, vec![persistent_block("minecraft:stone")]);
        assert_eq!(
            column.set_subchunk(20, stone.clone()),
            Err(ChunkError::SubChunkKeyOutOfRange(20))
        );
        // v9 embedded Y mismatch.
        assert_eq!(
            column.set_subchunk(-4, stone.clone()),
            Err(ChunkError::SubChunkSectionMismatch {
                section_y: -4,
                embedded: Some(20)
            })
        );
        // v8 carrying embedded Y.
        let mut v8 = persistent_subchunk(8, -4, vec![persistent_block("minecraft:stone")]);
        v8.subchunk_y = Some(-4);
        assert_eq!(
            column.set_subchunk(-4, v8),
            Err(ChunkError::SubChunkSectionMismatch {
                section_y: -4,
                embedded: Some(-4)
            })
        );

        // Invalid Data3D sections fail during pre-encode with zero writes.
        let mut bad = column.clone();
        let mut data = sample_data3d();
        data.sections.truncate(23);
        bad.data3d = Some(data);
        let mut store = MemRecords::default();
        assert_eq!(
            store_chunk(&mut store, &bad),
            Err(ChunkError::Data3D(Data3DError::WrongSectionCount {
                expected: 24,
                actual: 23
            }))
        );
        assert!(
            store.0.is_empty(),
            "validation failure must not write records"
        );

        // Unsupported version also fails before writes.
        let mut bad_version = column.clone();
        bad_version.version = 42;
        assert_eq!(
            store_chunk(&mut store, &bad_version),
            Err(ChunkError::UnsupportedChunkVersion(42))
        );
        assert!(store.0.is_empty());

        // Sanity: valid column stores.
        column
            .set_subchunk(
                -4,
                persistent_subchunk(9, -4, vec![persistent_block("minecraft:stone")]),
            )
            .unwrap();
        store_chunk(&mut store, &column).unwrap();
        assert_eq!(load_chunk(&mut store, pos, dim).unwrap().unwrap(), column);
    }

    #[test]
    fn store_and_delete_chunk_use_one_atomic_batch() {
        let mut original = sample_column();
        original.block_entities.clear();
        let mut store = FaultyRecords::default();
        store_chunk(&mut store, &original).unwrap();
        assert_eq!(store.batch_calls, 1);
        let before = store.inner.0.clone();

        let mut updated = original.clone();
        updated.finalization = ChunkFinalization::NeedsInstaticking;
        updated.data3d.as_mut().unwrap().heightmap[3] = 77;
        updated
            .set_subchunk(
                3,
                persistent_subchunk(9, 3, vec![persistent_block("minecraft:dirt")]),
            )
            .unwrap();
        updated.block_entities.push(BTreeMap::from([(
            "id".into(),
            Tag::String("minecraft:furnace".into()),
        )]));

        // A failed batch writes nothing and preserves the previous column.
        store.fail_batch = true;
        assert!(matches!(
            store_chunk(&mut store, &updated),
            Err(ChunkError::Record(_))
        ));
        assert_eq!(store.batch_calls, 2);
        assert_eq!(store.inner.0, before);
        assert_eq!(
            load_chunk(&mut store, original.pos, original.dimension).unwrap(),
            Some(original.clone())
        );

        // A failed delete batch also leaves every record intact.
        assert!(matches!(
            delete_chunk(&mut store, original.pos, original.dimension),
            Err(ChunkError::Record(_))
        ));
        assert_eq!(store.inner.0, before);

        store.fail_batch = false;
        store_chunk(&mut store, &updated).unwrap();
        assert_eq!(store.batch_calls, 4);
        assert_eq!(
            load_chunk(&mut store, updated.pos, updated.dimension).unwrap(),
            Some(updated.clone())
        );

        assert!(delete_chunk(&mut store, updated.pos, updated.dimension).unwrap());
        assert_eq!(store.batch_calls, 5);
        assert!(store.inner.0.is_empty());
    }

    #[test]
    fn block_entity_list_roundtrips_multiple_compounds_in_order() {
        let mut first = BTreeMap::new();
        first.insert("id".into(), Tag::String("minecraft:chest".into()));
        let mut second = BTreeMap::new();
        second.insert("id".into(), Tag::String("minecraft:furnace".into()));
        let bytes = encode_block_entities(&[first.clone(), second.clone()]).unwrap();
        assert_eq!(decode_block_entities(&bytes).unwrap(), vec![first, second]);
        assert!(decode_block_entities(&[]).unwrap().is_empty());
        let mut truncated = bytes;
        truncated.pop();
        assert!(decode_block_entities(&truncated).is_err());
    }

    #[test]
    fn estimated_bytes_counts_subchunks_biomes_and_block_entities() {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(0, 0),
            DimensionId::Overworld,
        )
        .unwrap();
        let empty = column.estimated_bytes();
        column
            .set_subchunk(
                MIN_SUBCHUNK_Y,
                SubChunk {
                    version: 8,
                    subchunk_y: None,
                    layers: vec![PalettedStorage {
                        is_runtime: true,
                        bits_per_block: 0,
                        palette: vec![PaletteEntry::Runtime(0)],
                        indices: vec![0; SUBCHUNK_VOLUME],
                    }],
                },
            )
            .unwrap();
        let with_subchunk = column.estimated_bytes();
        assert!(with_subchunk > empty + SUBCHUNK_VOLUME * 2);
        column.data3d = Some(Data3D {
            heightmap: [0; 256],
            sections: vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
        });
        let with_biomes = column.estimated_bytes();
        assert!(with_biomes > with_subchunk + BIOME_SECTION_COUNT * SUBCHUNK_VOLUME * 2);
        let mut entity = BTreeMap::new();
        entity.insert("id".to_string(), Tag::String("minecraft:chest".to_string()));
        entity.insert("payload".to_string(), Tag::ByteArray(vec![7; 1024]));
        column.block_entities.push(entity);
        let with_entity = column.estimated_bytes();
        assert!(with_entity > with_biomes + 1024);
    }
}
