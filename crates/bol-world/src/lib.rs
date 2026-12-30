//! Bedrock Edition (`1.21.50` / `1.21.51`) world format codecs:
//! - LevelDB chunk & actor (`digp`/`actorprefix`) key layouts
//! - SubChunk v8/v9 multi-layer paletted storage (`u32 LE` no-overflow packing, YZX order)
//! - `Data3D` heightmap (`256 x i16 LE`) header parsing
//! - `level.dat` 8-byte header + Little-Endian NBT world metadata (bounded file I/O)
//! - On-disk `WorldDirectory` (`level.dat` + `db/`) with `WorldStore`, creation defaults, and save/delete lifecycle (feature `leveldb-storage`)

pub mod keys;
pub mod level_dat;
#[cfg(feature = "leveldb-storage")]
pub mod storage;
pub mod subchunk;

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
    SkippedWorld, StorageError, WORLD_DB_DIR_NAME, WorldDirectory, WorldDirectoryError, WorldInfo,
    WorldList, WorldStore, is_valid_world_dir, list_worlds,
};
pub use subchunk::{PalettedStorage, SUBCHUNK_VOLUME, SubChunk, SubChunkError, yzx_index};
