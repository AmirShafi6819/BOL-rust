//! Bedrock Edition (`1.21.50` / `1.21.51`) world format codecs:
//! - LevelDB chunk & actor (`digp`/`actorprefix`) key layouts
//! - SubChunk v8/v9 multi-layer paletted storage (`u32 LE` no-overflow packing, YZX order)
//! - `Data3D` (`0x2B`) heightmap (`256 x i16 LE`) and 3D paletted biome sections
//! - Chunk column assembly/store/load over raw key/value records (`0x2C`, `0x2B`, `0x2F`)

pub mod chunk;
pub mod data3d;
pub mod keys;
#[cfg(feature = "leveldb-storage")]
pub mod storage;
pub mod subchunk;

pub use chunk::{
    CHUNK_VERSION_1_18_30, CHUNK_VERSION_1_21_40, ChunkColumn, ChunkError, ChunkRecordError,
    ChunkRecordStore, MAX_SUBCHUNK_Y, MIN_SUBCHUNK_Y, SUBCHUNK_SECTION_COUNT, delete_chunk,
    load_chunk, store_chunk,
};
pub use data3d::{
    BIOME_SECTION_COUNT, BIOME_SECTION_INHERIT_HEADER, BIOME_SENTINEL_BPB, BiomeSection, Data3D,
    MAX_BIOME_SECTIONS,
};
pub use keys::{
    ChunkKeyTag, LevelDbKey, decode_actor_key, decode_chunk_key, encode_actor_key,
    encode_chunk_key, encode_digp_key,
};
pub use subchunk::{
    PalettedStorage, SUBCHUNK_VOLUME, SubChunk, SubChunkError, decode_data3d_heightmap, yzx_index,
};
