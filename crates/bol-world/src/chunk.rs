//! Bedrock chunk column assembly (`IMPL-024`): loads and stores a complete
//! chunk column (version record + `Data3D` + subchunks) through a raw
//! key/value record store, and answers world-space block/biome queries.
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
//! - **Section indexing** — `24` subchunk slots covering world
//!   `Y = -64..=319`; world Y maps to section `(y - (-64)) >> 4` and local
//!   `y & 15`. `[VERIFIED]` `PM@5.23.3` `LevelDB.php`
//!   (world Y range `-64..320`, 24 biome sections) and `Chunk.php`
//!   (`$y >> SubChunk::COORD_BIT_SIZE`).
//! - **Legacy records** — the pre-`1.18` `Data2D` (`0x2D`) and legacy version
//!   record (`0x76`) are rejected: our targets never produce them.

use bol_core::{ChunkPos, DimensionId};

use crate::data3d::{BIOME_SECTION_COUNT, Data3D, Data3DError, WORLD_MAX_Y_EXCLUSIVE, WORLD_MIN_Y};
use crate::keys::{ChunkKeyTag, LevelDbKey, encode_chunk_key, encode_digp_key};
use crate::subchunk::{PaletteEntry, SubChunk, SubChunkError};

/// Chunk format version byte of `1.18.30` (first version with the modern
/// `24`-section layout our targets share).
pub const CHUNK_VERSION_1_18_30: u8 = 40;

/// Chunk format version byte of `1.21.40` — the format written by
/// `1.21.50`/`1.21.51` (Bedrock's chunk-format version lags the game
/// version; `42` only appears with `1.21.120`).
pub const CHUNK_VERSION_1_21_40: u8 = 41;

/// Errors from loading, storing, or querying a chunk column.
#[derive(Debug, Clone, PartialEq)]
pub enum ChunkError {
    /// A record could not be read from or written to the store.
    Record(ChunkRecordError),
    /// The chunk version record was present but malformed.
    MalformedVersionRecord,
    /// The chunk version byte is one this codec does not support (only `40`
    /// and `41` are valid for the target versions).
    UnsupportedChunkVersion(u8),
    /// A `Data3D` record failed to decode.
    Data3D(Data3DError),
    /// A SubChunk record failed to decode.
    SubChunk(SubChunkError),
    /// A SubChunk key carried a section index outside `0..24`.
    SubChunkIndexOutOfRange(i8),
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
            Self::Data3D(e) => write!(f, "Data3D decode failed: {e}"),
            Self::SubChunk(e) => write!(f, "SubChunk decode failed: {e}"),
            Self::SubChunkIndexOutOfRange(index) => {
                write!(
                    f,
                    "subchunk section index {index} outside 0..{BIOME_SECTION_COUNT}"
                )
            }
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

/// A record-store I/O failure surfaced through [`ChunkRecordStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRecordError(pub String);

impl std::fmt::Display for ChunkRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "chunk record store failure: {}", self.0)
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
}

/// A fully or partially loaded chunk column.
///
/// Subchunk slots hold `None` where the world stored no subchunk record;
/// queries into those regions return `None` (matching how Bedrock treats
/// never-generated sections as air).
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
    /// `24` subchunk slots; slot `i` covers world Y `WORLD_MIN_Y + i*16`.
    pub subchunks: Vec<Option<SubChunk>>,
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
            subchunks: vec![None; BIOME_SECTION_COUNT],
        })
    }

    /// Maps a world Y coordinate to its subchunk slot index (`0..24`).
    #[must_use]
    pub fn section_index_for_world_y(world_y: i32) -> Option<usize> {
        let offset = world_y.checked_sub(WORLD_MIN_Y)?;
        if !(0..WORLD_MAX_Y_EXCLUSIVE - WORLD_MIN_Y).contains(&offset) {
            return None;
        }
        usize::try_from(offset).ok().map(|offset| offset >> 4)
    }

    /// Installs `subchunk` into slot `section` (`0..24`).
    ///
    /// # Errors
    ///
    /// Returns [`ChunkError::SubChunkIndexOutOfRange`] when `section` is out
    /// of range.
    pub fn set_subchunk(&mut self, section: usize, subchunk: SubChunk) -> Result<(), ChunkError> {
        let index = i8::try_from(section)
            .map_err(|_| ChunkError::SubChunkIndexOutOfRange(section as i8))?;
        if section >= BIOME_SECTION_COUNT {
            return Err(ChunkError::SubChunkIndexOutOfRange(index));
        }
        self.subchunks[section] = Some(subchunk);
        Ok(())
    }

    /// The block palette entry at column-local `(x, world_y, z)`, or `None`
    /// when the coordinates leave the column or the section was never
    /// generated.
    #[must_use]
    pub fn block(&self, x: usize, world_y: i32, z: usize) -> Option<&PaletteEntry> {
        if x >= 16 || z >= 16 {
            return None;
        }
        let section = self
            .subchunks
            .get(Self::section_index_for_world_y(world_y)?)?
            .as_ref()?;
        let local_y = usize::try_from(world_y - WORLD_MIN_Y).ok()? & 0x0F;
        section.layers.first()?.get(x, local_y, z)
    }

    /// The biome ID at column-local `(x, world_y, z)`, or `None` when the
    /// coordinates leave the column or no `Data3D` record exists.
    #[must_use]
    pub fn biome(&self, x: usize, world_y: i32, z: usize) -> Option<i32> {
        self.data3d.as_ref()?.biome(x, world_y, z)
    }

    /// The raw `256 x i16` heightmap, when a `Data3D` record exists.
    #[must_use]
    pub fn heightmap(&self) -> Option<&[i16; 256]> {
        self.data3d.as_ref().map(|data| &data.heightmap)
    }
}

/// Reads one record of this column from `store`, if present.
fn get_column_record(
    store: &mut impl ChunkRecordStore,
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Result<Option<Vec<u8>>, ChunkError> {
    let key = encode_chunk_key(LevelDbKey {
        chunk: pos,
        dimension,
        tag: tag as u8,
        subchunk_y,
    });
    store.get_record(&key).map_err(ChunkError::Record)
}

/// Loads a chunk column from `store`.
///
/// Reads the version record first (`0x2C`, falling back to the legacy
/// `0x76` byte so pre-`1.18` saves fail with a clear version error instead
/// of "chunk missing"), then the `Data3D` record and every subchunk record.
///
/// A column with no version record at all returns `Ok(None)` — the chunk was
/// never generated. Any structurally invalid record is a hard error rather
/// than silently skipped.
///
/// # Errors
///
/// Returns [`ChunkError`] for store failures, unsupported versions, or
/// malformed records.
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
    let version = *version_bytes
        .first()
        .ok_or(ChunkError::MalformedVersionRecord)?;
    let mut column = ChunkColumn::new(version, pos, dimension)?;

    if let Some(data3d_bytes) = get_column_record(store, pos, dimension, ChunkKeyTag::Data3D, None)?
    {
        column.data3d = Some(Data3D::decode(&data3d_bytes)?);
    }

    for section in 0..BIOME_SECTION_COUNT {
        let section_y = i8::try_from(section).expect("24 sections fit i8");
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
        let subchunk = SubChunk::decode(&subchunk_bytes)?;
        column.set_subchunk(section, subchunk)?;
    }

    Ok(Some(column))
}

/// Writes a chunk column back to `store`: version record, `Data3D` (when
/// present), and every present subchunk.
///
/// Additive only: records for slots that are `None` in `column` are left
/// untouched in the store rather than deleted (deleting superseded sections
/// is a later task; nothing silently disappears).
///
/// # Errors
///
/// Returns [`ChunkError`] for store failures, unsupported versions, or a
/// structurally invalid `Data3D`/SubChunk.
pub fn store_chunk(
    store: &mut impl ChunkRecordStore,
    column: &ChunkColumn,
) -> Result<(), ChunkError> {
    if column.version != CHUNK_VERSION_1_18_30 && column.version != CHUNK_VERSION_1_21_40 {
        return Err(ChunkError::UnsupportedChunkVersion(column.version));
    }

    put_record(store, column, ChunkKeyTag::Version, None, &[column.version])?;

    if let Some(data3d) = &column.data3d {
        put_record(store, column, ChunkKeyTag::Data3D, None, &data3d.encode()?)?;
    }

    for (section, slot) in column.subchunks.iter().enumerate() {
        let Some(subchunk) = slot else {
            continue;
        };
        let section_y =
            i8::try_from(section).map_err(|_| ChunkError::SubChunkIndexOutOfRange(i8::MAX))?;
        put_record(
            store,
            column,
            ChunkKeyTag::SubChunkPrefix,
            Some(section_y),
            &subchunk.encode()?,
        )?;
    }

    Ok(())
}

/// Writes one record of `column` to `store` under its canonical key.
fn put_record(
    store: &mut impl ChunkRecordStore,
    column: &ChunkColumn,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
    value: &[u8],
) -> Result<(), ChunkError> {
    let key = encode_chunk_key(LevelDbKey {
        chunk: column.pos,
        dimension: column.dimension,
        tag: tag as u8,
        subchunk_y,
    });
    store.put_record(&key, value).map_err(ChunkError::Record)
}

/// Decodes a raw `digp` actor-digest record body into the list of actor
/// unique IDs it enumerates (`i64 LE`, concatenated), for callers walking a
/// whole world's actors. An empty record yields an empty list.
///
/// # Errors
///
/// Returns [`ChunkError::MalformedVersionRecord`]-style length errors as
/// [`ChunkError::Record`] with a descriptive message when the body is not a
/// multiple of eight bytes.
pub fn decode_digp_actors(bytes: &[u8]) -> Result<Vec<i64>, ChunkError> {
    if bytes.len() % 8 != 0 {
        return Err(ChunkError::Record(ChunkRecordError(format!(
            "digp record length {} is not a multiple of 8",
            bytes.len()
        ))));
    }
    Ok(bytes
        .chunks_exact(8)
        .map(|chunk| i64::from_le_bytes(chunk.try_into().expect("chunks_exact yields 8 bytes")))
        .collect())
}

/// Encodes a `digp` record key for `pos`/`dimension` (re-exported for
/// callers assembling full-world scans; the value body is the concatenated
/// `i64 LE` actor IDs, see [`decode_digp_actors`]).
#[must_use]
pub fn digp_key(pos: ChunkPos, dimension: DimensionId) -> Vec<u8> {
    encode_digp_key(pos, dimension)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data3d::BiomeSection;
    use crate::subchunk::PalettedStorage;
    use bol_nbt::Tag;
    use std::collections::BTreeMap;

    /// Feature-independent in-memory record store for hermetic tests.
    #[derive(Default)]
    struct MemRecords(BTreeMap<Vec<u8>, Vec<u8>>);

    impl ChunkRecordStore for MemRecords {
        fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
            Ok(self.0.get(key).cloned())
        }

        fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError> {
            self.0.insert(key.to_vec(), value.to_vec());
            Ok(())
        }
    }

    fn air_subchunk(layer_palette: Vec<crate::subchunk::PaletteEntry>) -> SubChunk {
        SubChunk {
            version: 9,
            subchunk_y: None,
            layers: vec![PalettedStorage {
                is_runtime: false,
                bits_per_block: 0,
                palette: layer_palette,
                indices: vec![0; crate::subchunk::SUBCHUNK_VOLUME],
            }],
        }
    }

    fn stone_subchunk(section_y: i8) -> SubChunk {
        let mut block = BTreeMap::new();
        block.insert("name".into(), Tag::String("minecraft:stone".into()));
        block.insert("version".into(), Tag::Int(18_100_000));
        let mut subchunk = air_subchunk(vec![crate::subchunk::PaletteEntry::Persistent(block)]);
        subchunk.subchunk_y = Some(section_y);
        subchunk
    }

    fn sample_column() -> ChunkColumn {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(-3, 7),
            DimensionId::Overworld,
        )
        .expect("version 41 is supported");
        let mut data3d = Data3D {
            heightmap: [0i16; 256],
            sections: vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
        };
        data3d.heightmap[255] = 319;
        data3d.sections[0] = BiomeSection::uniform(193); // pale garden at bedrock level
        column.data3d = Some(data3d);
        column.set_subchunk(0, stone_subchunk(0)).expect("slot 0");
        column
            .set_subchunk(23, stone_subchunk(23))
            .expect("slot 23");
        column
    }

    #[test]
    fn section_index_covers_the_modern_overworld() {
        assert_eq!(ChunkColumn::section_index_for_world_y(-64), Some(0));
        assert_eq!(ChunkColumn::section_index_for_world_y(-49), Some(0));
        assert_eq!(ChunkColumn::section_index_for_world_y(-48), Some(1));
        assert_eq!(ChunkColumn::section_index_for_world_y(0), Some(4));
        assert_eq!(ChunkColumn::section_index_for_world_y(319), Some(23));
        assert_eq!(ChunkColumn::section_index_for_world_y(-65), None);
        assert_eq!(ChunkColumn::section_index_for_world_y(320), None);
        assert_eq!(ChunkColumn::section_index_for_world_y(i32::MIN), None);
        assert_eq!(ChunkColumn::section_index_for_world_y(i32::MAX), None);
    }

    #[test]
    fn rejects_unsupported_version_bytes() {
        assert!(matches!(
            ChunkColumn::new(39, ChunkPos::new(0, 0), DimensionId::Overworld),
            Err(ChunkError::UnsupportedChunkVersion(39))
        ));
        assert!(matches!(
            ChunkColumn::new(42, ChunkPos::new(0, 0), DimensionId::Overworld),
            Err(ChunkError::UnsupportedChunkVersion(42))
        ));
        assert!(ChunkColumn::new(40, ChunkPos::new(0, 0), DimensionId::Overworld).is_ok());
        assert!(ChunkColumn::new(41, ChunkPos::new(0, 0), DimensionId::Overworld).is_ok());
    }

    #[test]
    fn queries_hit_blocks_biomes_and_absent_sections() {
        let column = sample_column();

        // Block query inside a present section (slot 0, world y -64).
        let entry = column.block(5, -64, 5).expect("stone section present");
        let crate::subchunk::PaletteEntry::Persistent(map) = entry else {
            panic!("expected persistent palette entry");
        };
        assert_eq!(
            map.get("name"),
            Some(&Tag::String("minecraft:stone".into()))
        );

        // Block query into a never-generated section (slot 1).
        assert_eq!(column.block(5, -48, 5), None);
        // Out-of-column queries.
        assert_eq!(column.block(16, 0, 0), None);
        assert_eq!(column.block(0, 320, 0), None);
        assert_eq!(column.block(0, -65, 0), None);

        // Biome queries through Data3D.
        assert_eq!(column.biome(0, -64, 0), Some(193));
        assert_eq!(column.biome(0, 319, 0), Some(1));
        assert_eq!(column.biome(0, 320, 0), None);

        // Heightmap passthrough.
        assert_eq!(column.heightmap().map(|map| map[255]), Some(319));
    }

    #[test]
    fn column_without_data3d_answers_none_for_biomes() {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(0, 0),
            DimensionId::Overworld,
        )
        .expect("valid");
        column.data3d = None;
        assert_eq!(column.biome(0, 0, 0), None);
        assert!(column.heightmap().is_none());
    }

    #[test]
    fn store_then_load_roundtrips_a_full_column() {
        let mut store = MemRecords::default();
        let column = sample_column();
        store_chunk(&mut store, &column).expect("store column");

        let loaded = load_chunk(&mut store, column.pos, column.dimension).expect("load column");
        assert_eq!(loaded, Some(column));
    }

    #[test]
    fn load_reports_missing_chunks_as_none() {
        let mut store = MemRecords::default();
        assert_eq!(
            load_chunk(&mut store, ChunkPos::new(9, 9), DimensionId::Overworld).expect("load"),
            None
        );
    }

    #[test]
    fn load_rejects_bad_and_legacy_version_records() {
        let mut store = MemRecords::default();
        let key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(1, 2),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::Version as u8,
            subchunk_y: None,
        });
        store.put_record(&key, &[41]).expect("put");

        // Truncated to zero bytes.
        store.put_record(&key, &[]).expect("put");
        assert!(matches!(
            load_chunk(&mut store, ChunkPos::new(1, 2), DimensionId::Overworld),
            Err(ChunkError::MalformedVersionRecord)
        ));

        // Pre-1.18 version byte 22 (1.16.210) via the modern key.
        store.put_record(&key, &[22]).expect("put");
        assert!(matches!(
            load_chunk(&mut store, ChunkPos::new(1, 2), DimensionId::Overworld),
            Err(ChunkError::UnsupportedChunkVersion(22))
        ));

        // Legacy 0x76 record with a pre-1.18 byte: named error, not "missing".
        store.0.remove(&key);
        let legacy_key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(1, 2),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::VersionLegacy as u8,
            subchunk_y: None,
        });
        store.put_record(&legacy_key, &[7]).expect("put");
        assert!(matches!(
            load_chunk(&mut store, ChunkPos::new(1, 2), DimensionId::Overworld),
            Err(ChunkError::UnsupportedChunkVersion(7))
        ));
    }

    #[test]
    fn load_surfaces_malformed_data3d_and_subchunk_records() {
        let mut store = MemRecords::default();
        let pos = ChunkPos::new(4, 4);
        store
            .put_record(
                &encode_chunk_key(LevelDbKey {
                    chunk: pos,
                    dimension: DimensionId::Overworld,
                    tag: ChunkKeyTag::Version as u8,
                    subchunk_y: None,
                }),
                &[41],
            )
            .expect("put");
        store
            .put_record(
                &encode_chunk_key(LevelDbKey {
                    chunk: pos,
                    dimension: DimensionId::Overworld,
                    tag: ChunkKeyTag::Data3D as u8,
                    subchunk_y: None,
                }),
                &[0u8; 10],
            )
            .expect("put");
        assert!(matches!(
            load_chunk(&mut store, pos, DimensionId::Overworld),
            Err(ChunkError::Data3D(Data3DError::TruncatedHeightmap))
        ));

        // A subchunk record with an unsupported version byte.
        store.0.remove(&encode_chunk_key(LevelDbKey {
            chunk: pos,
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::Data3D as u8,
            subchunk_y: None,
        }));
        store
            .put_record(
                &encode_chunk_key(LevelDbKey {
                    chunk: pos,
                    dimension: DimensionId::Overworld,
                    tag: ChunkKeyTag::SubChunkPrefix as u8,
                    subchunk_y: Some(4),
                }),
                &[7, 1, 0],
            )
            .expect("put");
        assert!(matches!(
            load_chunk(&mut store, pos, DimensionId::Overworld),
            Err(ChunkError::SubChunk(SubChunkError::UnsupportedVersion(7)))
        ));
    }

    #[test]
    fn load_handles_dimension_keyed_columns() {
        let mut store = MemRecords::default();
        let pos = ChunkPos::new(-1, -1);
        let nether_key = encode_chunk_key(LevelDbKey {
            chunk: pos,
            dimension: DimensionId::Nether,
            tag: ChunkKeyTag::Version as u8,
            subchunk_y: None,
        });
        store.put_record(&nether_key, &[41]).expect("put");
        let overworld_key = encode_chunk_key(LevelDbKey {
            chunk: pos,
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::Version as u8,
            subchunk_y: None,
        });
        store.put_record(&overworld_key, &[41]).expect("put");

        let nether = load_chunk(&mut store, pos, DimensionId::Nether)
            .expect("load")
            .expect("present");
        assert_eq!(nether.dimension, DimensionId::Nether);
        assert_eq!(nether.subchunks.len(), BIOME_SECTION_COUNT);
        // Same coordinates, other dimension: independent record.
        let overworld = load_chunk(&mut store, pos, DimensionId::Overworld)
            .expect("load")
            .expect("present");
        assert_eq!(overworld.dimension, DimensionId::Overworld);
    }

    #[test]
    fn stored_records_use_canonical_keys() {
        let mut store = MemRecords::default();
        let column = sample_column();
        store_chunk(&mut store, &column).expect("store");

        let version_key = encode_chunk_key(LevelDbKey {
            chunk: column.pos,
            dimension: column.dimension,
            tag: ChunkKeyTag::Version as u8,
            subchunk_y: None,
        });
        assert_eq!(store.0.get(&version_key), Some(&vec![41]));

        let subchunk_key = encode_chunk_key(LevelDbKey {
            chunk: column.pos,
            dimension: column.dimension,
            tag: ChunkKeyTag::SubChunkPrefix as u8,
            subchunk_y: Some(23),
        });
        assert!(store.0.contains_key(&subchunk_key), "slot 23 must be keyed");
        // The key round-trips through the decoder.
        assert_eq!(
            crate::keys::decode_chunk_key(&subchunk_key).map(|key| key.subchunk_y),
            Some(Some(23))
        );
        // digp key helper matches the canonical encoder.
        assert_eq!(digp_key(column.pos, column.dimension).len(), 12);
    }

    #[test]
    fn digp_actor_ids_decode() {
        assert_eq!(decode_digp_actors(&[]), Ok(Vec::new()));
        let body: Vec<u8> = [1i64, -2, 3].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(decode_digp_actors(&body), Ok(vec![1, -2, 3]));
        assert!(decode_digp_actors(&[0u8; 5]).is_err());
    }

    #[test]
    fn set_subchunk_rejects_out_of_range_slots() {
        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(0, 0),
            DimensionId::Overworld,
        )
        .expect("valid");
        assert!(column.set_subchunk(24, stone_subchunk(24)).is_err());
        assert!(column.set_subchunk(23, stone_subchunk(23)).is_ok());
    }
}
