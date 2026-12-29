//! Bedrock Edition (`1.21.50` / `1.21.51`) world format codecs:
//! - LevelDB chunk & actor (`digp`/`actorprefix`) key layouts
//! - SubChunk v8/v9 multi-layer paletted storage (`u32 LE` no-overflow packing, YZX order)
//! - `Data3D` (`0x2B`) heightmap (`256 x i16 LE`) and 3D paletted biome sections
//! - `level.dat` 8-byte header and Little-Endian NBT metadata codec

pub mod data3d;
pub mod keys;
pub mod level_dat;
#[cfg(feature = "leveldb-storage")]
pub mod storage;
pub mod subchunk;

pub use data3d::{BIOME_SECTION_INHERIT_HEADER, BiomeSection, Data3D, MAX_BIOME_SECTIONS};
pub use keys::{
    ChunkKeyTag, LevelDbKey, decode_actor_key, decode_chunk_key, encode_actor_key,
    encode_chunk_key, encode_digp_key,
};
pub use level_dat::{LEVEL_DAT_VERSION_MODERN, LevelDat, LevelDatError, MAX_LEVEL_DAT_BYTES};
pub use subchunk::{
    PalettedStorage, SUBCHUNK_VOLUME, SubChunk, SubChunkError, decode_data3d_heightmap, yzx_index,
};
