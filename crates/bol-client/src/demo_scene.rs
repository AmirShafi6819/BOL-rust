//! Clean-room demo scene for the client loop (`IMPL-014`, extended for
//! material passes in `IMPL-015` and world-placed multi-subchunk scenes in
//! `IMPL-016`).
//!
//! Builds one real `16x16x16` [`PalettedStorage`] subchunk from
//! [`bol_world`], resolves its runtime block IDs to [`BlockRenderInfo`] using
//! the clean-room fallback atlas tile indices from [`bol_render::atlas`], and
//! meshes it with [`bol_mesh::mesher::mesh_subchunk`] (neighbor face culling
//! and per-vertex AO). The subchunk contains opaque terrain, an alpha-cutout
//! oak leaf canopy (`BlockRenderLayer::Cutout`) and a translucent water pond
//! (`BlockRenderLayer::Translucent`), so all three material passes are
//! exercised. [`build_demo_scene`] places that clean-room subchunk in a
//! `3x1x3` world grid at `16`-block spacing for world-space rendering and
//! view-frustum culling; each grid cell is meshed with its real horizontal
//! [`SubChunkNeighbors`] so shared boundary faces hidden between adjacent
//! subchunks are culled (`IMPL-019`). No proprietary assets or hand-authored
//! quads are involved.

use bol_mesh::mesher::{
    BlockRenderInfo, BlockRenderLayer, SubChunkMesh, SubChunkNeighbors, mesh_subchunk,
};
use bol_render::atlas::tile_index_for_block;
use bol_render::renderer::PlacedSubChunk;
use bol_world::subchunk::{PaletteEntry, PalettedStorage};
use bol_world::{SUBCHUNK_VOLUME, yzx_index};

const BLOCK_BEDROCK: u16 = 1;
const BLOCK_STONE: u16 = 2;
const BLOCK_DIRT: u16 = 3;
const BLOCK_GRASS: u16 = 4;
const BLOCK_OAK_PLANKS: u16 = 5;
const BLOCK_SAND: u16 = 6;
const BLOCK_OAK_LEAVES: u16 = 7;
const BLOCK_WATER: u16 = 8;
const PALETTE_LEN: u16 = 9;

const BLOCK_COUNT: usize = 16;

/// Side length of one subchunk in blocks (`16`), matching the mesher's local
/// `0..=16` coordinate range and [`bol_render::renderer::PlacedSubChunk`].
pub const SUBCHUNK_SIZE: f32 = 16.0;

/// World-space origin of the center subchunk of [`build_demo_scene`]: the
/// chunk containing the client's initial camera position `(8, 13.5, 24)`.
pub const DEMO_GRID_CENTER_ORIGIN: [f32; 3] = [0.0, 0.0, SUBCHUNK_SIZE];

/// Horizontal grid radius of [`build_demo_scene`] in subchunks (`1` => `3x3`).
pub const DEMO_GRID_RADIUS: i32 = 1;

/// Builds the deterministic `16x16x16` demo subchunk.
///
/// Layout: bedrock floor at `y = 0`, stone at `y = 1..=3`, dirt at `y = 4`,
/// grass at `y = 5` (with a `4x4` sand patch in the `+X/+Z` corner), a `2x2x5`
/// oak-plank pillar at `x/z = 6..=7`, `y = 6..=10`, an alpha-cutout oak-leaf
/// canopy at `x/z = 5..=8`, `y = 11..=13`, and a translucent `4x4` water pond
/// at `x/z = 2..=5`, `y = 6`. Runtime palette IDs are `0 = air`, then the
/// block constants above in declaration order.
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

    // Alpha-cutout leaf canopy on top of the pillar.
    for y in 11..=13 {
        for x in 5..=8 {
            for z in 5..=8 {
                set(x, y, z, BLOCK_OAK_LEAVES);
            }
        }
    }

    // Translucent water pond resting on the grass surface.
    for x in 2..=5 {
        for z in 2..=5 {
            set(x, 6, z, BLOCK_WATER);
        }
    }

    let palette = (0..PALETTE_LEN)
        .map(|id| PaletteEntry::Runtime(i32::from(id)))
        .collect();
    PalettedStorage {
        is_runtime: true,
        // 9 palette entries need 4 bits (`VALID_BPB` includes 4).
        bits_per_block: 4,
        palette,
        indices,
    }
}

/// Resolves a demo palette entry to its render descriptor.
///
/// Known runtime IDs map to their material layer and are textured with
/// [`bol_render::atlas::tile_index_for_block`]: terrain is
/// [`BlockRenderLayer::Opaque`], oak leaves are [`BlockRenderLayer::Cutout`],
/// and water is [`BlockRenderLayer::Translucent`]. Air, unknown runtime IDs,
/// and persistent (NBT) entries are treated as [`BlockRenderInfo::AIR`].
#[must_use]
pub fn resolve_block(entry: &PaletteEntry) -> BlockRenderInfo {
    let (block_id, layer) = match entry {
        PaletteEntry::Runtime(id) => match u16::try_from(*id) {
            Ok(BLOCK_BEDROCK) => ("minecraft:bedrock", BlockRenderLayer::Opaque),
            Ok(BLOCK_STONE) => ("minecraft:stone", BlockRenderLayer::Opaque),
            Ok(BLOCK_DIRT) => ("minecraft:dirt", BlockRenderLayer::Opaque),
            Ok(BLOCK_GRASS) => ("minecraft:grass_block", BlockRenderLayer::Opaque),
            Ok(BLOCK_OAK_PLANKS) => ("minecraft:oak_planks", BlockRenderLayer::Opaque),
            Ok(BLOCK_SAND) => ("minecraft:sand", BlockRenderLayer::Opaque),
            Ok(BLOCK_OAK_LEAVES) => ("minecraft:oak_leaves", BlockRenderLayer::Cutout),
            Ok(BLOCK_WATER) => ("minecraft:water", BlockRenderLayer::Translucent),
            _ => return BlockRenderInfo::AIR,
        },
        PaletteEntry::Persistent(_) => return BlockRenderInfo::AIR,
    };
    BlockRenderInfo {
        layer,
        texture_layer: tile_index_for_block(block_id),
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
    }
}

/// Builds the demo subchunk and returns its per-material-pass meshes
/// (opaque terrain, cutout leaf canopy, translucent water pond), ready for
/// [`bol_render::renderer::Renderer::upload_subchunk_mesh`].
///
/// Neighbors are left empty (`SubChunkNeighbors::default()`), so outer faces
/// of the subchunk are emitted.
#[must_use]
pub fn build_demo_mesh() -> SubChunkMesh {
    let storage = build_demo_storage();
    mesh_subchunk(&storage, SubChunkNeighbors::default(), resolve_block)
}

/// Builds the `3x1x3` horizontal grid of demo subchunk storages used to mesh
/// [`build_demo_scene`], indexed `[iz][ix]` in ascending world Z/X (`-1, 0,
/// +1` grid steps around [`DEMO_GRID_CENTER_ORIGIN`]).
fn build_demo_grid_storages() -> Vec<Vec<PalettedStorage>> {
    let side = (DEMO_GRID_RADIUS * 2 + 1) as usize;
    vec![vec![build_demo_storage(); side]; side]
}

/// Builds the world-placed demo scene: a `3x1x3` horizontal grid of the
/// clean-room demo subchunk, spaced `16` blocks apart, centered on
/// [`DEMO_GRID_CENTER_ORIGIN`] (the subchunk containing the client's initial
/// camera position).
///
/// The nine origins are `x = -16, 0, 16` and `z = 0, 16, 32` with `y = 0`, so
/// the grid spans `48` blocks along X and Z and includes the original
/// world-origin subchunk at `(0, 0, 0)`. The three subchunks at `z = 32..48`
/// lie behind the initial camera and are expected to be view-frustum culled.
///
/// Each grid cell is meshed with [`mesh_subchunk`] and its real horizontal
/// [`SubChunkNeighbors`] (`west`/`east`/`north`/`south` when the adjacent cell
/// exists in the `3x1x3` grid; no vertical neighbors because the grid is one
/// subchunk tall). Because the demo terrain is solid across every horizontal
/// boundary, this culls the hidden boundary faces between adjacent subchunks
/// while keeping outer perimeter faces. Each entry is ready for
/// [`bol_render::renderer::Renderer::upload_subchunk_meshes_placed`].
#[must_use]
pub fn build_demo_scene() -> Vec<PlacedSubChunk> {
    let side = (DEMO_GRID_RADIUS * 2 + 1) as usize;
    let grid = build_demo_grid_storages();
    let mut scene = Vec::with_capacity(side * side);
    for (iz, dz) in (-DEMO_GRID_RADIUS..=DEMO_GRID_RADIUS).enumerate() {
        for (ix, dx) in (-DEMO_GRID_RADIUS..=DEMO_GRID_RADIUS).enumerate() {
            let center = &grid[iz][ix];
            let neighbors = SubChunkNeighbors {
                north: iz.checked_sub(1).map(|north| &grid[north][ix]),
                south: grid.get(iz + 1).map(|row| &row[ix]),
                west: ix.checked_sub(1).map(|west| &grid[iz][west]),
                east: grid[iz].get(ix + 1),
                ..SubChunkNeighbors::default()
            };
            let mesh = mesh_subchunk(center, neighbors, resolve_block);
            let origin = [
                DEMO_GRID_CENTER_ORIGIN[0] + dx as f32 * SUBCHUNK_SIZE,
                DEMO_GRID_CENTER_ORIGIN[1],
                DEMO_GRID_CENTER_ORIGIN[2] + dz as f32 * SUBCHUNK_SIZE,
            ];
            scene.push(PlacedSubChunk { origin, mesh });
        }
    }
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_mesh::vertex::{FLAG_CUTOUT, FLAG_TRANSLUCENT};
    use bol_render::atlas::{
        MISSING_TILE_INDEX, TILE_BEDROCK, TILE_DIRT, TILE_GRASS_BLOCK, TILE_OAK_LEAVES,
        TILE_OAK_PLANKS, TILE_SAND, TILE_STONE, TILE_WATER,
    };

    const BLOCK_AIR: u16 = 0;

    fn count_block(storage: &PalettedStorage, block: u16) -> usize {
        storage.indices.iter().filter(|&&i| i == block).count()
    }

    #[test]
    fn demo_storage_matches_layout_and_palette() {
        let storage = build_demo_storage();
        assert!(storage.is_runtime);
        assert_eq!(storage.bits_per_block, 4);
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
        assert_eq!(count_block(&storage, BLOCK_OAK_LEAVES), 4 * 4 * 3);
        assert_eq!(count_block(&storage, BLOCK_WATER), 4 * 4);
        let terrain = count_block(&storage, BLOCK_BEDROCK)
            + count_block(&storage, BLOCK_STONE)
            + count_block(&storage, BLOCK_DIRT)
            + count_block(&storage, BLOCK_SAND)
            + count_block(&storage, BLOCK_GRASS)
            + count_block(&storage, BLOCK_OAK_PLANKS);
        assert_eq!(
            count_block(&storage, BLOCK_AIR),
            SUBCHUNK_VOLUME - terrain - 4 * 4 * 3 - 4 * 4
        );
    }

    #[test]
    fn demo_mesh_is_well_formed_and_separated_by_material_pass() {
        let mesh = build_demo_mesh();
        for (name, buffer) in [
            ("opaque", &mesh.opaque),
            ("cutout", &mesh.cutout),
            ("translucent", &mesh.translucent),
        ] {
            assert!(
                !buffer.vertices.is_empty() && !buffer.indices.is_empty(),
                "{name} bucket must not be empty"
            );
            assert_eq!(
                buffer.vertices.len() % 4,
                0,
                "{name}: quads are 4 packed vertices"
            );
            assert_eq!(buffer.indices.len() % 6, 0, "{name}: quads are 2 triangles");
            assert!(
                buffer
                    .indices
                    .iter()
                    .all(|&index| (index as usize) < buffer.vertices.len()),
                "{name}: indices in range"
            );
            for vertex in &buffer.vertices {
                let [x, y, z] = vertex.pos();
                assert!(
                    x <= 16 && y <= 16 && z <= 16,
                    "{name}: packed local coords in 0..=16"
                );
            }
        }
        assert!(mesh.opaque.indices.len() >= 6 * 100);

        let mut layers = std::collections::BTreeSet::new();
        for vertex in mesh
            .opaque
            .vertices
            .iter()
            .chain(mesh.cutout.vertices.iter())
            .chain(mesh.translucent.vertices.iter())
        {
            layers.insert(vertex.texture_layer());
        }
        for expected in [
            TILE_BEDROCK,
            TILE_STONE,
            TILE_DIRT,
            TILE_GRASS_BLOCK,
            TILE_OAK_PLANKS,
            TILE_SAND,
            TILE_OAK_LEAVES,
            TILE_WATER,
        ] {
            assert!(layers.contains(&expected), "missing tile layer {expected}");
        }
        assert!(!layers.contains(&MISSING_TILE_INDEX));

        // Material-specific flags and tile layers stay in their buckets.
        for vertex in &mesh.cutout.vertices {
            assert_eq!(vertex.texture_layer(), TILE_OAK_LEAVES);
            assert_ne!(((vertex.word1 >> 16) as u16) & FLAG_CUTOUT, 0);
        }
        for vertex in &mesh.translucent.vertices {
            assert_eq!(vertex.texture_layer(), TILE_WATER);
            assert_ne!(((vertex.word1 >> 16) as u16) & FLAG_TRANSLUCENT, 0);
        }
        for vertex in &mesh.opaque.vertices {
            let flags = (vertex.word1 >> 16) as u16;
            assert_eq!(flags & (FLAG_CUTOUT | FLAG_TRANSLUCENT), 0);
        }
    }

    #[test]
    fn demo_mesh_is_deterministic() {
        assert_eq!(build_demo_mesh(), build_demo_mesh());
    }

    #[test]
    fn demo_scene_is_3x1x3_grid_of_placed_subchunks() {
        let scene = build_demo_scene();
        let side = (DEMO_GRID_RADIUS * 2 + 1) as usize;
        assert_eq!(side, 3);
        assert_eq!(scene.len(), side * side);

        let mut origins: Vec<[f32; 3]> = scene.iter().map(|entry| entry.origin).collect();
        origins.sort_by(|a, b| a.partial_cmp(b).expect("finite origins"));
        origins.dedup();
        assert_eq!(
            origins.len(),
            scene.len(),
            "every subchunk has a unique origin"
        );
        assert_eq!(
            origins,
            vec![
                [-16.0, 0.0, 0.0],
                [-16.0, 0.0, 16.0],
                [-16.0, 0.0, 32.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 16.0],
                [0.0, 0.0, 32.0],
                [16.0, 0.0, 0.0],
                [16.0, 0.0, 16.0],
                [16.0, 0.0, 32.0],
            ]
        );
        assert!(
            scene
                .iter()
                .any(|entry| entry.origin == DEMO_GRID_CENTER_ORIGIN)
        );
        assert!(scene.iter().any(|entry| entry.origin == [0.0, 0.0, 0.0]));
        for entry in &scene {
            assert!(!entry.mesh.opaque.vertices.is_empty());
            assert!(!entry.mesh.cutout.vertices.is_empty());
            assert!(!entry.mesh.translucent.vertices.is_empty());
        }
        // 9 subchunks x 3 non-empty material buckets = 27 GPU bucket meshes.
        let buckets: usize = scene
            .iter()
            .map(|entry| {
                [
                    &entry.mesh.opaque,
                    &entry.mesh.cutout,
                    &entry.mesh.translucent,
                ]
                .into_iter()
                .filter(|buffer| !buffer.indices.is_empty())
                .count()
            })
            .sum();
        assert_eq!(buckets, 27);
    }

    fn quad_count_by_bucket(mesh: &SubChunkMesh) -> (usize, usize, usize) {
        let quads = |buffer: &bol_mesh::mesher::MeshBuffer| buffer.indices.len() / 6;
        (
            quads(&mesh.opaque),
            quads(&mesh.cutout),
            quads(&mesh.translucent),
        )
    }

    #[test]
    fn demo_scene_culls_cross_subchunk_boundary_faces() {
        // Current demo terrain is opaque across all four vertical boundaries
        // at y = 0..=5 (6 layers x 16 columns = 96 faces per shared side).
        // The water pond and leaf canopy never touch a horizontal boundary, so
        // only the opaque bucket shrinks; cutout/translucent stay unchanged.
        const FACES_PER_SIDE: usize = 6 * 16;
        let isolated = build_demo_mesh();
        let (opaque_iso, cutout_iso, translucent_iso) = quad_count_by_bucket(&isolated);
        assert!(opaque_iso > 0 && cutout_iso > 0 && translucent_iso > 0);

        let scene = build_demo_scene();
        assert_eq!(scene.len(), 9);
        let mut total_scene_quads = 0usize;
        let mut total_removed = 0usize;
        for entry in &scene {
            // Number of horizontal neighbors present in the 3x1x3 grid:
            // corners have 2, edge centers 3, the center cell 4.
            let has_neighbor_x = |x: f32| x == 0.0;
            let has_neighbor_z = |z: f32| z != 0.0 && z != 32.0;
            let horizontal_neighbors = 2
                + usize::from(has_neighbor_x(entry.origin[0]))
                + usize::from(has_neighbor_z(entry.origin[2]));
            let (opaque, cutout, translucent) = quad_count_by_bucket(&entry.mesh);
            let expected_removed = horizontal_neighbors * FACES_PER_SIDE;
            assert_eq!(opaque, opaque_iso - expected_removed);
            assert_eq!(cutout, cutout_iso);
            assert_eq!(translucent, translucent_iso);
            total_removed += expected_removed;
            total_scene_quads += opaque + cutout + translucent;
        }
        // 4 corners x 2 sides + 4 edges x 3 sides + 1 center x 4 sides = 24
        // culled boundary sides x 96 faces = 2304 removed quads.
        assert_eq!(total_removed, 24 * FACES_PER_SIDE);
        assert_eq!(total_scene_quads, 9 * isolated.quad_count() - total_removed);
        assert_eq!(total_scene_quads, 9 * isolated.quad_count() - 2304);
    }

    #[test]
    fn demo_scene_is_deterministic() {
        assert_eq!(build_demo_scene(), build_demo_scene());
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
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_OAK_LEAVES))),
            BlockRenderInfo {
                layer: BlockRenderLayer::Cutout,
                texture_layer: TILE_OAK_LEAVES,
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
            }
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_WATER))),
            BlockRenderInfo {
                layer: BlockRenderLayer::Translucent,
                texture_layer: TILE_WATER,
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
