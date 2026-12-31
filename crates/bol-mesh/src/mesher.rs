//! Pure CPU subchunk mesher with neighbor culling, AO diagonal flip, and
//! separate opaque/cutout/translucent geometry buffers.

use crate::lighting::SubChunkLighting;
use crate::vertex::{
    COORD_UNITS_PER_BLOCK, FLAG_CUTOUT, FLAG_TINTED, FLAG_TRANSLUCENT, Face, PackedChunkVertex,
    compute_vertex_ao,
};
use bol_world::subchunk::{PaletteEntry, PalettedStorage};

/// One axis-aligned cuboid of a non-cube block model, in 1/16-block units
/// (`0..=16` on each axis).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelBox {
    /// Minimum corner (`[x, y, z]` in 1/16-block units).
    pub min: [u8; 3],
    /// Maximum corner (`[x, y, z]` in 1/16-block units).
    pub max: [u8; 3],
}

impl ModelBox {
    /// Full-block box `[0, 0, 0]..[16, 16, 16]`.
    pub const FULL: Self = Self {
        min: [0, 0, 0],
        max: [16, 16, 16],
    };

    /// Creates a box from clamped 1/16-block bounds.
    #[must_use]
    pub const fn new(min: [u8; 3], max: [u8; 3]) -> Self {
        Self {
            min: [
                if min[0] > 16 { 16 } else { min[0] },
                if min[1] > 16 { 16 } else { min[1] },
                if min[2] > 16 { 16 } else { min[2] },
            ],
            max: [
                if max[0] > 16 { 16 } else { max[0] },
                if max[1] > 16 { 16 } else { max[1] },
                if max[2] > 16 { 16 } else { max[2] },
            ],
        }
    }

    /// Convenience constructor from scalar bounds in 1/16-block units.
    #[must_use]
    pub const fn from_bounds(x0: u8, y0: u8, z0: u8, x1: u8, y1: u8, z1: u8) -> Self {
        Self::new([x0, y0, z0], [x1, y1, z1])
    }
}

/// Maximum number of boxes in one [`BoxModel`] (stairs need 2, walls up to 5,
/// connected fences need a post plus 4x2 rails = 9).
pub const MAX_MODEL_BOXES: usize = 12;

/// Compact list of axis-aligned model boxes for a non-cube block shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxModel {
    boxes: [ModelBox; MAX_MODEL_BOXES],
    len: u8,
    uv_crop: Option<(u8, u8)>,
}

impl Default for BoxModel {
    fn default() -> Self {
        Self {
            boxes: [ModelBox::FULL; MAX_MODEL_BOXES],
            len: 0,
            uv_crop: None,
        }
    }
}

impl BoxModel {
    /// Empty box list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            boxes: [ModelBox::FULL; MAX_MODEL_BOXES],
            len: 0,
            uv_crop: None,
        }
    }

    /// Overrides the per-face UV crop modes for every box in this model.
    ///
    /// Without an override, each box face derives quarter-step crop modes
    /// from the box's own 1/16-block bounds. Glyph-tiled fixtures (torches,
    /// levers) use fixed `(u_crop, v_crop)` modes instead because their
    /// texture artwork occupies a small fixed region of the 16x16 tile.
    #[must_use]
    pub const fn with_uv_crop(mut self, u_crop: u8, v_crop: u8) -> Self {
        self.uv_crop = Some((u_crop, v_crop));
        self
    }

    /// Explicit `(u_crop, v_crop)` override applied to all boxes, if set.
    #[must_use]
    pub const fn uv_crop(&self) -> Option<(u8, u8)> {
        self.uv_crop
    }

    /// Appends a box if capacity remains; returns `false` when full.
    pub fn push(&mut self, model_box: ModelBox) -> bool {
        let index = usize::from(self.len);
        if index >= MAX_MODEL_BOXES {
            return false;
        }
        self.boxes[index] = ModelBox::new(model_box.min, model_box.max);
        self.len += 1;
        true
    }

    /// Returns the boxes in insertion order.
    #[must_use]
    pub fn boxes(&self) -> &[ModelBox] {
        &self.boxes[..usize::from(self.len)]
    }

    /// Returns the number of boxes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Returns `true` when the model has no boxes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Geometry model for a block state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockShape {
    /// Full `16x16x16` cube (default; culls against opaque cubes and computes AO).
    #[default]
    Cube,
    /// Two crossed diagonal quads (plants/flowers/saplings), emitted double-sided.
    Cross,
    /// One or more axis-aligned boxes in 1/16-block units (slabs, stairs, doors, ...).
    Boxes(BoxModel),
    /// Neighbor-aware connected fence: central post plus two rails per
    /// horizontal neighbor that is a fence or an opaque cube.
    Fence,
    /// Neighbor-aware connected pane/iron bars: central post plus a
    /// full-height thin arm per horizontal neighbor that is a pane or an
    /// opaque cube.
    Pane,
}

impl BlockShape {
    /// Returns `true` for the full-cube shape.
    #[must_use]
    pub const fn is_cube(self) -> bool {
        matches!(self, Self::Cube)
    }
}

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
    /// Non-cube geometry descriptor (`M2-006`); defaults to a full cube.
    pub shape: BlockShape,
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
        shape: BlockShape::Cube,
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
            shape: BlockShape::Cube,
        }
    }

    /// Returns `true` when this descriptor is an opaque full cube that fully
    /// occludes a touching neighbor face.
    #[must_use]
    pub const fn is_opaque_cube(&self) -> bool {
        matches!(self.layer, BlockRenderLayer::Opaque) && self.shape.is_cube()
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

pub(crate) fn sample_entry<'a>(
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

fn layer_flags(layer: BlockRenderLayer) -> u16 {
    match layer {
        BlockRenderLayer::Cutout => FLAG_CUTOUT,
        BlockRenderLayer::Translucent => FLAG_TRANSLUCENT,
        BlockRenderLayer::Opaque | BlockRenderLayer::Air => 0,
    }
}

fn box_face_corners(face: Face, model_box: ModelBox) -> [[u16; 3]; 4] {
    let [x0, y0, z0] = model_box.min.map(u16::from);
    let [x1, y1, z1] = model_box.max.map(u16::from);
    match face {
        Face::Down => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        Face::Up => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        Face::North => [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
        Face::South => [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        Face::West => [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        Face::East => [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
    }
}

fn box_face_on_boundary(face: Face, model_box: ModelBox) -> bool {
    match face {
        Face::Down => model_box.min[1] == 0,
        Face::Up => model_box.max[1] == 16,
        Face::North => model_box.min[2] == 0,
        Face::South => model_box.max[2] == 16,
        Face::West => model_box.min[0] == 0,
        Face::East => model_box.max[0] == 16,
    }
}

/// Picks the closest packed UV crop mode for an axis range `[lo, hi]` in
/// 1/16-block units. `inverted` mirrors the texture axis (e.g. `v = 1 - y/16`
/// on vertical faces). Modes: `0` full, `1` first half, `2` second half,
/// `3` first quarter, `4` last quarter, `5` last three quarters, `6` first
/// three quarters.
fn uv_crop_for_axis(lo: u8, hi: u8, inverted: bool) -> u8 {
    let lo = lo.min(16);
    let hi = hi.min(16);
    let span = hi.saturating_sub(lo);
    if span == 0 {
        return 0;
    }
    let start = if inverted { 16 - hi } else { lo };
    const MODES: [(u8, u8, u8); 7] = [
        (0, 0, 16),
        (1, 0, 8),
        (2, 8, 8),
        (3, 0, 4),
        (4, 12, 4),
        (5, 4, 12),
        (6, 0, 12),
    ];
    let mut best_mode = 0;
    let mut best_error = u16::MAX;
    for (mode, mode_start, mode_span) in MODES {
        let error = u16::from(start.abs_diff(mode_start)) + u16::from(span.abs_diff(mode_span));
        if error < best_error {
            best_error = error;
            best_mode = mode;
        }
    }
    best_mode
}

fn box_face_uv_crops(face: Face, model_box: ModelBox) -> (u8, u8) {
    let (u_axis, u_inverted, v_axis, v_inverted) = match face {
        Face::Up => (2, false, 0, true),
        Face::Down => (2, true, 0, true),
        Face::North => (0, true, 1, true),
        Face::South => (0, false, 1, true),
        Face::West => (2, false, 1, true),
        Face::East => (2, true, 1, true),
    };
    (
        uv_crop_for_axis(model_box.min[u_axis], model_box.max[u_axis], u_inverted),
        uv_crop_for_axis(model_box.min[v_axis], model_box.max[v_axis], v_inverted),
    )
}

fn box_is_full_column(model_box: ModelBox) -> bool {
    model_box.min[0] == 0
        && model_box.min[2] == 0
        && model_box.max[0] == 16
        && model_box.max[2] == 16
}

/// Whether a full-footprint column box in the adjacent cell covers the
/// touching face of `model_box`. Only same-layer blocks whose touching face
/// uses the same texture layer cull; a shorter neighbor still culls its own
/// face against a taller one while the taller side stays visible above it.
fn box_face_covered_by_column(
    face: Face,
    model_box: ModelBox,
    info: &BlockRenderInfo,
    neighbor: &BlockRenderInfo,
) -> bool {
    if info.layer != neighbor.layer {
        return false;
    }
    if neighbor.texture_layer_for_face(face.opposite()) != info.texture_layer_for_face(face) {
        return false;
    }
    let BlockShape::Boxes(model) = neighbor.shape else {
        return false;
    };
    if model.len() != 1 {
        return false;
    }
    let neighbor_box = model.boxes()[0];
    if !box_is_full_column(neighbor_box) {
        return false;
    }
    match face {
        Face::Up => neighbor_box.min[1] == 0,
        Face::Down => neighbor_box.max[1] == 16,
        Face::North | Face::South | Face::West | Face::East => {
            neighbor_box.min[1] <= model_box.min[1] && neighbor_box.max[1] >= model_box.max[1]
        }
    }
}

fn own_light(lighting: &SubChunkLighting, block_pos: [i32; 3], info: &BlockRenderInfo) -> (u8, u8) {
    let own = lighting
        .cell_light(block_pos[0], block_pos[1], block_pos[2])
        .unwrap_or((0, 15));
    (own.0.max(info.emissive_light.min(15)), own.1)
}

fn face_light(
    lighting: &SubChunkLighting,
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    block_pos: [i32; 3],
    face: Face,
    info: &BlockRenderInfo,
    resolve: &mut impl FnMut(&PaletteEntry) -> BlockRenderInfo,
) -> (u8, u8) {
    let own = own_light(lighting, block_pos, info);
    let off = face.offset();
    let adjacent_pos = [
        block_pos[0] + off[0],
        block_pos[1] + off[1],
        block_pos[2] + off[2],
    ];
    let adjacent = if let Some(light) =
        lighting.cell_light(adjacent_pos[0], adjacent_pos[1], adjacent_pos[2])
    {
        light
    } else if let Some(entry) = sample_entry(
        storage,
        neighbors,
        adjacent_pos[0],
        adjacent_pos[1],
        adjacent_pos[2],
    ) {
        let adjacent_info = resolve(entry);
        let sky = if adjacent_info.layer == BlockRenderLayer::Opaque {
            0
        } else {
            15
        };
        (adjacent_info.emissive_light.min(15), sky)
    } else {
        (0, 15)
    };
    (own.0.max(adjacent.0), own.1.max(adjacent.1))
}

#[allow(clippy::too_many_arguments)]
fn emit_quad(
    bucket: &mut MeshBuffer,
    positions: [[u16; 3]; 4],
    face: Face,
    aos: [u8; 4],
    uv_corners: [u8; 4],
    light: (u8, u8),
    texture_layer: u16,
    flags: u16,
    tint: FaceTintSpec,
    u_crop: u8,
    v_crop: u8,
    reverse_winding: bool,
    flip_diagonal: bool,
) {
    let base = bucket.vertices.len() as u32;
    let mut face_flags = flags;
    if tint.tinted {
        face_flags |= FLAG_TINTED;
    }
    for i in 0..4 {
        bucket.vertices.push(PackedChunkVertex::pack_units_with_uv(
            positions[i][0],
            positions[i][1],
            positions[i][2],
            face,
            aos[i],
            uv_corners[i],
            light.0,
            light.1,
            texture_layer,
            face_flags,
            tint.tint_rgb,
            u_crop,
            v_crop,
        ));
    }
    if reverse_winding {
        if flip_diagonal {
            bucket
                .indices
                .extend_from_slice(&[base + 2, base + 1, base, base + 3, base + 2, base]);
        } else {
            bucket.indices.extend_from_slice(&[
                base + 1,
                base + 3,
                base + 2,
                base + 1,
                base,
                base + 3,
            ]);
        }
    } else if flip_diagonal {
        // Flip diagonal when needed to eliminate AO interpolation anisotropy.
        bucket
            .indices
            .extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 3, base]);
    } else {
        bucket
            .indices
            .extend_from_slice(&[base + 1, base + 2, base + 3, base + 3, base, base + 1]);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_box_model(
    bucket: &mut MeshBuffer,
    info: &BlockRenderInfo,
    model: &BoxModel,
    base: [u16; 3],
    flags: u16,
    block_pos: [i32; 3],
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    resolve: &mut impl FnMut(&PaletteEntry) -> BlockRenderInfo,
    lighting: &SubChunkLighting,
    skip_boundary_faces: [bool; 6],
) {
    for model_box in model.boxes() {
        let current_column = model.len() == 1 && box_is_full_column(*model_box);
        for face in Face::ALL {
            if box_face_on_boundary(face, *model_box) {
                if skip_boundary_faces[face as usize] {
                    continue;
                }
                let off = face.offset();
                if let Some(entry) = sample_entry(
                    storage,
                    neighbors,
                    block_pos[0] + off[0],
                    block_pos[1] + off[1],
                    block_pos[2] + off[2],
                ) {
                    let neighbor = resolve(entry);
                    if neighbor.is_opaque_cube()
                        || (current_column
                            && box_face_covered_by_column(face, *model_box, info, &neighbor))
                    {
                        continue;
                    }
                }
            }
            let corners = box_face_corners(face, *model_box);
            let positions = corners.map(|p| [base[0] + p[0], base[1] + p[1], base[2] + p[2]]);
            let tint = info.tint_for_face(face);
            let (u_crop, v_crop) = model
                .uv_crop()
                .unwrap_or_else(|| box_face_uv_crops(face, *model_box));
            let light = face_light(lighting, storage, neighbors, block_pos, face, info, resolve);
            emit_quad(
                bucket,
                positions,
                face,
                [3; 4],
                [0, 1, 2, 3],
                light,
                info.texture_layer_for_face(face),
                flags,
                tint,
                u_crop,
                v_crop,
                false,
                false,
            );
        }
    }
}

fn connected_box_model(
    kind: BlockShape,
    block_pos: [i32; 3],
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    resolve: &mut impl FnMut(&PaletteEntry) -> BlockRenderInfo,
) -> (BoxModel, [bool; 6]) {
    let mut connected = [false; 6];
    let mut skip_boundary = [false; 6];
    for face in [Face::North, Face::South, Face::West, Face::East] {
        let off = face.offset();
        let Some(entry) = sample_entry(
            storage,
            neighbors,
            block_pos[0] + off[0],
            block_pos[1] + off[1],
            block_pos[2] + off[2],
        ) else {
            continue;
        };
        let neighbor = resolve(entry);
        if neighbor.layer == BlockRenderLayer::Air {
            continue;
        }
        let same_family = matches!(
            (kind, neighbor.shape),
            (BlockShape::Fence, BlockShape::Fence) | (BlockShape::Pane, BlockShape::Pane)
        );
        if !same_family && !neighbor.is_opaque_cube() {
            continue;
        }
        connected[face as usize] = true;
        if same_family {
            // Both connected halves touch on the shared boundary; emit each
            // arm once and drop the internal seam face pair.
            skip_boundary[face as usize] = true;
        }
    }
    // Fence and pane textures are full-tile artwork; do not apply the
    // automatic partial-box UV crop meant for slabs/stairs.
    let mut model = BoxModel::new().with_uv_crop(0, 0);
    match kind {
        BlockShape::Fence => {
            let _ = model.push(ModelBox::from_bounds(6, 0, 6, 10, 16, 10));
            for face in [Face::North, Face::South, Face::West, Face::East] {
                if !connected[face as usize] {
                    continue;
                }
                for y0 in [6u8, 12u8] {
                    let y1 = y0 + 3;
                    let rail = match face {
                        Face::North => ModelBox::from_bounds(7, y0, 0, 9, y1, 6),
                        Face::South => ModelBox::from_bounds(7, y0, 10, 9, y1, 16),
                        Face::West => ModelBox::from_bounds(0, y0, 7, 6, y1, 9),
                        _ => ModelBox::from_bounds(10, y0, 7, 16, y1, 9),
                    };
                    let _ = model.push(rail);
                }
            }
        }
        BlockShape::Pane => {
            let _ = model.push(ModelBox::from_bounds(7, 0, 7, 9, 16, 9));
            for face in [Face::North, Face::South, Face::West, Face::East] {
                if !connected[face as usize] {
                    continue;
                }
                let arm = match face {
                    Face::North => ModelBox::from_bounds(7, 0, 0, 9, 16, 7),
                    Face::South => ModelBox::from_bounds(7, 0, 9, 9, 16, 16),
                    Face::West => ModelBox::from_bounds(0, 0, 7, 7, 16, 9),
                    _ => ModelBox::from_bounds(9, 0, 7, 16, 16, 9),
                };
                let _ = model.push(arm);
            }
        }
        _ => {}
    }
    (model, skip_boundary)
}

#[allow(clippy::too_many_arguments)]
fn emit_non_cube(
    mesh: &mut SubChunkMesh,
    info: &BlockRenderInfo,
    base: [u16; 3],
    flags: u16,
    block_pos: [i32; 3],
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    resolve: &mut impl FnMut(&PaletteEntry) -> BlockRenderInfo,
    lighting: &SubChunkLighting,
) {
    let bucket = match info.layer {
        BlockRenderLayer::Opaque => &mut mesh.opaque,
        BlockRenderLayer::Cutout => &mut mesh.cutout,
        BlockRenderLayer::Translucent => &mut mesh.translucent,
        BlockRenderLayer::Air => return,
    };
    match info.shape {
        BlockShape::Cube => {}
        BlockShape::Cross => {
            let planes = [
                [[0u16, 0, 0], [16, 0, 16], [16, 16, 16], [0, 16, 0]],
                [[16, 0, 0], [0, 0, 16], [0, 16, 16], [16, 16, 0]],
            ];
            let face = Face::North;
            let tint = info.tint_for_face(face);
            let texture_layer = info.texture_layer_for_face(face);
            let light = own_light(lighting, block_pos, info);
            for plane in planes {
                let positions = plane.map(|p| [base[0] + p[0], base[1] + p[1], base[2] + p[2]]);
                emit_quad(
                    bucket,
                    positions,
                    face,
                    [3; 4],
                    [0, 1, 2, 3],
                    light,
                    texture_layer,
                    flags,
                    tint,
                    0,
                    0,
                    false,
                    false,
                );
                emit_quad(
                    bucket,
                    positions,
                    face,
                    [3; 4],
                    [0, 1, 2, 3],
                    light,
                    texture_layer,
                    flags,
                    tint,
                    0,
                    0,
                    true,
                    false,
                );
            }
        }
        BlockShape::Boxes(model) => {
            emit_box_model(
                bucket, info, &model, base, flags, block_pos, storage, neighbors, resolve,
                lighting, [false; 6],
            );
        }
        BlockShape::Fence | BlockShape::Pane => {
            let (model, skip_boundary) =
                connected_box_model(info.shape, block_pos, storage, neighbors, resolve);
            emit_box_model(
                bucket,
                info,
                &model,
                base,
                flags,
                block_pos,
                storage,
                neighbors,
                resolve,
                lighting,
                skip_boundary,
            );
        }
    }
}

/// Meshes one `16x16x16` subchunk into packed opaque/cutout/translucent buffers.
pub fn mesh_subchunk(
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    resolve: impl FnMut(&PaletteEntry) -> BlockRenderInfo,
) -> SubChunkMesh {
    mesh_subchunk_with_tint(storage, neighbors, resolve, |_, _, info| info)
}

/// Meshes one `16x16x16` subchunk with a per-block tint hook.
///
/// `tint_at(entry, [x, y, z], info)` is called once for each non-air block in
/// the center subchunk with its palette entry, local block coordinates
/// (`0..16` on each axis), and palette-resolved descriptor. The returned
/// descriptor is used for that block's emitted quads; neighbor lookups and
/// face culling keep using `resolve`, so positional tints never affect
/// visibility decisions.
pub fn mesh_subchunk_with_tint(
    storage: &PalettedStorage,
    neighbors: SubChunkNeighbors<'_>,
    mut resolve: impl FnMut(&PaletteEntry) -> BlockRenderInfo,
    mut tint_at: impl FnMut(&PaletteEntry, [u8; 3], BlockRenderInfo) -> BlockRenderInfo,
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

    let lighting = SubChunkLighting::compute(storage, neighbors, &palette_info, &mut resolve);

    let is_opaque_cube_at =
        |x: i32, y: i32, z: i32, r: &mut dyn FnMut(&PaletteEntry) -> BlockRenderInfo| {
            sample_entry(storage, neighbors, x, y, z).is_some_and(|e| r(e).is_opaque_cube())
        };

    for x in 0..16usize {
        for z in 0..16usize {
            for y in 0..16usize {
                let idx = bol_world::yzx_index(x, y, z);
                let Some(&pal_idx) = storage.indices.get(idx) else {
                    continue;
                };
                let Some(&base_info) = palette_info.get(usize::from(pal_idx)) else {
                    continue;
                };
                if base_info.layer == BlockRenderLayer::Air {
                    continue;
                }
                let Some(entry) = storage.palette.get(usize::from(pal_idx)) else {
                    continue;
                };
                let info = tint_at(entry, [x as u8, y as u8, z as u8], base_info);
                let flags = layer_flags(info.layer);
                let base_units = [
                    x as u16 * COORD_UNITS_PER_BLOCK,
                    y as u16 * COORD_UNITS_PER_BLOCK,
                    z as u16 * COORD_UNITS_PER_BLOCK,
                ];
                if !info.shape.is_cube() {
                    emit_non_cube(
                        &mut mesh,
                        &info,
                        base_units,
                        flags,
                        [x as i32, y as i32, z as i32],
                        storage,
                        neighbors,
                        &mut resolve,
                        &lighting,
                    );
                    continue;
                }

                for face in Face::ALL {
                    let off = face.offset();
                    let nx = x as i32 + off[0];
                    let ny = y as i32 + off[1];
                    let nz = z as i32 + off[2];
                    if let Some(n_entry) = sample_entry(storage, neighbors, nx, ny, nz) {
                        let n_info = resolve(n_entry);
                        // Cull internal opaque-cube-to-opaque-cube and same-material
                        // translucent-cube faces. Translucency compares the touching face
                        // pair: this block's `face` tile against the neighbor's
                        // `face.opposite()`. Non-cube shapes never fully occlude a cube face.
                        if n_info.is_opaque_cube()
                            || (info.layer == BlockRenderLayer::Translucent
                                && n_info.layer == BlockRenderLayer::Translucent
                                && n_info.shape.is_cube()
                                && n_info.texture_layer_for_face(face.opposite())
                                    == info.texture_layer_for_face(face))
                        {
                            continue;
                        }
                    }

                    let FaceCorners { corners, us, vs } = face_corners(face);
                    let mut aos = [3u8; 4];
                    for i in 0..4 {
                        let s1 = is_opaque_cube_at(
                            nx + us[i][0],
                            ny + us[i][1],
                            nz + us[i][2],
                            &mut resolve,
                        );
                        let s2 = is_opaque_cube_at(
                            nx + vs[i][0],
                            ny + vs[i][1],
                            nz + vs[i][2],
                            &mut resolve,
                        );
                        let cr = is_opaque_cube_at(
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
                    let positions = [
                        [
                            base_units[0] + u16::from(corners[0][0]) * COORD_UNITS_PER_BLOCK,
                            base_units[1] + u16::from(corners[0][1]) * COORD_UNITS_PER_BLOCK,
                            base_units[2] + u16::from(corners[0][2]) * COORD_UNITS_PER_BLOCK,
                        ],
                        [
                            base_units[0] + u16::from(corners[1][0]) * COORD_UNITS_PER_BLOCK,
                            base_units[1] + u16::from(corners[1][1]) * COORD_UNITS_PER_BLOCK,
                            base_units[2] + u16::from(corners[1][2]) * COORD_UNITS_PER_BLOCK,
                        ],
                        [
                            base_units[0] + u16::from(corners[2][0]) * COORD_UNITS_PER_BLOCK,
                            base_units[1] + u16::from(corners[2][1]) * COORD_UNITS_PER_BLOCK,
                            base_units[2] + u16::from(corners[2][2]) * COORD_UNITS_PER_BLOCK,
                        ],
                        [
                            base_units[0] + u16::from(corners[3][0]) * COORD_UNITS_PER_BLOCK,
                            base_units[1] + u16::from(corners[3][1]) * COORD_UNITS_PER_BLOCK,
                            base_units[2] + u16::from(corners[3][2]) * COORD_UNITS_PER_BLOCK,
                        ],
                    ];
                    let tint = info.tint_for_face(face);
                    let light = face_light(
                        &lighting,
                        storage,
                        neighbors,
                        [x as i32, y as i32, z as i32],
                        face,
                        &info,
                        &mut resolve,
                    );
                    emit_quad(
                        bucket,
                        positions,
                        face,
                        aos,
                        [0, 1, 2, 3],
                        light,
                        info.texture_layer_for_face(face),
                        flags,
                        tint,
                        0,
                        0,
                        false,
                        aos[0] + aos[2] > aos[1] + aos[3],
                    );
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
                shape: BlockShape::Cube,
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
                shape: BlockShape::Cube,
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
                shape: BlockShape::Cube,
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

    fn single_block_storage(entry: PaletteEntry) -> PalettedStorage {
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(4, 4, 4)] = 1;
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), entry],
            indices: idx,
        }
    }

    #[test]
    fn slab_box_uses_sub_block_precision_and_emits_closed_cuboid() {
        let slab = BlockRenderInfo {
            shape: BlockShape::Boxes({
                let mut model = BoxModel::new();
                assert!(model.push(ModelBox::from_bounds(0, 0, 0, 16, 8, 16)));
                model
            }),
            ..BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
        };
        let storage = single_block_storage(PaletteEntry::Runtime(1));
        let mesh = mesh_subchunk(
            &storage,
            SubChunkNeighbors::default(),
            |entry| match entry {
                PaletteEntry::Runtime(1) => slab,
                _ => BlockRenderInfo::AIR,
            },
        );
        assert_eq!(mesh.opaque.indices.len() / 6, 6);
        assert_eq!(mesh.opaque.vertices.len(), 24);
        for v in &mesh.opaque.vertices {
            let [x, y, z] = v.pos_units();
            assert!((64..=80).contains(&x), "x units {x}");
            assert!(y == 64 || y == 72, "y units {y}");
            assert!((64..=80).contains(&z), "z units {z}");
        }
        // Every face has exactly one quad.
        for face in Face::ALL {
            assert_eq!(
                mesh.opaque
                    .vertices
                    .iter()
                    .filter(|v| v.face() == face)
                    .count(),
                4,
                "face {face:?}"
            );
        }
        // Side faces sample the lower half of the texture (v crop = second half).
        for v in mesh.opaque.vertices.iter().filter(|v| {
            matches!(
                v.face(),
                Face::North | Face::South | Face::West | Face::East
            )
        }) {
            assert_eq!((v.u_crop(), v.v_crop()), (0, 2));
        }
        for v in mesh
            .opaque
            .vertices
            .iter()
            .filter(|v| matches!(v.face(), Face::Up | Face::Down))
        {
            assert_eq!((v.u_crop(), v.v_crop()), (0, 0));
        }
    }

    #[test]
    fn box_face_uv_crops_match_partial_faces() {
        let bottom_slab = ModelBox::from_bounds(0, 0, 0, 16, 8, 16);
        for face in [Face::North, Face::South, Face::West, Face::East] {
            assert_eq!(box_face_uv_crops(face, bottom_slab), (0, 2), "{face:?}");
        }
        assert_eq!(box_face_uv_crops(Face::Up, bottom_slab), (0, 0));
        assert_eq!(box_face_uv_crops(Face::Down, bottom_slab), (0, 0));

        let top_slab = ModelBox::from_bounds(0, 8, 0, 16, 16, 16);
        for face in [Face::North, Face::South, Face::West, Face::East] {
            assert_eq!(box_face_uv_crops(face, top_slab), (0, 1), "{face:?}");
        }

        let step = ModelBox::from_bounds(8, 8, 0, 16, 16, 16);
        assert_eq!(box_face_uv_crops(Face::South, step), (2, 1));
        assert_eq!(box_face_uv_crops(Face::North, step), (1, 1));
        assert_eq!(box_face_uv_crops(Face::West, step), (0, 1));
        assert_eq!(box_face_uv_crops(Face::Up, step), (0, 1));
        assert_eq!(box_face_uv_crops(Face::Down, step), (0, 1));

        let carpet = ModelBox::from_bounds(0, 0, 0, 16, 1, 16);
        assert_eq!(box_face_uv_crops(Face::South, carpet), (0, 4));
        assert_eq!(box_face_uv_crops(Face::Up, carpet), (0, 0));
    }

    #[test]
    fn box_model_uv_crop_override_applies_to_all_boxes_and_faces() {
        let info = BlockRenderInfo {
            shape: BlockShape::Boxes({
                let mut model = BoxModel::new().with_uv_crop(8, 7);
                assert!(model.push(ModelBox::from_bounds(7, 0, 7, 9, 10, 9)));
                assert!(model.push(ModelBox::from_bounds(7, 4, 9, 9, 8, 11)));
                model
            }),
            ..BlockRenderInfo::uniform(BlockRenderLayer::Cutout, 1, [255, 255, 255], false, 0)
        };
        let storage = single_block_storage(PaletteEntry::Runtime(1));
        let mesh = mesh_subchunk(
            &storage,
            SubChunkNeighbors::default(),
            |entry| match entry {
                PaletteEntry::Runtime(1) => info,
                _ => BlockRenderInfo::AIR,
            },
        );
        assert_eq!(mesh.cutout.vertices.len(), 48);
        for vertex in &mesh.cutout.vertices {
            assert_eq!(
                (vertex.u_crop(), vertex.v_crop()),
                (8, 7),
                "face {:?}",
                vertex.face()
            );
        }
    }

    #[test]
    fn non_cube_neighbor_does_not_cull_adjacent_cube_face() {
        let cube = BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0);
        let slab = BlockRenderInfo {
            shape: BlockShape::Boxes({
                let mut model = BoxModel::new();
                model.push(ModelBox::from_bounds(0, 0, 0, 16, 8, 16));
                model
            }),
            ..cube
        };
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(4, 4, 4)] = 1;
        idx[yzx_index(5, 4, 4)] = 2;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 2,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(1),
                PaletteEntry::Runtime(2),
            ],
            indices: idx,
        };
        let mesh = mesh_subchunk(
            &storage,
            SubChunkNeighbors::default(),
            |entry| match entry {
                PaletteEntry::Runtime(1) => cube,
                PaletteEntry::Runtime(2) => slab,
                _ => BlockRenderInfo::AIR,
            },
        );
        // Cube keeps all 6 faces; slab keeps 5 (its west face is culled against
        // the opaque cube). If the cube face were wrongly culled against the
        // non-cube slab, the total would be 10.
        assert_eq!(mesh.opaque.indices.len() / 6, 11);
        assert_eq!(
            mesh.opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::East && v.pos_units()[0] == 80)
                .count(),
            4,
            "cube's east face must remain at x = 4*16 + 16"
        );
        // The slab's west face at local x = 5*16 would have face West; only
        // the cube has a West face (at x = 4*16 = 64).
        for v in mesh
            .opaque
            .vertices
            .iter()
            .filter(|v| v.face() == Face::West)
        {
            assert_eq!(v.pos_units()[0], 64);
        }
    }

    #[test]
    fn cross_plant_emits_double_sided_planes_without_culling_against_neighbor() {
        let plant = BlockRenderInfo {
            shape: BlockShape::Cross,
            ..BlockRenderInfo::uniform(BlockRenderLayer::Cutout, 2, [255, 255, 255], false, 0)
        };
        let cube = BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0);
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        idx[yzx_index(2, 3, 4)] = 1;
        idx[yzx_index(3, 3, 4)] = 2;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 2,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(1),
                PaletteEntry::Runtime(2),
            ],
            indices: idx,
        };
        let mesh = mesh_subchunk(
            &storage,
            SubChunkNeighbors::default(),
            |entry| match entry {
                PaletteEntry::Runtime(1) => plant,
                PaletteEntry::Runtime(2) => cube,
                _ => BlockRenderInfo::AIR,
            },
        );
        // Two crossed planes, each emitted with both windings = 4 quads.
        assert_eq!(mesh.cutout.indices.len() / 6, 4);
        assert_eq!(mesh.cutout.vertices.len(), 16);
        for v in &mesh.cutout.vertices {
            assert_eq!(v.flags(), FLAG_CUTOUT);
            let [x, y, z] = v.pos_units();
            assert!((32..=48).contains(&x), "x units {x}");
            assert!((48..=64).contains(&y), "y units {y}");
            assert!((64..=80).contains(&z), "z units {z}");
        }
        // Neighbor opaque cube still emits its 6 faces (not culled by plant).
        assert_eq!(mesh.opaque.indices.len() / 6, 6);
    }

    fn connected_storage(cells: &[(usize, usize, usize, u16)]) -> PalettedStorage {
        let mut idx = vec![0u16; SUBCHUNK_VOLUME];
        for &(x, y, z, entry) in cells {
            idx[yzx_index(x, y, z)] = entry;
        }
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 2,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(1),
                PaletteEntry::Runtime(2),
                PaletteEntry::Runtime(3),
            ],
            indices: idx,
        }
    }

    fn connected_resolver(entry: &PaletteEntry) -> BlockRenderInfo {
        match entry {
            PaletteEntry::Runtime(1) => BlockRenderInfo {
                shape: BlockShape::Fence,
                ..BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
            },
            PaletteEntry::Runtime(2) => BlockRenderInfo {
                shape: BlockShape::Pane,
                ..BlockRenderInfo::uniform(
                    BlockRenderLayer::Translucent,
                    2,
                    [255, 255, 255],
                    false,
                    0,
                )
            },
            PaletteEntry::Runtime(3) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
            }
            _ => BlockRenderInfo::AIR,
        }
    }

    #[test]
    fn isolated_fence_and_pane_emit_center_post_with_full_tile_uv() {
        let fence = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 1)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        assert_eq!(fence.opaque.indices.len() / 6, 6);
        for v in &fence.opaque.vertices {
            let [x, y, z] = v.pos_units();
            assert!((70..=74).contains(&x), "fence post x {x}");
            assert!((70..=74).contains(&z), "fence post z {z}");
            assert!((64..=80).contains(&y), "fence post y {y}");
            assert_eq!((v.u_crop(), v.v_crop()), (0, 0), "face {:?}", v.face());
        }

        let pane = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 2)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        assert_eq!(pane.translucent.indices.len() / 6, 6);
        for v in &pane.translucent.vertices {
            let [x, y, z] = v.pos_units();
            assert!((71..=73).contains(&x), "pane post x {x}");
            assert!((71..=73).contains(&z), "pane post z {z}");
            assert!((64..=80).contains(&y), "pane post y {y}");
            assert_eq!((v.u_crop(), v.v_crop()), (0, 0), "face {:?}", v.face());
        }
    }

    #[test]
    fn adjacent_fences_connect_rails_and_cull_shared_boundary() {
        let mesh = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 1), (5, 4, 4, 1)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        // Each fence: 6 post faces + 2 rails * 5 faces (boundary face dropped).
        assert_eq!(mesh.opaque.indices.len() / 6, 32);
        let boundary_east = mesh
            .opaque
            .vertices
            .iter()
            .filter(|v| v.face() == Face::East && v.pos_units()[0] == 80)
            .count();
        let boundary_west = mesh
            .opaque
            .vertices
            .iter()
            .filter(|v| v.face() == Face::West && v.pos_units()[0] == 80)
            .count();
        assert_eq!(boundary_east, 0);
        assert_eq!(boundary_west, 0);
        for y in [70u16, 73, 76, 79] {
            assert!(
                mesh.opaque.vertices.iter().any(|v| {
                    matches!(v.face(), Face::Down | Face::Up)
                        && v.pos_units()[0] == 80
                        && v.pos_units()[1] == y
                }),
                "expected fence rail face at y={y}"
            );
        }
    }

    #[test]
    fn fences_and_panes_connect_to_opaque_cubes() {
        let fence_and_cube = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 1), (5, 4, 4, 3)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        // Fence: 6 post + 2 rails * 5 faces = 16; cube keeps all 6 faces.
        assert_eq!(fence_and_cube.opaque.indices.len() / 6, 22);
        assert_eq!(
            fence_and_cube
                .opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::West && v.pos_units()[0] == 80)
                .count(),
            4,
            "opaque cube west face remains"
        );
        assert_eq!(
            fence_and_cube
                .opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::East && v.pos_units()[0] == 80)
                .count(),
            0,
            "fence arm boundary face culled against opaque cube"
        );

        let pane_and_cube = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 2), (5, 4, 4, 3)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        // Pane: 6 post + 5 arm faces = 11; cube keeps all 6 faces.
        assert_eq!(pane_and_cube.translucent.indices.len() / 6, 11);
        assert_eq!(pane_and_cube.opaque.indices.len() / 6, 6);
        assert_eq!(
            pane_and_cube
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::East && v.pos_units()[0] == 80)
                .count(),
            0
        );
    }

    #[test]
    fn adjacent_panes_connect_full_height_and_cull_shared_boundary() {
        let mesh = mesh_subchunk(
            &connected_storage(&[(4, 4, 4, 2), (5, 4, 4, 2)]),
            SubChunkNeighbors::default(),
            connected_resolver,
        );
        // Each pane: 6 post + 5 arm faces = 11.
        assert_eq!(mesh.translucent.indices.len() / 6, 22);
        assert_eq!(
            mesh.translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::East && v.pos_units()[0] == 80)
                .count(),
            0
        );
        assert_eq!(
            mesh.translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::West && v.pos_units()[0] == 80)
                .count(),
            0
        );
        assert!(mesh.translucent.vertices.iter().any(|v| {
            v.face() == Face::Up
                && v.pos_units()[0] == 80
                && v.pos_units()[1] == 80
                && (71..=73).contains(&v.pos_units()[2])
        }));
    }

    #[test]
    fn fence_connects_to_cross_subchunk_neighbor() {
        let edge = connected_storage(&[(15, 4, 4, 1)]);
        let isolated = mesh_subchunk(&edge, SubChunkNeighbors::default(), connected_resolver);
        assert_eq!(isolated.opaque.indices.len() / 6, 6);

        let east = connected_storage(&[(0, 4, 4, 1)]);
        let connected = mesh_subchunk(
            &edge,
            SubChunkNeighbors {
                east: Some(&east),
                ..SubChunkNeighbors::default()
            },
            connected_resolver,
        );
        // Edge fence: 6 post + 2 east rails * 5 faces = 16.
        assert_eq!(connected.opaque.indices.len() / 6, 16);
        assert_eq!(
            connected
                .opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::East && v.pos_units()[0] == 256)
                .count(),
            0,
            "boundary face culled toward neighbor fence"
        );
        // The neighbor's own fence (at local x=0) is not part of this mesh.
        assert!(
            connected
                .opaque
                .vertices
                .iter()
                .all(|v| v.pos_units()[0] >= 15 * 16)
        );
    }

    #[test]
    fn tint_hook_receives_local_position_and_tints_only_non_air_blocks() {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(4, 5, 6)] = 1;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
            indices,
        };
        let base = mesh_subchunk(&storage, SubChunkNeighbors::default(), test_resolver);
        assert_eq!(base.quad_count(), 6);
        assert!(
            base.opaque
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == [255, 255, 255])
        );

        let mut calls = Vec::new();
        let tinted = mesh_subchunk_with_tint(
            &storage,
            SubChunkNeighbors::default(),
            test_resolver,
            |_entry, local, mut info| {
                calls.push(local);
                info.tint_rgb = [local[0] * 16, local[1] * 16, local[2] * 16];
                info.tinted = true;
                info
            },
        );
        assert_eq!(calls, vec![[4, 5, 6]]);
        assert_eq!(tinted.quad_count(), 6);
        assert!(
            tinted
                .opaque
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == [64, 80, 96])
        );
        assert!(
            tinted
                .opaque
                .vertices
                .iter()
                .all(|v| v.flags() & FLAG_TINTED != 0)
        );
    }

    fn liquid_column_info(height: u8, texture_layer: u16) -> BlockRenderInfo {
        let mut model = BoxModel::new().with_uv_crop(0, 0);
        assert!(model.push(ModelBox::from_bounds(0, 0, 0, 16, height, 16)));
        BlockRenderInfo {
            shape: BlockShape::Boxes(model),
            ..BlockRenderInfo::uniform(
                BlockRenderLayer::Translucent,
                texture_layer,
                [44, 110, 200],
                true,
                0,
            )
        }
    }

    fn column_storage(cells: &[(usize, usize, usize, u16)]) -> PalettedStorage {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        for &(x, y, z, palette_index) in cells {
            indices[yzx_index(x, y, z)] = palette_index;
        }
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 3,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(1),
                PaletteEntry::Runtime(2),
                PaletteEntry::Runtime(3),
                PaletteEntry::Runtime(4),
            ],
            indices,
        }
    }

    #[test]
    fn adjacent_and_stacked_liquid_columns_cull_internal_faces() {
        // Heights: runtime 1 = 16, 2 = 12, 3 = 6, 4 = 16 but different texture.
        let resolver = |entry: &PaletteEntry| match entry {
            PaletteEntry::Runtime(1) => liquid_column_info(16, 2),
            PaletteEntry::Runtime(2) => liquid_column_info(12, 2),
            PaletteEntry::Runtime(3) => liquid_column_info(6, 2),
            PaletteEntry::Runtime(4) => liquid_column_info(16, 7),
            _ => BlockRenderInfo::AIR,
        };

        let horizontal = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 1), (3, 2, 2, 1)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        assert_eq!(horizontal.translucent.indices.len() / 6, 10);
        assert!(horizontal.opaque.vertices.is_empty());

        let vertical = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 1), (2, 3, 2, 1)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        assert_eq!(vertical.translucent.indices.len() / 6, 10);
        assert_eq!(
            vertical
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .count(),
            4
        );
        assert_eq!(
            vertical
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Down)
                .count(),
            4
        );
    }

    #[test]
    fn mixed_liquid_heights_keep_taller_exposed_strip_and_full_tile_uv() {
        let resolver = |entry: &PaletteEntry| match entry {
            PaletteEntry::Runtime(1) => liquid_column_info(16, 2),
            PaletteEntry::Runtime(2) => liquid_column_info(12, 2),
            PaletteEntry::Runtime(3) => liquid_column_info(6, 2),
            PaletteEntry::Runtime(4) => liquid_column_info(16, 7),
            _ => BlockRenderInfo::AIR,
        };

        let tall_short = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 1), (3, 2, 2, 2)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        // Tall column keeps its 6 faces (the shared east face remains visible
        // above the short surface); the short column drops its covered west
        // face -> 11 quads.
        assert_eq!(tall_short.translucent.indices.len() / 6, 11);
        assert!(
            tall_short
                .translucent
                .vertices
                .iter()
                .any(|v| v.face() == Face::East)
        );
        assert!(
            tall_short
                .translucent
                .vertices
                .iter()
                .all(|v| (v.u_crop(), v.v_crop()) == (0, 0))
        );

        let short_tall = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 2), (3, 2, 2, 1)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        assert_eq!(short_tall.translucent.indices.len() / 6, 11);

        let different_material = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 1), (3, 2, 2, 4)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        assert_eq!(different_material.translucent.indices.len() / 6, 12);

        let stepped = mesh_subchunk(
            &column_storage(&[(2, 2, 2, 3), (3, 2, 2, 2)]),
            SubChunkNeighbors::default(),
            resolver,
        );
        // Short (6) drops its covered side against taller (12); taller (12)
        // keeps its side because the shorter neighbor does not reach its top
        // -> 11 quads.
        assert_eq!(stepped.translucent.indices.len() / 6, 11);
    }

    #[test]
    fn oversized_model_boxes_are_clamped_before_uv_cropping() {
        let mut model = BoxModel::new();
        assert!(model.push(ModelBox {
            min: [0, 0, 0],
            max: [16, 200, 16],
        }));
        assert_eq!(model.boxes()[0], ModelBox::FULL);
        for inverted in [false, true] {
            let _ = uv_crop_for_axis(0, 200, inverted);
            let _ = uv_crop_for_axis(200, 200, inverted);
            let _ = uv_crop_for_axis(20, 5, inverted);
        }
    }
}
