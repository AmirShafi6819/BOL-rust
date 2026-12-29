//! Clean-room demo scene for the client loop (`IMPL-014`).
//!
//! Builds one real `16x16x16` [`PalettedStorage`] subchunk from
//! [`bol_world`], resolves its runtime block IDs to [`BlockRenderInfo`] using
//! the clean-room fallback atlas tile indices from [`bol_render::atlas`], and
//! meshes it with [`bol_mesh::mesher::mesh_subchunk`] (neighbor face culling
//! and per-vertex AO). No proprietary assets or hand-authored quads are
//! involved.

use bol_mesh::mesher::{
    BlockRenderInfo, BlockRenderLayer, MeshBuffer, SubChunkNeighbors, mesh_subchunk,
};
use bol_render::atlas::tile_index_for_block;
use bol_world::subchunk::{PaletteEntry, PalettedStorage};
use bol_world::{SUBCHUNK_VOLUME, yzx_index};

const BLOCK_BEDROCK: u16 = 1;
const BLOCK_STONE: u16 = 2;
const BLOCK_DIRT: u16 = 3;
const BLOCK_GRASS: u16 = 4;
const BLOCK_OAK_PLANKS: u16 = 5;
const BLOCK_SAND: u16 = 6;
const PALETTE_LEN: u16 = 7;

const BLOCK_COUNT: usize = 16;

/// Builds the deterministic `16x16x16` demo subchunk.
///
/// Layout: bedrock floor at `y = 0`, stone at `y = 1..=3`, dirt at `y = 4`,
/// grass at `y = 5` (with a `4x4` sand patch in the `+X/+Z` corner), and a
/// `2x2x5` oak-plank pillar at `x/z = 6..=7`, `y = 6..=10`. Runtime palette IDs
/// are `0 = air`, then the block constants above in declaration order.
#[must_use]
pub fn build_demo_storage() -> PalettedStorage {
    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    let mut set = |x: usize, y: usize, z: usize, block: u16| {
        indices[yzx_index(x, y, z)] = block;
    };

    for x in 0..BLOCK_COUNT {
        for z in 0..BLOCK_COUNT {
            set(x, 0, z, BLOCK_BEDROCK);
            for y in 1..=3 {
                set(x, y, z, BLOCK_STONE);
            }
            set(x, 4, z, BLOCK_DIRT);
            let surface = if x >= 12 && z >= 12 {
                BLOCK_SAND
            } else {
                BLOCK_GRASS
            };
            set(x, 5, z, surface);
        }
    }

    for y in 6..=10 {
        for x in 6..=7 {
            for z in 6..=7 {
                set(x, y, z, BLOCK_OAK_PLANKS);
            }
        }
    }

    let palette = (0..PALETTE_LEN)
        .map(|id| PaletteEntry::Runtime(i32::from(id)))
        .collect();
    PalettedStorage {
        is_runtime: true,
        // 7 palette entries fit in 3 bits (`VALID_BPB` includes 3).
        bits_per_block: 3,
        palette,
        indices,
    }
}

/// Resolves a demo palette entry to its render descriptor.
///
/// Known runtime IDs map to opaque blocks textured with
/// [`bol_render::atlas::tile_index_for_block`]; air, unknown runtime IDs, and
/// persistent (NBT) entries are treated as [`BlockRenderInfo::AIR`].
#[must_use]
pub fn resolve_block(entry: &PaletteEntry) -> BlockRenderInfo {
    let block_id = match entry {
        PaletteEntry::Runtime(id) => match u16::try_from(*id) {
            Ok(BLOCK_BEDROCK) => "minecraft:bedrock",
            Ok(BLOCK_STONE) => "minecraft:stone",
            Ok(BLOCK_DIRT) => "minecraft:dirt",
            Ok(BLOCK_GRASS) => "minecraft:grass_block",
            Ok(BLOCK_OAK_PLANKS) => "minecraft:oak_planks",
            Ok(BLOCK_SAND) => "minecraft:sand",
            _ => return BlockRenderInfo::AIR,
        },
        PaletteEntry::Persistent(_) => return BlockRenderInfo::AIR,
    };
    BlockRenderInfo {
        layer: BlockRenderLayer::Opaque,
        texture_layer: tile_index_for_block(block_id),
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
    }
}

/// Builds the demo subchunk and returns its non-empty render-pass mesh
/// buffers (ready for [`bol_render::renderer::Renderer::upload_chunk_meshes`]).
///
/// Neighbors are left empty (`SubChunkNeighbors::default()`), so outer faces
/// of the subchunk are emitted.
#[must_use]
pub fn build_demo_meshes() -> Vec<MeshBuffer> {
    let storage = build_demo_storage();
    let mesh = mesh_subchunk(&storage, SubChunkNeighbors::default(), resolve_block);
    [mesh.opaque, mesh.cutout, mesh.translucent]
        .into_iter()
        .filter(|buffer| !buffer.vertices.is_empty() && !buffer.indices.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_render::atlas::{
        MISSING_TILE_INDEX, TILE_BEDROCK, TILE_DIRT, TILE_GRASS_BLOCK, TILE_OAK_PLANKS, TILE_SAND,
        TILE_STONE,
    };

    const BLOCK_AIR: u16 = 0;

    fn count_block(storage: &PalettedStorage, block: u16) -> usize {
        storage.indices.iter().filter(|&&i| i == block).count()
    }

    #[test]
    fn demo_storage_matches_layout_and_palette() {
        let storage = build_demo_storage();
        assert!(storage.is_runtime);
        assert_eq!(storage.bits_per_block, 3);
        assert_eq!(storage.indices.len(), SUBCHUNK_VOLUME);
        assert_eq!(storage.palette.len(), usize::from(PALETTE_LEN));
        assert!(storage.indices.iter().all(|&index| index < PALETTE_LEN));
        for (expected, entry) in storage.palette.iter().enumerate() {
            assert_eq!(entry, &PaletteEntry::Runtime(expected as i32));
        }

        assert_eq!(count_block(&storage, BLOCK_BEDROCK), 16 * 16);
        assert_eq!(count_block(&storage, BLOCK_STONE), 16 * 16 * 3);
        assert_eq!(count_block(&storage, BLOCK_DIRT), 16 * 16);
        assert_eq!(count_block(&storage, BLOCK_SAND), 4 * 4);
        assert_eq!(count_block(&storage, BLOCK_GRASS), 16 * 16 - 16);
        assert_eq!(count_block(&storage, BLOCK_OAK_PLANKS), 2 * 2 * 5);
        assert_eq!(
            count_block(&storage, BLOCK_AIR),
            SUBCHUNK_VOLUME - 16 * 16 * 6 - 20
        );
    }

    #[test]
    fn demo_mesh_is_well_formed_and_textured_from_atlas() {
        let meshes = build_demo_meshes();
        assert_eq!(meshes.len(), 1, "demo scene only uses opaque blocks");
        let mesh = &meshes[0];
        assert!(!mesh.vertices.is_empty());
        assert_eq!(mesh.vertices.len() % 4, 0, "quads are 4 packed vertices");
        assert_eq!(mesh.indices.len() % 6, 0, "quads are 2 triangles");
        assert!(mesh.indices.len() >= 6 * 100);
        assert!(
            mesh.indices
                .iter()
                .all(|&index| (index as usize) < mesh.vertices.len())
        );

        let mut layers = std::collections::BTreeSet::new();
        for vertex in &mesh.vertices {
            let [x, y, z] = vertex.pos();
            assert!(
                x <= 16 && y <= 16 && z <= 16,
                "packed local coords in 0..=16"
            );
            layers.insert(vertex.texture_layer());
        }
        for expected in [
            TILE_BEDROCK,
            TILE_STONE,
            TILE_DIRT,
            TILE_GRASS_BLOCK,
            TILE_OAK_PLANKS,
            TILE_SAND,
        ] {
            assert!(layers.contains(&expected), "missing tile layer {expected}");
        }
        assert!(!layers.contains(&MISSING_TILE_INDEX));
    }

    #[test]
    fn demo_meshes_are_deterministic() {
        assert_eq!(build_demo_meshes(), build_demo_meshes());
    }

    #[test]
    fn resolver_maps_known_ids_and_falls_back_to_air() {
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_STONE))),
            BlockRenderInfo {
                layer: BlockRenderLayer::Opaque,
                texture_layer: TILE_STONE,
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
            }
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(0)),
            BlockRenderInfo::AIR
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(999)),
            BlockRenderInfo::AIR
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Persistent(Default::default())),
            BlockRenderInfo::AIR
        );
    }
}
