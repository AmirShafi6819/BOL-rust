//! Bedrock Edition (`1.21.50` / `1.21.51`) world format codecs:
//! - LevelDB chunk & actor (`digp`/`actorprefix`) key layouts
//! - SubChunk v8/v9 multi-layer paletted storage (`u32 LE` no-overflow packing, YZX order)
//! - `Data3D` heightmap + `24` paletted 3D biome sections (`0x2B`)
//! - Full chunk column assembly over a raw key/value record store

pub mod chunk;
pub mod data3d;
pub mod keys;
#[cfg(feature = "leveldb-storage")]
pub mod storage;
pub mod subchunk;

pub use chunk::{
    CHUNK_VERSION_1_18_30, CHUNK_VERSION_1_21_40, ChunkColumn, ChunkError, ChunkRecordError,
    ChunkRecordStore, decode_digp_actors, digp_key, load_chunk, store_chunk,
};
pub use data3d::{
    BIOME_SECTION_COUNT, BIOME_SENTINEL_BPB, Data3D, Data3DError, HEIGHTMAP_BYTES,
    WORLD_MAX_Y_EXCLUSIVE, WORLD_MIN_Y,
};
pub use keys::{
    ChunkKeyTag, LevelDbKey, decode_actor_key, decode_chunk_key, encode_actor_key,
    encode_chunk_key, encode_digp_key,
};
pub use subchunk::{PalettedStorage, SUBCHUNK_VOLUME, SubChunk, SubChunkError, yzx_index};
