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
//! exercised. [`build_demo_scene`] places that clean-room content in a
//! `3x1x3` world grid at `16`-block spacing for world-space rendering and
//! view-frustum culling, meshing every grid cell **neighbor-aware**
//! (`IMPL-019`): each cell receives real references to its horizontal
//! neighbor storages, so opaque faces shared between two adjacent subchunks
//! are culled instead of drawn and edge AO uses real neighbor data, while
//! exterior world-edge faces stay visible. `grass_block` uses per-face atlas
//! tiles (`IMPL-022`): grass top on `Up`, dirt on `Down`, and the grass side
//! tile on the four horizontal faces. No proprietary assets or hand-authored
//! quads are involved.

use bol_mesh::mesher::{
    BlockRenderInfo, BlockRenderLayer, FaceTintOverrides, FaceTintSpec, SubChunkMesh,
    SubChunkNeighbors, mesh_subchunk,
};
use bol_render::atlas::{TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, tile_index_for_block};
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
/// and water is [`BlockRenderLayer::Translucent`]. `minecraft:grass_block`
/// uses per-face tiles (`IMPL-022`): [`TILE_GRASS_BLOCK`] on `Up`,
/// [`TILE_DIRT`] on `Down`, and [`TILE_GRASS_SIDE`] on `North`, `South`,
/// `West`, and `East`. All other blocks use one tile on every face. Air,
/// unknown runtime IDs, and persistent (NBT) entries are treated as
/// [`BlockRenderInfo::AIR`].
/// Clean-room biome tint palette (`IMPL-037`). Packs cannot express tints in
/// `terrain_texture.json`, so these are documented clean-room choices (real
/// biome-driven tinting needs bol-world biome data); the shader multiplies
/// them into the sampled tile color via the existing per-vertex tint path.
pub const GRASS_TINT_RGB: [u8; 3] = [124, 189, 107];

/// Clean-room leaves biome tint (`IMPL-037`).
pub const LEAVES_TINT_RGB: [u8; 3] = [96, 160, 84];

/// Clean-room water biome tint (`IMPL-037`); matches the bol-mesh test water
/// color.
pub const WATER_TINT_RGB: [u8; 3] = [44, 110, 200];

/// Resolves a demo palette entry to its render descriptor.
///
/// `IMPL-037`: grass blocks tint only their top face (see the per-face
/// override below) while leaves and water tint every face.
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
    let face_texture_layers = if block_id == "minecraft:grass_block" {
        // Indexed by Face as usize: Down, Up, North, South, West, East.
        [
            TILE_DIRT,
            TILE_GRASS_BLOCK,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
        ]
    } else {
        [tile_index_for_block(block_id); 6]
    };
    // `IMPL-037` biome tints: only the grass TOP face carries the tint (the
    // side band and dirt tiles are pre-colored); leaves and water tint every
    // face through the block-level tint path.
    let (tint_rgb, tinted) = match block_id {
        "minecraft:oak_leaves" => (LEAVES_TINT_RGB, true),
        "minecraft:water" => (WATER_TINT_RGB, true),
        _ => ([255, 255, 255], false),
    };
    let face_tint_overrides = if block_id == "minecraft:grass_block" {
        FaceTintOverrides {
            top: Some(FaceTintSpec {
                tint_rgb: GRASS_TINT_RGB,
                tinted: true,
            }),
            bottom: None,
            sides: None,
        }
    } else {
        FaceTintOverrides::default()
    };
    BlockRenderInfo {
        layer,
        face_texture_layers,
        tint_rgb,
        tinted,
        emissive_light: 0,
        face_tint_overrides,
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

/// Builds the world-placed demo scene: a `3x1x3` horizontal grid of the
/// clean-room demo content, spaced `16` blocks apart, centered on
/// [`DEMO_GRID_CENTER_ORIGIN`] (the subchunk containing the client's initial
/// camera position).
///
/// The nine origins are `x = -16, 0, 16` and `z = 0, 16, 32` with `y = 0`, so
/// the grid spans `48` blocks along X and Z and includes the original
/// world-origin subchunk at `(0, 0, 0)`. The three subchunks at `z = 32..48`
/// lie behind the initial camera and are expected to be view-frustum culled.
///
/// Unlike [`build_demo_mesh`], every grid cell is meshed **neighbor-aware**
/// (`IMPL-019`): its [`SubChunkNeighbors`] reference the adjacent grid
/// storages on the four horizontal sides (`up`/`down` stay empty because the
/// grid is one chunk tall), so opaque faces shared between two adjacent
/// subchunks are culled instead of drawn and boundary AO uses real neighbor
/// data. Cells at the world edge keep their exterior faces (no neighbor).
/// Cutout/translucent faces are never culled this way (the mesher only culls
/// opaque-against-opaque), so every cell keeps all three material buckets.
/// Each entry carries its own deterministic mesh at its world-space origin,
/// ready for
/// [`bol_render::renderer::Renderer::upload_subchunk_meshes_placed`].
#[must_use]
pub fn build_demo_scene() -> Vec<PlacedSubChunk> {
    let side = (DEMO_GRID_RADIUS * 2 + 1) as usize;
    // One deterministic storage per grid cell (identical demo content, built
    // independently so every cell owns its data and borrows stay trivial).
    let storages: Vec<Vec<PalettedStorage>> = (0..side)
        .map(|_| (0..side).map(|_| build_demo_storage()).collect())
        .collect();
    let mut scene = Vec::new();
    for dz in -DEMO_GRID_RADIUS..=DEMO_GRID_RADIUS {
        for dx in -DEMO_GRID_RADIUS..=DEMO_GRID_RADIUS {
            let gx = (dx + DEMO_GRID_RADIUS) as usize;
            let gz = (dz + DEMO_GRID_RADIUS) as usize;
            let neighbors = SubChunkNeighbors {
                west: (dx > -DEMO_GRID_RADIUS).then(|| &storages[gz][gx - 1]),
                east: (dx < DEMO_GRID_RADIUS).then(|| &storages[gz][gx + 1]),
                north: (dz > -DEMO_GRID_RADIUS).then(|| &storages[gz - 1][gx]),
                south: (dz < DEMO_GRID_RADIUS).then(|| &storages[gz + 1][gx]),
                ..SubChunkNeighbors::default()
            };
            let mesh = mesh_subchunk(&storages[gz][gx], neighbors, resolve_block);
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
    use bol_mesh::vertex::{FLAG_CUTOUT, FLAG_TRANSLUCENT, Face};
    use bol_render::atlas::{
        MISSING_TILE_INDEX, TILE_BEDROCK, TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE,
        TILE_OAK_LEAVES, TILE_OAK_PLANKS, TILE_SAND, TILE_STONE, TILE_WATER,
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
            TILE_GRASS_SIDE,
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
    fn grass_block_meshes_with_top_side_and_bottom_tiles() {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(4, 4, 4)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 4,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(i32::from(BLOCK_GRASS)),
            ],
            indices,
        };
        // Palette only holds air + grass; resolve_block keys off the runtime id.
        let mesh = mesh_subchunk(&storage, SubChunkNeighbors::default(), resolve_block);
        assert_eq!(mesh.quad_count(), 6);
        assert_eq!(mesh.opaque.vertices.len(), 24);
        for face in Face::ALL {
            let expected = match face {
                Face::Down => TILE_DIRT,
                Face::Up => TILE_GRASS_BLOCK,
                Face::North | Face::South | Face::West | Face::East => TILE_GRASS_SIDE,
            };
            let layers: Vec<u16> = mesh
                .opaque
                .vertices
                .iter()
                .filter(|v| v.face() == face)
                .map(|v| v.texture_layer())
                .collect();
            assert_eq!(layers, vec![expected; 4], "face {face:?}");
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

    #[test]
    fn demo_scene_is_neighbor_aware() {
        let scene = build_demo_scene();
        let naive = build_demo_mesh();

        // Neighbor-aware meshing must remove shared opaque boundary faces
        // that the naive per-chunk mesh draws nine times over.
        let naive_opaque_indices = naive.opaque.indices.len() * scene.len();
        let aware_opaque_indices: usize = scene
            .iter()
            .map(|entry| entry.mesh.opaque.indices.len())
            .sum();
        assert!(
            aware_opaque_indices < naive_opaque_indices,
            "cross-subchunk face culling must reduce opaque geometry"
        );

        // The center cell (all four horizontal neighbors) culls the most; a
        // corner cell (two neighbors) keeps more boundary faces.
        let center = scene
            .iter()
            .find(|entry| entry.origin == DEMO_GRID_CENTER_ORIGIN)
            .expect("center cell exists");
        let corner = scene
            .iter()
            .find(|entry| entry.origin == [-16.0, 0.0, 0.0])
            .expect("corner cell exists");
        assert!(
            center.mesh.opaque.indices.len() < naive.opaque.indices.len(),
            "center cell must cull against all four neighbors"
        );
        assert!(
            corner.mesh.opaque.indices.len() > center.mesh.opaque.indices.len(),
            "corner cell (2 neighbors) keeps more boundary faces than center (4)"
        );

        // Cutout/translucent faces are never culled across boundaries (only
        // opaque-against-opaque), so every cell keeps leaves and water.
        for entry in &scene {
            assert!(!entry.mesh.cutout.indices.is_empty());
            assert!(!entry.mesh.translucent.indices.is_empty());
        }

        // The scene is deterministic.
        let again = build_demo_scene();
        for (a, b) in scene.iter().zip(&again) {
            assert_eq!(a.origin, b.origin);
            assert_eq!(a.mesh, b.mesh);
        }
    }

    #[test]
    fn resolver_maps_known_ids_and_falls_back_to_air() {
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_STONE))),
            BlockRenderInfo::uniform(
                BlockRenderLayer::Opaque,
                TILE_STONE,
                [255, 255, 255],
                false,
                0
            )
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_OAK_LEAVES))),
            BlockRenderInfo::uniform(
                BlockRenderLayer::Cutout,
                TILE_OAK_LEAVES,
                LEAVES_TINT_RGB,
                true,
                0
            )
        );
        assert_eq!(
            resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_WATER))),
            BlockRenderInfo::uniform(
                BlockRenderLayer::Translucent,
                TILE_WATER,
                WATER_TINT_RGB,
                true,
                0
            )
        );
        let grass = resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_GRASS)));
        assert_eq!(
            grass,
            BlockRenderInfo {
                layer: BlockRenderLayer::Opaque,
                face_texture_layers: [
                    TILE_DIRT,
                    TILE_GRASS_BLOCK,
                    TILE_GRASS_SIDE,
                    TILE_GRASS_SIDE,
                    TILE_GRASS_SIDE,
                    TILE_GRASS_SIDE,
                ],
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
                face_tint_overrides: FaceTintOverrides {
                    top: Some(FaceTintSpec {
                        tint_rgb: GRASS_TINT_RGB,
                        tinted: true,
                    }),
                    bottom: None,
                    sides: None,
                },
            }
        );
        assert_eq!(grass.texture_layer_for_face(Face::Down), TILE_DIRT);
        assert_eq!(grass.texture_layer_for_face(Face::Up), TILE_GRASS_BLOCK);
        for face in [Face::North, Face::South, Face::West, Face::East] {
            assert_eq!(grass.texture_layer_for_face(face), TILE_GRASS_SIDE);
        }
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

    #[test]
    fn resolver_applies_biome_tints_per_face() {
        // `IMPL-037`: the grass block's top face carries the clean-room green
        // tint while the pre-colored side band and dirt faces stay untinted;
        // leaves and water tint every face at block level.
        let grass = resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_GRASS)));
        let top = grass.tint_for_face(Face::Up);
        assert_eq!(top.tint_rgb, GRASS_TINT_RGB);
        assert!(top.tinted);
        for face in [Face::Down, Face::North, Face::South, Face::West, Face::East] {
            let tint = grass.tint_for_face(face);
            assert_eq!(tint.tint_rgb, [255, 255, 255]);
            assert!(!tint.tinted);
        }
        let leaves = resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_OAK_LEAVES)));
        assert_eq!(leaves.tint_for_face(Face::Up).tint_rgb, LEAVES_TINT_RGB);
        assert!(leaves.tinted);
        let water = resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_WATER)));
        assert_eq!(water.tint_for_face(Face::North).tint_rgb, WATER_TINT_RGB);
        assert!(water.tinted);
        let stone = resolve_block(&PaletteEntry::Runtime(i32::from(BLOCK_STONE)));
        assert!(!stone.tint_for_face(Face::Up).tinted);
    }
}
