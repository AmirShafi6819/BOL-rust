//! Pure CPU subchunk mesher with neighbor culling, AO diagonal flip, and
//! separate opaque/cutout/translucent geometry buffers.

use crate::vertex::{
    FLAG_CUTOUT, FLAG_TINTED, FLAG_TRANSLUCENT, Face, PackedChunkVertex, compute_vertex_ao,
};
use bol_world::subchunk::{PaletteEntry, PalettedStorage};

/// Render pass bucket for a block state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockRenderLayer {
    /// Non-rendered block (air, invisible barriers).
    Air,
    /// Fully opaque solid cube (culls adjacent faces).
    Opaque,
    /// Alpha-tested cutout (leaves, grass, flowers).
    Cutout,
    /// Translucent (water, stained glass, ice).
    Translucent,
}

/// Visual properties resolved for one palette entry during meshing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRenderInfo {
    /// Render pass bucket.
    pub layer: BlockRenderLayer,
    /// Per-face texture array / atlas tile index, indexed by `Face as usize`
    /// (`Down`, `Up`, `North`, `South`, `West`, `East`). Most blocks use the
    /// same tile on every face; per-face blocks such as `grass_block` use
    /// distinct top/side/bottom tiles (`IMPL-022`).
    pub face_texture_layers: [u16; 6],
    /// Biome RGB tint (use `[255, 255, 255]` when untinted).
    pub tint_rgb: [u8; 3],
    /// Whether biome tint applies (master switch for [`Self::tint_face_mask`]).
    pub tinted: bool,
    /// Local emitted block light (`0..=15`).
    pub emissive_light: u8,
    /// Bitmask of faces that receive [`Self::tint_rgb`] when [`Self::tinted`]
    /// is true; bit `1 << (Face as u8)`. Use [`Self::ALL_FACES_TINT_MASK`] to
    /// tint every face, or e.g. `1 << Face::Up as u8` to tint only the top
    /// face (grass block). Untinted faces emit white tint RGB and no
    /// `FLAG_TINTED` vertex flag.
    pub tint_face_mask: u8,
}

impl BlockRenderInfo {
    /// Bitmask selecting all six faces for [`Self::tint_face_mask`].
    pub const ALL_FACES_TINT_MASK: u8 = 0b0011_1111;

    /// Convenience descriptor for air.
    pub const AIR: Self = Self {
        layer: BlockRenderLayer::Air,
        face_texture_layers: [0; 6],
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
        tint_face_mask: Self::ALL_FACES_TINT_MASK,
    };

    /// Creates a descriptor that uses `texture_layer` on all six faces.
    #[must_use]
    pub const fn uniform(
        layer: BlockRenderLayer,
        texture_layer: u16,
        tint_rgb: [u8; 3],
        tinted: bool,
        emissive_light: u8,
    ) -> Self {
        Self {
            layer,
            face_texture_layers: [texture_layer; 6],
            tint_rgb,
            tinted,
            emissive_light,
            tint_face_mask: Self::ALL_FACES_TINT_MASK,
        }
    }

    /// Returns the atlas tile index for `face`.
    #[must_use]
    pub const fn texture_layer_for_face(&self, face: Face) -> u16 {
        self.face_texture_layers[face as usize]
    }
}

/// Optional adjacent subchunk storage references for cross-boundary culling/AO.
#[derive(Debug, Clone, Copy, Default)]
pub struct SubChunkNeighbors<'a> {
    /// Neighbor at `-Y`.
    pub down: Option<&'a PalettedStorage>,
    /// Neighbor at `+Y`.
    pub up: Option<&'a PalettedStorage>,
    /// Neighbor at `-Z`.
    pub north: Option<&'a PalettedStorage>,
    /// Neighbor at `+Z`.
    pub south: Option<&'a PalettedStorage>,
    /// Neighbor at `-X`.
    pub west: Option<&'a PalettedStorage>,
    /// Neighbor at `+X`.
    pub east: Option<&'a PalettedStorage>,
}

/// Geometry bucket for one render pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeshBuffer {
    /// Packed 12-byte vertices.
    pub vertices: Vec<PackedChunkVertex>,
    /// Triangle indices (`6` per quad, diagonal flipped to avoid AO artifacts).
    pub indices: Vec<u32>,
}

/// Generated meshes for one `16x16x16` subchunk separated by render pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubChunkMesh {
    /// Opaque terrain buffer.
    pub opaque: MeshBuffer,
    /// Alpha-cutout terrain buffer.
    pub cutout: MeshBuffer,
    /// Translucent terrain/water buffer.
    pub translucent: MeshBuffer,
}

impl SubChunkMesh {
    /// Returns total emitted quad count across all passes.
    #[must_use]
    pub fn quad_count(&self) -> usize {
        (self.opaque.indices.len() + self.cutout.indices.len() + self.translucent.indices.len()) / 6
    }
}

fn sample_entry<'a>(
    center: &'a PalettedStorage,
    neighbors: SubChunkNeighbors<'a>,
    x: i32,
    y: i32,
    z: i32,
) -> Option<&'a PaletteEntry> {
    if (0..16).contains(&x) && (0..16).contains(&y) && (0..16).contains(&z) {
        return center.get(x as usize, y as usize, z as usize);
    }
    // Cross-boundary lookup only along single cardinal axes for neighbors.
    if y < 0 && (0..16).contains(&x) && (0..16).contains(&z) {
        return neighbors.down?.get(x as usize, 15, z as usize);
    }
    if y >= 16 && (0..16).contains(&x) && (0..16).contains(&z) {
        return neighbors.up?.get(x as usize, 0, z as usize);
    }
    if z < 0 && (0..16).contains(&x) && (0..16).contains(&y) {
        return neighbors.north?.get(x as usize, y as usize, 15);
    }
    if z >= 16 && (0..16).contains(&x) && (0..16).contains(&y) {
        return neighbors.south?.get(x as usize, y as usize, 0);
    }
    if x < 0 && (0..16).contains(&y) && (0..16).contains(&z) {
        return neighbors.west?.get(15, y as usize, z as usize);
    }
    if x >= 16 && (0..16).contains(&y) && (0..16).contains(&z) {
        return neighbors.east?.get(0, y as usize, z as usize);
    }
    None
}

struct FaceCorners {
    corners: [[u8; 3]; 4],
    us: [[i32; 3]; 4],
    vs: [[i32; 3]; 4],
}

/// Quad corner offsets `(dx, dy, dz)` and AO sample axis vectors `(u, v)` per face.
fn face_corners(face: Face) -> FaceCorners {
    let (corners, us, vs) = match face {
        Face::Up => (
            [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]],
            [[-1, 0, 0], [-1, 0, 0], [1, 0, 0], [1, 0, 0]],
            [[0, 0, -1], [0, 0, 1], [0, 0, 1], [0, 0, -1]],
        ),
        Face::Down => (
            [[0, 0, 1], [0, 0, 0], [1, 0, 0], [1, 0, 1]],
            [[-1, 0, 0], [-1, 0, 0], [1, 0, 0], [1, 0, 0]],
            [[0, 0, 1], [0, 0, -1], [0, 0, -1], [0, 0, 1]],
        ),
        Face::North => (
            [[1, 0, 0], [0, 0, 0], [0, 1, 0], [1, 1, 0]],
            [[1, 0, 0], [-1, 0, 0], [-1, 0, 0], [1, 0, 0]],
            [[0, -1, 0], [0, -1, 0], [0, 1, 0], [0, 1, 0]],
        ),
        Face::South => (
            [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
            [[-1, 0, 0], [1, 0, 0], [1, 0, 0], [-1, 0, 0]],
            [[0, -1, 0], [0, -1, 0], [0, 1, 0], [0, 1, 0]],
        ),
        Face::West => (
            [[0, 0, 0], [0, 0, 1], [0, 1, 1], [0, 1, 0]],
            [[0, 0, -1], [0, 0, 1], [0, 0, 1], [0, 0, -1]],
            [[0, -1, 0], [0, -1, 0], [0, 1, 0], [0, 1, 0]],
        ),
        Face::East => (
            [[1, 0, 1], [1, 0, 0], [1, 1, 0], [1, 1, 1]],
            [[0, 0, 1], [0, 0, -1], [0, 0, -1], [0, 0, 1]],
            [[0, -1, 0], [0, -1, 0], [0, 1, 0], [0, 1, 0]],
        ),
    };
    FaceCorners { corners, us, vs }
}

/// Meshes one `16x16x16` subchunk into packed opaque/cutout/translucent buffers.
pub fn mesh_subchunk(
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    mut resolve: impl FnMut(&PaletteEntry) -> BlockRenderInfo,
) -> SubChunkMesh {
    let mut mesh = SubChunkMesh::default();
    let palette_info: Vec<BlockRenderInfo> = storage.palette.iter().map(&mut resolve).collect();

    // Fast skip for all-air homogeneous subchunks.
    if storage.bits_per_block == 0
        && palette_info
            .first()
            .is_some_and(|i| i.layer == BlockRenderLayer::Air)
    {
        return mesh;
    }

    let is_opaque_at =
        |x: i32, y: i32, z: i32, r: &mut dyn FnMut(&PaletteEntry) -> BlockRenderInfo| {
            sample_entry(storage, neighbors, x, y, z)
                .is_some_and(|e| r(e).layer == BlockRenderLayer::Opaque)
        };

    for x in 0..16usize {
        for z in 0..16usize {
            for y in 0..16usize {
                let idx = bol_world::yzx_index(x, y, z);
                let Some(&pal_idx) = storage.indices.get(idx) else {
                    continue;
                };
                let Some(&info) = palette_info.get(usize::from(pal_idx)) else {
                    continue;
                };
                if info.layer == BlockRenderLayer::Air {
                    continue;
                }
                let mut flags = 0u16;
                if info.layer == BlockRenderLayer::Cutout {
                    flags |= FLAG_CUTOUT;
                } else if info.layer == BlockRenderLayer::Translucent {
                    flags |= FLAG_TRANSLUCENT;
                }

                for face in Face::ALL {
                    let off = face.offset();
                    let nx = x as i32 + off[0];
                    let ny = y as i32 + off[1];
                    let nz = z as i32 + off[2];
                    if let Some(n_entry) = sample_entry(storage, neighbors, nx, ny, nz) {
                        let n_info = resolve(n_entry);
                        // Cull internal opaque-to-opaque and same-material translucent
                        // faces. Translucency compares the touching face pair: this
                        // block's `face` tile against the neighbor's `face.opposite()`.
                        if n_info.layer == BlockRenderLayer::Opaque
                            || (info.layer == BlockRenderLayer::Translucent
                                && n_info.layer == BlockRenderLayer::Translucent
                                && n_info.texture_layer_for_face(face.opposite())
                                    == info.texture_layer_for_face(face))
                        {
                            continue;
                        }
                    }

                    let FaceCorners { corners, us, vs } = face_corners(face);
                    let mut aos = [3u8; 4];
                    for i in 0..4 {
                        let s1 =
                            is_opaque_at(nx + us[i][0], ny + us[i][1], nz + us[i][2], &mut resolve);
                        let s2 =
                            is_opaque_at(nx + vs[i][0], ny + vs[i][1], nz + vs[i][2], &mut resolve);
                        let cr = is_opaque_at(
                            nx + us[i][0] + vs[i][0],
                            ny + us[i][1] + vs[i][1],
                            nz + us[i][2] + vs[i][2],
                            &mut resolve,
                        );
                        aos[i] = compute_vertex_ao(s1, s2, cr);
                    }

                    let bucket = match info.layer {
                        BlockRenderLayer::Opaque => &mut mesh.opaque,
                        BlockRenderLayer::Cutout => &mut mesh.cutout,
                        BlockRenderLayer::Translucent => &mut mesh.translucent,
                        BlockRenderLayer::Air => unreachable!(),
                    };
                    let face_tinted =
                        info.tinted && (info.tint_face_mask & (1u8 << (face as u8))) != 0;
                    let mut face_flags = flags;
                    let face_tint_rgb = if face_tinted {
                        face_flags |= FLAG_TINTED;
                        info.tint_rgb
                    } else {
                        [255, 255, 255]
                    };
                    let base = bucket.vertices.len() as u32;
                    for i in 0..4 {
                        bucket.vertices.push(PackedChunkVertex::pack(
                            x as u8 + corners[i][0],
                            y as u8 + corners[i][1],
                            z as u8 + corners[i][2],
                            face,
                            aos[i],
                            i as u8,
                            info.emissive_light,
                            15,
                            info.texture_layer_for_face(face),
                            face_flags,
                            face_tint_rgb,
                        ));
                    }
                    // Flip diagonal when needed to eliminate AO interpolation anisotropy.
                    if aos[0] + aos[2] > aos[1] + aos[3] {
                        bucket.indices.extend_from_slice(&[
                            base,
                            base + 1,
                            base + 2,
                            base + 2,
                            base + 3,
                            base,
                        ]);
                    } else {
                        bucket.indices.extend_from_slice(&[
                            base + 1,
                            base + 2,
                            base + 3,
                            base + 3,
                            base,
                            base + 1,
                        ]);
                    }
                }
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_world::{SUBCHUNK_VOLUME, yzx_index};

    fn test_resolver(entry: &PaletteEntry) -> BlockRenderInfo {
        match entry {
            PaletteEntry::Runtime(0) => BlockRenderInfo::AIR,
            PaletteEntry::Runtime(1) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
            }
            PaletteEntry::Runtime(2) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Translucent, 2, [44, 110, 200], true, 0)
            }
            // Grass-like opaque block: dirt bottom (3), grass top (4), grass
            // side (11) on north/south/west/east.
            PaletteEntry::Runtime(3) => BlockRenderInfo {
                layer: BlockRenderLayer::Opaque,
                face_texture_layers: [3, 4, 11, 11, 11, 11],
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
                tint_face_mask: BlockRenderInfo::ALL_FACES_TINT_MASK,
            },
            _ => BlockRenderInfo::AIR,
        }
    }

    #[test]
    fn single_opaque_block_emits_6_quads_and_two_adjacent_cull_shared_face() {
        let mut idx1 = vec![0u16; SUBCHUNK_VOLUME];
        idx1[yzx_index(4, 4, 4)] = 1;
        let s1 = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: idx1,
        };
        assert_eq!(
            mesh_subchunk(&s1, SubChunkNeighbors::default(), test_resolver).quad_count(),
            6
        );

        let mut idx2 = vec![0u16; SUBCHUNK_VOLUME];
        idx2[yzx_index(4, 4, 4)] = 1;
        idx2[yzx_index(5, 4, 4)] = 1;
        let s2 = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: idx2,
        };
        // Two touching cubes: 12 - 2 shared culled faces = 10 quads.
        assert_eq!(
            mesh_subchunk(&s2, SubChunkNeighbors::default(), test_resolver).quad_count(),
            10
        );
    }

    #[test]
    fn adjacent_water_blocks_cull_internal_face() {
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(2, 2, 2)] = 1;
        idx[yzx_index(2, 2, 3)] = 1;
        let s = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(2)],
            indices: idx,
        };
        let mesh = mesh_subchunk(&s, SubChunkNeighbors::default(), test_resolver);
        assert_eq!(mesh.opaque.indices.len(), 0);
        assert_eq!(mesh.translucent.indices.len() / 6, 10);
    }

    #[test]
    fn cross_subchunk_neighbor_culls_boundary_face() {
        // One opaque block on the east chunk edge (x = 15): all 6 faces are
        // emitted when no neighbor storage is supplied.
        let edge = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: {
                let mut idx = vec![0u16; SUBCHUNK_VOLUME];
                idx[yzx_index(15, 4, 4)] = 1;
                idx
            },
        };
        assert_eq!(
            mesh_subchunk(&edge, SubChunkNeighbors::default(), test_resolver).quad_count(),
            6
        );

        // The +X neighbor's local x = 0 column maps to the east boundary: a
        // solid block there culls the block's east face (6 - 1 = 5 quads).
        let east = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: {
                let mut idx = vec![0u16; SUBCHUNK_VOLUME];
                idx[yzx_index(0, 4, 4)] = 1;
                idx
            },
        };
        let mesh = mesh_subchunk(
            &edge,
            SubChunkNeighbors {
                east: Some(&east),
                ..SubChunkNeighbors::default()
            },
            test_resolver,
        );
        assert_eq!(mesh.quad_count(), 5);

        // ...and an opaque block at a different y does not cull it.
        let east_misaligned = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: {
                let mut idx = vec![0u16; SUBCHUNK_VOLUME];
                idx[yzx_index(0, 8, 4)] = 1;
                idx
            },
        };
        let mesh = mesh_subchunk(
            &edge,
            SubChunkNeighbors {
                east: Some(&east_misaligned),
                ..SubChunkNeighbors::default()
            },
            test_resolver,
        );
        assert_eq!(mesh.quad_count(), 6);
    }
    #[test]
    fn per_face_layers_select_top_side_and_bottom_tiles() {
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(4, 4, 4)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(3)],
            indices: idx,
        };
        let mesh = mesh_subchunk(&storage, SubChunkNeighbors::default(), test_resolver);
        assert_eq!(mesh.quad_count(), 6);
        assert_eq!(mesh.opaque.vertices.len(), 24);
        for face in Face::ALL {
            let expected = match face {
                Face::Down => 3,
                Face::Up => 4,
                Face::North | Face::South | Face::West | Face::East => 11,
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
    fn per_face_tint_mask_controls_flags_and_tint_rgb() {
        // One grass-like block: only the top face carries the biome tint;
        // the sides and bottom emit white tint RGB with `FLAG_TINTED` clear.
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(4, 4, 4)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: idx,
        };
        let mesh = mesh_subchunk(
            &storage,
            SubChunkNeighbors::default(),
            |entry| match entry {
                PaletteEntry::Runtime(1) => BlockRenderInfo {
                    layer: BlockRenderLayer::Opaque,
                    face_texture_layers: [3, 4, 11, 11, 11, 11],
                    tint_rgb: [124, 189, 107],
                    tinted: true,
                    emissive_light: 0,
                    tint_face_mask: 1u8 << (Face::Up as u8),
                },
                _ => BlockRenderInfo::AIR,
            },
        );
        assert_eq!(mesh.quad_count(), 6);
        for vertex in &mesh.opaque.vertices {
            let flags = (vertex.word1 >> 16) as u16;
            if vertex.face() == Face::Up {
                assert_eq!(vertex.tint_rgb(), [124, 189, 107]);
                assert_eq!(flags & FLAG_TINTED, FLAG_TINTED);
            } else {
                assert_eq!(vertex.tint_rgb(), [255, 255, 255]);
                assert_eq!(flags & FLAG_TINTED, 0);
            }
        }
    }

    #[test]
    fn translucent_face_culling_compares_touching_face_layers() {
        // Runtime(4) is translucent with Down=2, Up=3, sides=2.
        let resolver = |entry: &PaletteEntry| match entry {
            PaletteEntry::Runtime(4) => BlockRenderInfo {
                layer: BlockRenderLayer::Translucent,
                face_texture_layers: [2, 3, 2, 2, 2, 2],
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
                tint_face_mask: BlockRenderInfo::ALL_FACES_TINT_MASK,
            },
            _ => BlockRenderInfo::AIR,
        };

        // Side-by-side along X: touching East/West faces both use tile 2, so
        // the shared face is culled (12 - 2 = 10 quads).
        let mut side_idx = vec![0u16; SUBCHUNK_VOLUME];
        side_idx[yzx_index(2, 2, 2)] = 1;
        side_idx[yzx_index(3, 2, 2)] = 1;
        let side = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(4)],
            indices: side_idx,
        };
        let side_mesh = mesh_subchunk(&side, SubChunkNeighbors::default(), resolver);
        assert_eq!(side_mesh.translucent.indices.len() / 6, 10);

        // Stacked along Y: lower Up=3 touches upper Down=2, so the interface
        // tiles differ and both faces are emitted (12 quads).
        let mut stack_idx = vec![0u16; SUBCHUNK_VOLUME];
        stack_idx[yzx_index(2, 2, 2)] = 1;
        stack_idx[yzx_index(2, 3, 2)] = 1;
        let stack = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(4)],
            indices: stack_idx,
        };
        let stack_mesh = mesh_subchunk(&stack, SubChunkNeighbors::default(), resolver);
        assert_eq!(stack_mesh.translucent.indices.len() / 6, 12);
    }
}
