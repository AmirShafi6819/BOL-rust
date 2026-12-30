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

/// Biome tint resolved for one block face (`IMPL-037`): the RGB tint and
/// whether it applies to a quad on that face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceTintSpec {
    /// Biome RGB tint for this face (white when untinted).
    pub tint_rgb: [u8; 3],
    /// Whether the biome tint applies to this face.
    pub tinted: bool,
}

/// Optional per-face tint overrides on top of [`BlockRenderInfo`]'s block-level
/// tint (`IMPL-037`). A face without an override uses the block-level
/// `tint_rgb`/`tinted`; `sides` covers all four horizontal faces. Blocks whose
/// tint belongs on only some faces (e.g. `grass_block`: tinted top, pre-colored
/// side band and dirt below) use this so the mesher can set `FLAG_TINTED` and
/// the tint per emitted quad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FaceTintOverrides {
    /// `+Y` (top) face tint override.
    pub top: Option<FaceTintSpec>,
    /// `-Y` (bottom) face tint override.
    pub bottom: Option<FaceTintSpec>,
    /// Shared tint override for the four horizontal faces.
    pub sides: Option<FaceTintSpec>,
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
    /// Whether biome tint applies.
    pub tinted: bool,
    /// Local emitted block light (`0..=15`).
    pub emissive_light: u8,
    /// Per-face tint overrides (`IMPL-037`); faces without an override fall
    /// back to the block-level `tint_rgb`/`tinted` values.
    pub face_tint_overrides: FaceTintOverrides,
}

impl BlockRenderInfo {
    /// Convenience descriptor for air.
    pub const AIR: Self = Self {
        layer: BlockRenderLayer::Air,
        face_texture_layers: [0; 6],
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
        face_tint_overrides: FaceTintOverrides {
            top: None,
            bottom: None,
            sides: None,
        },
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
            face_tint_overrides: FaceTintOverrides {
                top: None,
                bottom: None,
                sides: None,
            },
        }
    }

    /// Returns the atlas tile index for `face`.
    #[must_use]
    pub const fn texture_layer_for_face(&self, face: Face) -> u16 {
        self.face_texture_layers[face as usize]
    }

    /// Resolves the biome tint for one face (`IMPL-037`): the face's tint
    /// override when present, otherwise the block-level tint.
    #[must_use]
    pub fn tint_for_face(&self, face: Face) -> FaceTintSpec {
        let face_override = match face {
            Face::Up => self.face_tint_overrides.top,
            Face::Down => self.face_tint_overrides.bottom,
            Face::North | Face::South | Face::West | Face::East => self.face_tint_overrides.sides,
        };
        face_override.unwrap_or(FaceTintSpec {
            tint_rgb: self.tint_rgb,
            tinted: self.tinted,
        })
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
                    let base = bucket.vertices.len() as u32;
                    let tint = info.tint_for_face(face);
                    let mut face_flags = flags;
                    if tint.tinted {
                        face_flags |= FLAG_TINTED;
                    }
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
                            tint.tint_rgb,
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
                face_tint_overrides: FaceTintOverrides::default(),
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
    fn translucent_face_culling_compares_touching_face_layers() {
        // Runtime(4) is translucent with Down=2, Up=3, sides=2.
        let resolver = |entry: &PaletteEntry| match entry {
            PaletteEntry::Runtime(4) => BlockRenderInfo {
                layer: BlockRenderLayer::Translucent,
                face_texture_layers: [2, 3, 2, 2, 2, 2],
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
                face_tint_overrides: FaceTintOverrides::default(),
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

    #[test]
    fn face_tint_overrides_apply_per_face() {
        // `IMPL-037`: a grass-like block with a tinted top override and a
        // block-level untinted default emits a tinted +Y quad (green tint,
        // FLAG_TINTED set) and untinted side/bottom quads (white, no flag),
        // all resolved from one palette entry.
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(4, 4, 4)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices: idx,
        };
        let resolve = |entry: &PaletteEntry| match entry {
            PaletteEntry::Runtime(1) => BlockRenderInfo {
                layer: BlockRenderLayer::Opaque,
                face_texture_layers: [3, 4, 11, 11, 11, 11],
                tint_rgb: [255, 255, 255],
                tinted: false,
                emissive_light: 0,
                face_tint_overrides: FaceTintOverrides {
                    top: Some(FaceTintSpec {
                        tint_rgb: [124, 189, 107],
                        tinted: true,
                    }),
                    bottom: None,
                    sides: None,
                },
            },
            _ => BlockRenderInfo::AIR,
        };
        let mesh = mesh_subchunk(&storage, SubChunkNeighbors::default(), resolve);
        assert_eq!(mesh.opaque.indices.len() / 6, 6, "all 6 faces emit");
        let mut per_face: [Vec<PackedChunkVertex>; 6] = Default::default();
        for &v in &mesh.opaque.vertices {
            per_face[v.face() as usize].push(v);
        }
        // Top (+Y): tile 4, green tint, FLAG_TINTED set.
        assert_eq!(per_face[Face::Up as usize].len(), 4);
        for v in &per_face[Face::Up as usize] {
            assert_eq!(v.texture_layer(), 4);
            assert_eq!(v.tint_rgb(), [124, 189, 107]);
            assert_eq!(((v.word1 >> 16) as u16) & FLAG_TINTED, FLAG_TINTED);
        }
        // Bottom (-Y) and the four horizontal faces: block-level white tint,
        // no FLAG_TINTED, tiles unchanged.
        for face in [Face::Down, Face::North, Face::South, Face::West, Face::East] {
            let expected_tile = if face == Face::Down { 3 } else { 11 };
            assert_eq!(per_face[face as usize].len(), 4);
            for v in &per_face[face as usize] {
                assert_eq!(v.texture_layer(), expected_tile);
                assert_eq!(v.tint_rgb(), [255, 255, 255]);
                assert_eq!(((v.word1 >> 16) as u16) & FLAG_TINTED, 0);
            }
        }
    }

    #[test]
    fn block_level_tint_still_applies_to_all_faces() {
        // `IMPL-037`: without overrides the block-level tint (e.g. the water
        // resolver) tints every emitted face, matching the pre-IMPL-037 path.
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(2, 2, 2)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(2)],
            indices: idx,
        };
        let mesh = mesh_subchunk(&storage, SubChunkNeighbors::default(), test_resolver);
        for v in &mesh.translucent.vertices {
            assert_eq!(v.tint_rgb(), [44, 110, 200]);
            assert_eq!(((v.word1 >> 16) as u16) & FLAG_TINTED, FLAG_TINTED);
        }
    }
}
