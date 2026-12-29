//! Core types, version isolation, canonical hashing, and verified Bedrock
//! Edition (`1.21.51` primary, `1.21.50` compatibility) physics constants.

pub mod coords;
pub mod hash;
pub mod physics;
pub mod version;

pub use coords::{ActorRuntimeId, ActorUniqueId, BlockPos, ChunkPos, DimensionId, SubChunkPos};
pub use hash::fnv1a_32;
pub use version::{PROTOCOL_VERSION_766, RAKNET_PROTOCOL_VERSION_11, TargetVersion};
