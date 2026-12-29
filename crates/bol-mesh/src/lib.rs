//! Headless CPU subchunk mesher matching the `RES-006` / `ADR-0004` rendering blueprint:
//! - Compact **12-byte** (`3 x u32`) packed vertex format (`x,y,z` `0..=16`,
//!   `normal_id`, `ao_level`, `uv_corner`, `block_light`, `sky_light`,
//!   `texture_layer_id`, `flags`, `biome_tint_rgb`)
//! - Neighbor face culling (opaque-to-opaque and same-material translucent
//!   faces skipped, comparing touching face tile pairs)
//! - Per-face atlas tile selection on `BlockRenderInfo` (e.g. grass
//!   top/side/bottom, `IMPL-022`)
//! - Classic voxel smooth-lighting AO (`if side1 && side2 { 0 } else { 3 - (s1+s2+c) }`)
//!   with **AO anisotropy diagonal flip** (`ao0 + ao2 > ao1 + ao3`)
//! - Separate opaque, cutout, and translucent mesh buckets
//! - Frustum AABB culling helper

pub mod frustum;
pub mod mesher;
pub mod vertex;

pub use frustum::{Aabb3f, Frustum, Plane};
pub use mesher::{
    BlockRenderInfo, BlockRenderLayer, SubChunkMesh, SubChunkNeighbors, mesh_subchunk,
};
pub use vertex::{
    FLAG_CUTOUT, FLAG_TINTED, FLAG_TRANSLUCENT, Face, PackedChunkVertex, compute_vertex_ao,
};
