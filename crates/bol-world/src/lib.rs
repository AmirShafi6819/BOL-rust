//! Bedrock Edition (`1.21.50` / `1.21.51`) world format codecs:
//! - LevelDB chunk & actor (`digp`/`actorprefix`) key layouts
//! - Modern actor storage (`digp` digests + `actorprefix` NBT records, `IMPL-031`) and legacy inline `0x32` entity lists (`IMPL-032`)
//! - SubChunk v8/v9 multi-layer paletted storage (`u32 LE` no-overflow packing, YZX order)
//! - Full `Data3D` codec (heightmap + 24 paletted biome sections, repeat sentinel)
//! - Signed-Y chunk column assembly (`0x2C`/`0x2B`/`0x2F`/`0x31`/`0x36`) over a raw `ChunkRecordStore` (`IMPL-033`)
//! - `level.dat` 8-byte header + Little-Endian NBT world metadata (bounded file I/O)
//! - On-disk `WorldDirectory` (`level.dat` + `db/`) with `WorldStore`, creation defaults, and save/delete lifecycle (feature `leveldb-storage`)

pub mod actors;
pub mod chunk;
pub mod data3d;
pub mod keys;
pub mod level_dat;
#[cfg(feature = "leveldb-storage")]
pub mod storage;
pub mod subchunk;

pub use actors::{
    ACTOR_DIGEST_PREFIX, ACTOR_DIGEST_VERSION_TAG, ACTOR_PREFIX, ACTOR_STORAGE_KEY_LEN,
    ActorDigest, ActorError, ActorRecord, ActorStorageKey, MAX_ACTOR_DIGEST_BYTES,
    MAX_ACTOR_DIGEST_ENTRIES, MAX_ACTOR_RECORD_BYTES, MAX_LEGACY_ENTITY_BYTES,
    actor_storage_key_for_record, decode_actor_digest, decode_actor_digest_version,
    decode_actor_storage_key, decode_legacy_actors, derive_actor_storage_key, encode_actor_digest,
    encode_actor_digest_version, encode_actor_storage_key, encode_legacy_actors,
};
pub use chunk::{
    CHUNK_VERSION_1_18_30, CHUNK_VERSION_1_21_40, ChunkColumn, ChunkError, ChunkFinalization,
    ChunkRecordError, ChunkRecordStore, ChunkRecordWrite, MAX_BLOCK_ENTITIES_BYTES, MAX_SUBCHUNK_Y,
    MIN_SUBCHUNK_Y, SUBCHUNK_SECTION_COUNT, chunk_from_network_payload, delete_chunk, load_chunk,
    store_chunk,
};
pub use data3d::{
    BIOME_SECTION_COUNT, BIOME_SENTINEL_BPB, BiomeSection, Data3D, Data3DError, HEIGHTMAP_BYTES,
    WORLD_MAX_Y_EXCLUSIVE, WORLD_MIN_Y,
};
pub use keys::{
    ChunkKeyTag, LevelDbKey, decode_actor_key, decode_chunk_key, encode_actor_key,
    encode_chunk_key, encode_digp_key,
};
pub use level_dat::{
    GENERATOR_FLAT, GENERATOR_INFINITE, GENERATOR_LIMITED, LEVEL_DAT_FILE_NAME,
    LEVEL_DAT_HEADER_LEN, LEVEL_DAT_NETWORK_VERSION_MODERN, LEVEL_DAT_VERSION_MODERN, LevelDat,
    LevelDatError, LevelDatFileError, MAX_LEVEL_DAT_BYTES, MAX_LEVEL_DAT_FILE_BYTES,
    WorldCreationOptions, WorldGenerator, target_version_array,
};
#[cfg(feature = "leveldb-storage")]
pub use storage::{
    ActorGcReport, ActorStoreError, ChunkActors, DEFAULT_SCAN_MAX_BYTES, DEFAULT_SCAN_MAX_ENTRIES,
    ScanEntry, ScanLimits, SkippedWorld, StorageError, StorageScanError, StoreWrite,
    WORLD_DB_DIR_NAME, WorldDirectory, WorldDirectoryError, WorldInfo, WorldList, WorldStore,
    is_valid_world_dir, list_worlds,
};
pub use subchunk::{
    PaletteEntry, PalettedStorage, SUBCHUNK_VOLUME, SubChunk, SubChunkError, yzx_index,
};
