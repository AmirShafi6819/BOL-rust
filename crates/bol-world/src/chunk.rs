//! Bedrock chunk column assembly (`IMPL-027`): loads and stores a complete
//! chunk column (version record + `Data3D` + subchunks) through raw
//! key/value records, and answers world-space block/biome queries.
//!
//! LevelDB layout (all keys in one flat keyspace, per `RES-005` / `EV-010`):
//!
//! | Key | Value |
//! |---|---|
//! | `<x: i32 LE><z: i32 LE>[dim: i32 LE]<tag>` | record |
//!
//! with `<tag> = 0x2C` (chunk format version, one byte), `0x2B` (`Data3D`),
//! and `0x2F` (SubChunk, plus a signed section-Y byte). Only the version
//! record is mandatory; a chunk without one does not exist.
//!
//! Verified format facts driving this module:
//!
//! - **Chunk version byte `41`** is the `1.21.40`-format used by our
//!   `1.21.50`/`1.21.51` targets; `40` is the identical `1.18.30`+ layout.
//!   `[VERIFIED]` `pmmp/PocketMine-MP@5.44.3`
//!   `src/world/format/io/leveldb/ChunkVersion.php`
//!   (`v1_18_30 = 40`, `v1_21_40 = 41`, `v1_21_120 = 42`). This resolves the
//!   `0x2C` byte question of `UNK-006`.
//! - **Section indexing** — `24` subchunk sections cover world
//!   `Y = -64..=319`; world Y maps to signed section Y
//!   `floor_div(y, 16)` in `-4..=19` and local `y = y.rem_euclid(16)`. The same
//!   signed section Y is appended as an `i8` to the `SubChunkPrefix` (`0x2F`)
//!   key (negative values like `-4` encode as `0xFC`). `[VERIFIED]`
//!   `pmmp/PocketMine-MP@5.44.3` `src/world/format/Chunk.php`
//!   (`MIN_SUBCHUNK_INDEX = -4`, `MAX_SUBCHUNK_INDEX = 19`,
//!   `$y >> SubChunk::COORD_BIT_SIZE`) and `LevelDB.php`.
//! - **Legacy records** — the pre-`1.18` `Data2D` (`0x2D`) and legacy version
//!   record (`0x76`) are rejected: our targets never produce them.

use bol_core::{ChunkPos, DimensionId};
use std::collections::BTreeMap;

use crate::data3d::{BIOME_SECTION_COUNT, Data3D};
use crate::keys::{ChunkKeyTag, LevelDbKey, encode_chunk_key};
use crate::subchunk::{PaletteEntry, SubChunk, SubChunkError};

/// Chunk format version byte of `1.18.30` (first version with the modern
/// `24`-section layout our targets share).
pub const CHUNK_VERSION_1_18_30: u8 = 40;

/// Chunk format version byte of `1.21.40` — the format written by
/// `1.21.50`/`1.21.51` (Bedrock's chunk-format version lags the game
/// version; `42` only appears with `1.21.120`).
pub const CHUNK_VERSION_1_21_40: u8 = 41;

/// Lowest signed subchunk section Y in a modern chunk column (`-4`,
/// covering world Y `-64..=-49`).
pub const MIN_SUBCHUNK_Y: i8 = -4;

/// Highest signed subchunk section Y in a modern chunk column (`19`,
/// covering world Y `304..=319`).
pub const MAX_SUBCHUNK_Y: i8 = 19;

/// Number of subchunk sections in a modern chunk column (`24`, matching
/// [`BIOME_SECTION_COUNT`]).
pub const SUBCHUNK_SECTION_COUNT: usize = BIOME_SECTION_COUNT;

/// Errors from loading, storing, or querying a chunk column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkError {
    /// A record could not be read from or written to the store.
    Record(ChunkRecordError),
    /// The chunk version record was present but was not exactly one byte.
    MalformedVersionRecord,
    /// The chunk version byte is one this codec does not support (only `40`
    /// and `41` are valid for the target versions).
    UnsupportedChunkVersion(u8),
    /// A legacy `Data2D` (`0x2D`) record was found; our targets use `Data3D`.
    LegacyData2D,
    /// A `Data3D` record did not contain exactly [`BIOME_SECTION_COUNT`]
    /// biome sections.
    InvalidBiomeSectionCount {
        /// Number of sections actually present.
        actual: usize,
        /// Required number of sections (`24`).
        expected: usize,
    },
    /// A `Data3D` record failed to decode or encode.
    Data3D(SubChunkError),
    /// A SubChunk record failed to decode or encode.
    SubChunk(SubChunkError),
    /// A subchunk was keyed outside the signed section range `-4..=19`.
    SubChunkYOutOfRange(i8),
    /// A subchunk's embedded section Y metadata disagrees with its key/slot
    /// (v9 must embed the matching signed Y; v8 must not carry one).
    SubChunkYMetadataMismatch {
        /// Signed section Y from the column key/map.
        section_y: i8,
        /// Embedded Y carried by the SubChunk value, if any.
        embedded: Option<i8>,
    },
}

impl std::fmt::Display for ChunkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Record(e) => write!(f, "record store error: {e}"),
            Self::MalformedVersionRecord => {
                write!(f, "chunk version record must be exactly one byte")
            }
            Self::UnsupportedChunkVersion(v) => write!(
                f,
                "unsupported chunk format version {v} (expected {CHUNK_VERSION_1_18_30} or {CHUNK_VERSION_1_21_40})"
            ),
            Self::LegacyData2D => {
                write!(f, "legacy Data2D chunk record is not supported")
            }
            Self::InvalidBiomeSectionCount { actual, expected } => write!(
                f,
                "Data3D has {actual} biome section(s), expected {expected}"
            ),
            Self::Data3D(e) => write!(f, "Data3D codec failed: {e}"),
            Self::SubChunk(e) => write!(f, "SubChunk codec failed: {e}"),
            Self::SubChunkYOutOfRange(section_y) => write!(
                f,
                "subchunk section Y {section_y} outside {MIN_SUBCHUNK_Y}..={MAX_SUBCHUNK_Y}"
            ),
            Self::SubChunkYMetadataMismatch {
                section_y,
                embedded,
            } => match embedded {
                Some(y) => write!(
                    f,
                    "subchunk at section Y {section_y} has incompatible embedded Y {y}"
                ),
                None => write!(
                    f,
                    "v9 subchunk at section Y {section_y} is missing its embedded Y"
                ),
            },
        }
    }
}

impl std::error::Error for ChunkError {}

impl From<ChunkRecordError> for ChunkError {
    fn from(value: ChunkRecordError) -> Self {
        Self::Record(value)
    }
}

/// A record-store I/O failure surfaced through [`ChunkRecordStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRecordError {
    /// Human-readable description of the failing store operation.
    pub message: String,
}

impl ChunkRecordError {
    /// Creates a record-store error with `message`.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ChunkRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "chunk record store failure: {}", self.message)
    }
}

impl std::error::Error for ChunkRecordError {}

/// Raw key/value access to a world database, so chunk assembly stays
/// independent of any specific storage engine. Implemented by
/// [`crate::storage::WorldStore`] under the `leveldb-storage` feature; tests
/// use a plain map.
pub trait ChunkRecordStore {
    /// Reads the value at `key`, or `None` if absent.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkRecordError`] when the store itself fails.
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError>;

    /// Writes `value` at `key`, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkRecordError`] when the store itself fails.
    fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError>;

    /// Removes `key` if present; deleting an absent key is a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkRecordError`] when the store itself fails.
    fn delete_record(&mut self, key: &[u8]) -> Result<(), ChunkRecordError>;
}

/// A fully or partially loaded chunk column.
///
/// Subchunk sections are keyed by signed world section Y (`-4..=19`).
/// Missing sections hold no entry; queries into those regions return `None`
/// (matching how Bedrock treats never-generated sections as air).
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkColumn {
    /// Chunk format version byte (`40` or `41`).
    pub version: u8,
    /// Column coordinate.
    pub pos: ChunkPos,
    /// Dimension the column belongs to.
    pub dimension: DimensionId,
    /// Heightmap + 24 biome sections, when a `Data3D` record exists.
    pub data3d: Option<Data3D>,
    /// Present subchunks keyed by signed world section Y (`-4..=19`).
    pub subchunks: BTreeMap<i8, SubChunk>,
}

impl ChunkColumn {
    /// Creates an empty column (no `Data3D`, no subchunks) at `version`.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkError::UnsupportedChunkVersion`] for any version byte
    /// other than `40`/`41`.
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
        })
    }

    /// Maps a world Y coordinate to its signed subchunk section Y
    /// (`world_y.div_euclid(16)` in `-4..=19`), or `None` outside the modern
    /// overworld column range `-64..=319`.
    #[must_use]
    pub fn section_y_for_world_y(world_y: i32) -> Option<i8> {
        let section = world_y.div_euclid(16);
        if !(i32::from(MIN_SUBCHUNK_Y)..=i32::from(MAX_SUBCHUNK_Y)).contains(&section) {
            return None;
        }
        i8::try_from(section).ok()
    }

    /// Installs `subchunk` under signed section Y `section_y` (`-4..=19`).
    ///
    /// Version-9 subchunks must carry the same embedded section Y as their key.
    ///
    /// # Errors
    ///
    /// Returns [`ChunkError::SubChunkYOutOfRange`] when `section_y` is out of
    /// range, or [`ChunkError::SubChunkYMetadataMismatch`] when a v9 payload's
    /// embedded Y disagrees with `section_y`.
    pub fn set_subchunk(&mut self, section_y: i8, subchunk: SubChunk) -> Result<(), ChunkError> {
        validate_section_y(section_y)?;
        validate_subchunk_section_y(section_y, &subchunk)?;
        self.subchunks.insert(section_y, subchunk);
        Ok(())
    }

    /// Returns the subchunk at signed section Y `section_y`, if present.
    #[must_use]
    pub fn subchunk(&self, section_y: i8) -> Option<&SubChunk> {
        self.subchunks.get(&section_y)
    }

    /// The block palette entry at column-local `(x, world_y, z)`, or `None`
    /// when the coordinates leave the column/dimension or the section was
    /// never generated.
    #[must_use]
    pub fn block(&self, x: usize, world_y: i32, z: usize) -> Option<&PaletteEntry> {
        if x >= 16 || z >= 16 {
            return None;
        }
        if !(self.dimension.min_y()..self.dimension.max_y_exclusive()).contains(&world_y) {
            return None;
        }
        let section_y = Self::section_y_for_world_y(world_y)?;
        let section = self.subchunks.get(&section_y)?;
        let local_y = usize::try_from(world_y.rem_euclid(16)).ok()?;
        section.layers.first()?.get(x, local_y, z)
    }

    /// The biome ID at column-local `(x, world_y, z)`, or `None` when the
    /// coordinates leave the column/dimension or no `Data3D` record exists.
    #[must_use]
    pub fn biome(&self, x: usize, world_y: i32, z: usize) -> Option<i32> {
        if x >= 16 || z >= 16 {
            return None;
        }
        if !(self.dimension.min_y()..self.dimension.max_y_exclusive()).contains(&world_y) {
            return None;
        }
        let section_y = Self::section_y_for_world_y(world_y)?;
        let biome_index = usize::try_from(i32::from(section_y) - i32::from(MIN_SUBCHUNK_Y)).ok()?;
        let local_y = usize::try_from(world_y.rem_euclid(16)).ok()?;
        self.data3d.as_ref()?.biome_at(biome_index, x, local_y, z)
    }

    /// The raw `256 x i16` heightmap, when a `Data3D` record exists.
    #[must_use]
    pub fn heightmap(&self) -> Option<&[i16; 256]> {
        self.data3d.as_ref().map(|data| &data.heightmap)
    }
}

fn validate_section_y(section_y: i8) -> Result<(), ChunkError> {
    if !(MIN_SUBCHUNK_Y..=MAX_SUBCHUNK_Y).contains(&section_y) {
        return Err(ChunkError::SubChunkYOutOfRange(section_y));
    }
    Ok(())
}

fn validate_subchunk_section_y(section_y: i8, subchunk: &SubChunk) -> Result<(), ChunkError> {
    let valid = match subchunk.version {
        8 => subchunk.subchunk_y.is_none(),
        9 => subchunk.subchunk_y == Some(section_y),
        _ => true,
    };
    if !valid {
        return Err(ChunkError::SubChunkYMetadataMismatch {
            section_y,
            embedded: subchunk.subchunk_y,
        });
    }
    Ok(())
}

fn column_record_key(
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

fn get_column_record(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Result<Option<Vec<u8>>, ChunkError> {
    let key = column_record_key(pos, dimension, tag, subchunk_y);
    store.get_record(&key).map_err(ChunkError::Record)
}

fn delete_column_record(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Result<(), ChunkError> {
    let key = column_record_key(pos, dimension, tag, subchunk_y);
    store.delete_record(&key).map_err(ChunkError::Record)
}

/// Loads a chunk column from `store`.
///
/// Reads the version record first (`0x2C`, falling back to the legacy `0x76`
/// byte so pre-1.18 saves fail with a clear version error instead of "chunk
/// missing"), then the `Data3D` record and every subchunk record keyed by
/// signed world section Y `-4..=19`.
///
/// A column with no version record at all returns `Ok(None)` — the chunk was
/// never generated. Any structurally invalid record is a hard error rather
/// than silently skipped.
///
/// # Errors
///
/// Returns [`ChunkError`] for store failures, unsupported/legacy versions,
/// malformed version records, legacy `Data2D`, invalid `Data3D` section
/// counts or payloads, malformed subchunks, and v9 subchunk Y mismatches.
pub fn load_chunk(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
) -> Result<Option<ChunkColumn>, ChunkError> {
    let version_record = match get_column_record(store, pos, dimension, ChunkKeyTag::Version, None)?
    {
        Some(bytes) => Some(bytes),
        // Legacy record: surface it so the version error names the byte
        // instead of reporting the chunk as missing.
        None => get_column_record(store, pos, dimension, ChunkKeyTag::VersionLegacy, None)?,
    };
    let Some(version_bytes) = version_record else {
        return Ok(None);
    };
    let version = match version_bytes.as_slice() {
        [version] => *version,
        _ => return Err(ChunkError::MalformedVersionRecord),
    };
    let mut column = ChunkColumn::new(version, pos, dimension)?;

    if get_column_record(store, pos, dimension, ChunkKeyTag::Data2D, None)?.is_some() {
        return Err(ChunkError::LegacyData2D);
    }

    if let Some(data3d_bytes) = get_column_record(store, pos, dimension, ChunkKeyTag::Data3D, None)?
    {
        let data3d = Data3D::decode(&data3d_bytes).map_err(ChunkError::Data3D)?;
        let actual = data3d.biome_sections.len();
        if actual != BIOME_SECTION_COUNT {
            return Err(ChunkError::InvalidBiomeSectionCount {
                actual,
                expected: BIOME_SECTION_COUNT,
            });
        }
        column.data3d = Some(data3d);
    }

    for offset in 0..SUBCHUNK_SECTION_COUNT {
        let section_y = MIN_SUBCHUNK_Y + offset as i8;
        let Some(subchunk_bytes) = get_column_record(
            store,
            pos,
            dimension,
            ChunkKeyTag::SubChunkPrefix,
            Some(section_y),
        )?
        else {
            continue;
        };
        let subchunk = SubChunk::decode(&subchunk_bytes).map_err(ChunkError::SubChunk)?;
        column.set_subchunk(section_y, subchunk)?;
    }

    Ok(Some(column))
}

/// Writes a chunk column back to `store`: version record, `Data3D` (when
/// present, exactly 24 biome sections), and every present subchunk keyed by
/// its signed section Y `-4..=19`. Records for absent `Data3D`/subchunk
/// sections, plus stale legacy `Data2D` (`0x2D`) and version (`0x76`)
/// records, are deleted so the store mirrors `column` rather than retaining
/// stale data.
///
/// All validation and encoding happen before the first store write, so an
/// invalid column leaves the store untouched. A store I/O failure while
/// applying records is returned as [`ChunkError::Record`] (the raw record
/// trait has no transaction primitive).
///
/// # Errors
///
/// Returns [`ChunkError`] for unsupported versions, wrong `Data3D` section
/// count, malformed `Data3D`/subchunk payloads, out-of-range subchunk Y, v9
/// embedded-Y mismatches, and store failures.
pub fn store_chunk(
    store: &mut impl ChunkRecordStore,
    column: &ChunkColumn,
) -> Result<(), ChunkError> {
    if column.version != CHUNK_VERSION_1_18_30 && column.version != CHUNK_VERSION_1_21_40 {
        return Err(ChunkError::UnsupportedChunkVersion(column.version));
    }

    if let Some(data3d) = &column.data3d {
        let actual = data3d.biome_sections.len();
        if actual != BIOME_SECTION_COUNT {
            return Err(ChunkError::InvalidBiomeSectionCount {
                actual,
                expected: BIOME_SECTION_COUNT,
            });
        }
    }

    for (&section_y, subchunk) in &column.subchunks {
        validate_section_y(section_y)?;
        validate_subchunk_section_y(section_y, subchunk)?;
    }

    let mut records: Vec<(Vec<u8>, Option<Vec<u8>>)> =
        Vec::with_capacity(4 + SUBCHUNK_SECTION_COUNT);

    records.push((
        column_record_key(column.pos, column.dimension, ChunkKeyTag::Version, None),
        Some(vec![column.version]),
    ));

    let data3d_value = match &column.data3d {
        Some(data3d) => Some(data3d.encode().map_err(ChunkError::Data3D)?),
        None => None,
    };
    records.push((
        column_record_key(column.pos, column.dimension, ChunkKeyTag::Data3D, None),
        data3d_value,
    ));

    // A modern overwrite must not leave stale pre-1.18 records behind:
    // `load_chunk` rejects `Data2D`, and a legacy version record would
    // describe the column incorrectly if read out of band.
    records.push((
        column_record_key(column.pos, column.dimension, ChunkKeyTag::Data2D, None),
        None,
    ));
    records.push((
        column_record_key(
            column.pos,
            column.dimension,
            ChunkKeyTag::VersionLegacy,
            None,
        ),
        None,
    ));

    for offset in 0..SUBCHUNK_SECTION_COUNT {
        let section_y = MIN_SUBCHUNK_Y + offset as i8;
        let value = match column.subchunks.get(&section_y) {
            Some(subchunk) => Some(subchunk.encode().map_err(ChunkError::SubChunk)?),
            None => None,
        };
        records.push((
            column_record_key(
                column.pos,
                column.dimension,
                ChunkKeyTag::SubChunkPrefix,
                Some(section_y),
            ),
            value,
        ));
    }

    for (key, value) in records {
        match value {
            Some(value) => store.put_record(&key, &value).map_err(ChunkError::Record)?,
            None => store.delete_record(&key).map_err(ChunkError::Record)?,
        }
    }

    Ok(())
}

/// Deletes a chunk column's version, `Data3D`, legacy `Data2D`/version, and
/// all subchunk records (`-4..=19`) from `store`.
///
/// Returns `true` when a modern or legacy version record existed before
/// deletion. Deletes other column records even if the version record was
/// already missing so partial/corrupt columns are cleaned up too.
///
/// # Errors
///
/// Returns [`ChunkError::Record`] when the store fails while reading or
/// deleting records.
pub fn delete_chunk(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
) -> Result<bool, ChunkError> {
    let had_version = get_column_record(store, pos, dimension, ChunkKeyTag::Version, None)?
        .is_some()
        || get_column_record(store, pos, dimension, ChunkKeyTag::VersionLegacy, None)?.is_some();

    delete_column_record(store, pos, dimension, ChunkKeyTag::Version, None)?;
    delete_column_record(store, pos, dimension, ChunkKeyTag::VersionLegacy, None)?;
    delete_column_record(store, pos, dimension, ChunkKeyTag::Data2D, None)?;
    delete_column_record(store, pos, dimension, ChunkKeyTag::Data3D, None)?;
    for offset in 0..SUBCHUNK_SECTION_COUNT {
        let section_y = MIN_SUBCHUNK_Y + offset as i8;
        delete_column_record(
            store,
            pos,
            dimension,
            ChunkKeyTag::SubChunkPrefix,
            Some(section_y),
        )?;
    }

    Ok(had_version)
}
