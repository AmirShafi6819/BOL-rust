//! Bounded decoded server-chunk store and neighbor-aware scene meshing
//! (`M2-003`).
//!
//! Decoded `ChunkColumn`s from streamed `LevelChunk` packets are retained in a
//! FIFO [`ServerChunkStore`] bounded by both column count and estimated decoded
//! bytes. [`ServerChunkStore::mesh_scene`] converts a bounded, camera-centered
//! window of stored columns into world-placed, neighbor-aware
//! [`PlacedSubChunk`] meshes using the runtime [`BlockVisuals`]. Both meshing
//! work and generated mesh bytes are budgeted so hostile or dense chunks cannot
//! exhaust memory, and the renderer advances scene meshing through bounded
//! per-frame [`SceneMeshJob`] steps.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bol_mesh::PackedChunkVertex;
use bol_mesh::mesher::{
    BlockRenderLayer, BlockShape, ModelBox, SubChunkMesh, SubChunkNeighbors,
    mesh_subchunk_with_tint,
};
use bol_protocol::{UBlockPos, UpdateBlock};
use bol_render::renderer::PlacedSubChunk;
use bol_world::ChunkColumn;
use bol_world::subchunk::{PaletteEntry, PalettedStorage, SUBCHUNK_VOLUME, yzx_index};

use crate::biome_tint::biome_colors;
use crate::block_registry::BlockVisuals;

/// Maximum decoded server chunk columns retained in memory.
pub(crate) const MAX_STORED_SERVER_CHUNKS: usize = 4096;
/// Maximum estimated decoded bytes retained across stored server chunks.
pub(crate) const MAX_STORED_SERVER_CHUNK_BYTES: usize = 128 * 1024 * 1024;
/// Horizontal chunk radius around the camera considered for scene meshing.
pub(crate) const MAX_SCENE_HORIZONTAL_RADIUS_CHUNKS: i32 = 4;
/// Vertical section radius around the camera considered for scene meshing.
pub(crate) const MAX_SCENE_VERTICAL_RADIUS_SECTIONS: i32 = 4;
/// Maximum estimated CPU/GPU mesh bytes generated for one server scene upload.
pub(crate) const MAX_SCENE_MESH_BYTES: usize = 64 * 1024 * 1024;

/// Budgets applied while meshing a server scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SceneMeshLimits {
    pub(crate) horizontal_radius_chunks: i32,
    pub(crate) vertical_radius_sections: i32,
    pub(crate) max_mesh_bytes: usize,
}

impl Default for SceneMeshLimits {
    fn default() -> Self {
        Self {
            horizontal_radius_chunks: MAX_SCENE_HORIZONTAL_RADIUS_CHUNKS,
            vertical_radius_sections: MAX_SCENE_VERTICAL_RADIUS_SECTIONS,
            max_mesh_bytes: MAX_SCENE_MESH_BYTES,
        }
    }
}

/// One subchunk selected for scene meshing, ordered nearest-first.
#[derive(Debug, Clone, Copy)]
struct SceneCandidate {
    cx: i32,
    cz: i32,
    sy: i8,
    distance_sq: f64,
}

/// Result of meshing the bounded camera-centered server scene window.
#[derive(Debug)]
pub(crate) struct MeshedServerScene {
    /// Non-empty placed subchunks in deterministic nearest-first order.
    pub(crate) entries: Vec<PlacedSubChunk>,
    /// Estimated vertex + index bytes across `entries`.
    pub(crate) mesh_bytes: usize,
    /// Number of stored subchunks inside the camera-centered window.
    pub(crate) candidate_subchunks: usize,
    /// Number of candidate subchunks processed before stopping.
    pub(crate) processed_candidates: usize,
    /// Whether a candidate/subchunk/byte budget stopped meshing early.
    pub(crate) truncated: bool,
}

/// Resumable scene meshing state advanced by
/// [`ServerChunkStore::step_scene_mesh`].
#[derive(Debug)]
pub(crate) struct SceneMeshJob {
    candidates: Vec<SceneCandidate>,
    next: usize,
    entries: Vec<PlacedSubChunk>,
    mesh_bytes: usize,
    processed_candidates: usize,
    truncated: bool,
    limits: SceneMeshLimits,
}

impl SceneMeshJob {
    /// Whether the job has finished (completed or stopped at a budget).
    pub(crate) fn is_done(&self) -> bool {
        self.next >= self.candidates.len() || self.truncated
    }

    /// Consumes the job into its meshed scene result.
    pub(crate) fn into_result(self) -> MeshedServerScene {
        MeshedServerScene {
            entries: self.entries,
            mesh_bytes: self.mesh_bytes,
            candidate_subchunks: self.candidates.len(),
            processed_candidates: self.processed_candidates,
            truncated: self.truncated,
        }
    }
}

impl MeshedServerScene {
    /// Estimated vertex + index bytes of one subchunk mesh.
    fn mesh_bytes(mesh: &SubChunkMesh) -> usize {
        [&mesh.opaque, &mesh.cutout, &mesh.translucent]
            .into_iter()
            .map(|buffer| {
                buffer.vertices.len() * std::mem::size_of::<PackedChunkVertex>()
                    + buffer.indices.len() * std::mem::size_of::<u32>()
            })
            .sum()
    }
}

/// Bounded FIFO store of decoded server chunk columns.
///
/// Both column count and estimated decoded bytes are budgeted so tiny network
/// payloads that expand into full paletted/biome columns cannot exhaust memory.
pub(crate) struct ServerChunkStore {
    max_columns: usize,
    max_bytes: usize,
    columns: BTreeMap<[i32; 2], ChunkColumn>,
    order: VecDeque<[i32; 2]>,
    bytes: usize,
}

impl ServerChunkStore {
    pub(crate) fn new() -> Self {
        Self::with_limits(MAX_STORED_SERVER_CHUNKS, MAX_STORED_SERVER_CHUNK_BYTES)
    }

    pub(crate) fn with_limits(max_columns: usize, max_bytes: usize) -> Self {
        Self {
            max_columns,
            max_bytes,
            columns: BTreeMap::new(),
            order: VecDeque::new(),
            bytes: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.columns.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn clear(&mut self) {
        self.columns.clear();
        self.order.clear();
        self.bytes = 0;
    }

    pub(crate) fn insert(&mut self, position: [i32; 2], column: ChunkColumn) {
        let column_bytes = column.estimated_bytes();
        if self.max_columns == 0 || column_bytes > self.max_bytes {
            return;
        }
        if let Some(previous) = self.columns.remove(&position) {
            self.bytes = self.bytes.saturating_sub(previous.estimated_bytes());
            self.order.retain(|entry| *entry != position);
        }
        while !self.columns.is_empty()
            && (self.columns.len() >= self.max_columns
                || self.bytes.saturating_add(column_bytes) > self.max_bytes)
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(previous) = self.columns.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(previous.estimated_bytes());
            }
        }
        self.order.push_back(position);
        self.columns.insert(position, column);
        self.bytes = self.bytes.saturating_add(column_bytes);
    }

    fn storage_at(&self, cx: i32, cz: i32, sy: i8) -> Option<&PalettedStorage> {
        self.columns
            .get(&[cx, cz])?
            .subchunks
            .get(&sy)?
            .layers
            .first()
    }

    /// Whether the chunk column containing the block coordinates is loaded.
    pub(crate) fn has_column_at(&self, x: i32, z: i32) -> bool {
        self.columns
            .contains_key(&[x.div_euclid(16), z.div_euclid(16)])
    }

    /// Returns the layer-0 palette entry at world block coordinates.
    pub(crate) fn block_entry(&self, x: i32, y: i32, z: i32) -> Option<&PaletteEntry> {
        let cx = x.div_euclid(16);
        let cz = z.div_euclid(16);
        let sy = i8::try_from(y.div_euclid(16)).ok()?;
        let storage = self.storage_at(cx, cz, sy)?;
        storage.get(
            x.rem_euclid(16) as usize,
            y.rem_euclid(16) as usize,
            z.rem_euclid(16) as usize,
        )
    }

    /// Returns the network runtime ID at world block coordinates, when a
    /// loaded runtime palette entry exists there.
    pub(crate) fn block_runtime_id(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        match self.block_entry(x, y, z)? {
            PaletteEntry::Runtime(id) => Some(*id as u32),
            PaletteEntry::Persistent(_) => None,
        }
    }

    /// Applies one `UpdateBlock` packet to the stored chunks.
    ///
    /// Returns `Ok(false)` when the target chunk/section/layer is not loaded
    /// and an error when the packet asks for an unsupported layer.
    pub(crate) fn apply_update_block(
        &mut self,
        packet: &UpdateBlock,
    ) -> Result<bool, &'static str> {
        let layer = usize::try_from(packet.layer).map_err(|_| "update layer out of range")?;
        if layer > 1 {
            return Err("update layer out of range");
        }
        self.set_block(
            packet.position.x,
            packet.position.y,
            packet.position.z,
            layer,
            packet.new_block_runtime_id as i32,
        )
    }

    /// Sets a runtime block state in a loaded chunk layer. Returns `Ok(false)`
    /// when the target chunk, section, or layer is not loaded.
    pub(crate) fn set_block(
        &mut self,
        world_x: i32,
        world_y: i32,
        world_z: i32,
        layer: usize,
        runtime_id: i32,
    ) -> Result<bool, &'static str> {
        let cx = world_x.div_euclid(16);
        let cz = world_z.div_euclid(16);
        let Ok(sy) = i8::try_from(world_y.div_euclid(16)) else {
            return Ok(false);
        };
        let Some(column) = self.columns.get_mut(&[cx, cz]) else {
            return Ok(false);
        };
        let Some(subchunk) = column.subchunks.get_mut(&sy) else {
            return Ok(false);
        };
        let Some(storage) = subchunk.layers.get_mut(layer) else {
            return Ok(false);
        };
        let old_len = storage.palette.len();
        set_storage_runtime_block(
            storage,
            world_x.rem_euclid(16) as usize,
            world_y.rem_euclid(16) as usize,
            world_z.rem_euclid(16) as usize,
            runtime_id,
        )?;
        let growth =
            storage.palette.len().saturating_sub(old_len) * std::mem::size_of::<PaletteEntry>();
        self.bytes = self.bytes.saturating_add(growth);
        while self.bytes > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(previous) = self.columns.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(previous.estimated_bytes());
            }
        }
        Ok(true)
    }

    /// Meshes a bounded, camera-centered window of stored subchunks with all
    /// six neighbor references resolved against the stored columns.
    ///
    /// Candidates are limited to `horizontal_radius_chunks` columns and
    /// `vertical_radius_sections` sections around the camera section and
    /// visited nearest-first. All window candidates are processed unless the
    /// next mesh would exceed `max_mesh_bytes`; the result marks truncation
    /// when the byte budget stopped before the window finished.
    #[cfg(test)]
    pub(crate) fn mesh_scene(
        &self,
        visuals: &BlockVisuals,
        camera_position: [f32; 3],
    ) -> MeshedServerScene {
        self.mesh_scene_with_limits(visuals, camera_position, SceneMeshLimits::default())
    }

    #[cfg(test)]
    pub(crate) fn mesh_scene_with_limits(
        &self,
        visuals: &BlockVisuals,
        camera_position: [f32; 3],
        limits: SceneMeshLimits,
    ) -> MeshedServerScene {
        let mut job = self.start_scene_mesh(camera_position, limits);
        self.step_scene_mesh(visuals, &mut job, usize::MAX, Duration::from_secs(86_400));
        job.into_result()
    }

    /// Creates a resumable meshing job for the current camera-centered window.
    pub(crate) fn start_scene_mesh(
        &self,
        camera_position: [f32; 3],
        limits: SceneMeshLimits,
    ) -> SceneMeshJob {
        let candidates = self.collect_scene_candidates(camera_position, limits);
        SceneMeshJob {
            candidates,
            next: 0,
            entries: Vec::new(),
            mesh_bytes: 0,
            processed_candidates: 0,
            truncated: false,
            limits,
        }
    }

    /// Advances `job` by at most `max_candidates` candidates and roughly
    /// `max_duration` (always processing at least one candidate per call).
    /// Returns `true` when the job is complete or stopped at a budget.
    pub(crate) fn step_scene_mesh(
        &self,
        visuals: &BlockVisuals,
        job: &mut SceneMeshJob,
        max_candidates: usize,
        max_duration: Duration,
    ) -> bool {
        let started = Instant::now();
        let mut processed_this_call = 0usize;
        while !job.is_done() {
            if processed_this_call > 0
                && (started.elapsed() >= max_duration || processed_this_call >= max_candidates)
            {
                break;
            }
            let candidate = job.candidates[job.next];
            job.next += 1;
            job.processed_candidates += 1;
            processed_this_call += 1;
            let Some(placed) =
                self.mesh_scene_candidate(visuals, candidate.cx, candidate.cz, candidate.sy)
            else {
                continue;
            };
            let bytes = MeshedServerScene::mesh_bytes(&placed.mesh);
            if job.mesh_bytes.saturating_add(bytes) > job.limits.max_mesh_bytes {
                job.truncated = true;
                break;
            }
            job.mesh_bytes += bytes;
            job.entries.push(placed);
        }
        job.is_done()
    }

    fn collect_scene_candidates(
        &self,
        camera_position: [f32; 3],
        limits: SceneMeshLimits,
    ) -> Vec<SceneCandidate> {
        let camera_position = if camera_position
            .iter()
            .all(|coordinate| coordinate.is_finite())
        {
            camera_position
        } else {
            [0.0, 64.0, 0.0]
        };
        let camera_cx = (camera_position[0] / 16.0).floor() as i32;
        let camera_cz = (camera_position[2] / 16.0).floor() as i32;
        let camera_sy = (camera_position[1] / 16.0).floor() as i32;
        let horizontal_radius = limits.horizontal_radius_chunks.max(0);
        let vertical_radius = limits.vertical_radius_sections.max(0);
        let mut candidates = Vec::new();
        for (&[cx, cz], column) in &self.columns {
            let dx = cx.saturating_sub(camera_cx);
            let dz = cz.saturating_sub(camera_cz);
            if dx.saturating_abs() > horizontal_radius || dz.saturating_abs() > horizontal_radius {
                continue;
            }
            for &sy in column.subchunks.keys() {
                let section_y = i32::from(sy);
                if section_y.saturating_sub(camera_sy).saturating_abs() > vertical_radius {
                    continue;
                }
                let center_x = f64::from(cx) * 16.0 + 8.0;
                let center_y = f64::from(sy) * 16.0 + 8.0;
                let center_z = f64::from(cz) * 16.0 + 8.0;
                let offset_x = center_x - f64::from(camera_position[0]);
                let offset_y = center_y - f64::from(camera_position[1]);
                let offset_z = center_z - f64::from(camera_position[2]);
                let distance_sq = offset_x * offset_x + offset_y * offset_y + offset_z * offset_z;
                candidates.push(SceneCandidate {
                    cx,
                    cz,
                    sy,
                    distance_sq,
                });
            }
        }
        candidates.sort_by(|left, right| {
            left.distance_sq
                .total_cmp(&right.distance_sq)
                .then_with(|| left.cx.cmp(&right.cx))
                .then_with(|| left.cz.cmp(&right.cz))
                .then_with(|| left.sy.cmp(&right.sy))
        });
        candidates
    }

    fn mesh_scene_candidate(
        &self,
        visuals: &BlockVisuals,
        cx: i32,
        cz: i32,
        sy: i8,
    ) -> Option<PlacedSubChunk> {
        let storage = self.storage_at(cx, cz, sy)?;
        let neighbors = SubChunkNeighbors {
            down: sy
                .checked_sub(1)
                .and_then(|neighbor_y| self.storage_at(cx, cz, neighbor_y)),
            up: sy
                .checked_add(1)
                .and_then(|neighbor_y| self.storage_at(cx, cz, neighbor_y)),
            north: cz
                .checked_sub(1)
                .and_then(|neighbor_z| self.storage_at(cx, neighbor_z, sy)),
            south: cz
                .checked_add(1)
                .and_then(|neighbor_z| self.storage_at(cx, neighbor_z, sy)),
            west: cx
                .checked_sub(1)
                .and_then(|neighbor_x| self.storage_at(neighbor_x, cz, sy)),
            east: cx
                .checked_add(1)
                .and_then(|neighbor_x| self.storage_at(neighbor_x, cz, sy)),
        };
        let data3d = self
            .columns
            .get(&[cx, cz])
            .and_then(|column| column.data3d.as_ref());
        let base_world_y = i32::from(sy) * 16;
        let mesh = mesh_subchunk_with_tint(
            storage,
            neighbors,
            |entry| visuals.resolve(entry),
            |entry, local, base| {
                let Some(biome) = data3d.and_then(|data| {
                    data.biome(
                        usize::from(local[0]),
                        base_world_y + i32::from(local[1]),
                        usize::from(local[2]),
                    )
                }) else {
                    return base;
                };
                visuals.apply_biome_tint(entry, base, biome_colors(biome))
            },
        );
        if mesh.opaque.vertices.is_empty()
            && mesh.cutout.vertices.is_empty()
            && mesh.translucent.vertices.is_empty()
        {
            return None;
        }
        Some(PlacedSubChunk {
            origin: [cx as f32 * 16.0, sy as f32 * 16.0, cz as f32 * 16.0],
            mesh,
        })
    }
}

/// Blocks without a collision box that the registry still renders as cubes.
fn is_passable(name: &str) -> bool {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        short,
        "water"
            | "flowing_water"
            | "lava"
            | "flowing_lava"
            | "bubble_column"
            | "ladder"
            | "vine"
            | "fire"
            | "soul_fire"
            | "lever"
            | "redstone_wire"
            | "trip_wire"
            | "portal"
            | "end_portal"
    ) || short == "torch"
        || short.ends_with("_torch")
        || short.starts_with("colored_torch_")
        || short == "rail"
        || short.ends_with("_rail")
        || short.ends_with("_button")
        || short.ends_with("_sign")
        || short.ends_with("_vines")
        || short.ends_with("_vine")
}

/// Read-only world view over the bounded server chunk store and active block
/// visuals, providing block queries, raycasting, and collision sampling for
/// player physics and block interaction.
pub(crate) struct ServerWorldView<'a> {
    store: &'a ServerChunkStore,
    visuals: &'a BlockVisuals,
}

impl<'a> ServerWorldView<'a> {
    pub(crate) fn new(store: &'a ServerChunkStore, visuals: &'a BlockVisuals) -> Self {
        Self { store, visuals }
    }

    /// Block identifier name at world coordinates, when loaded.
    pub(crate) fn block_name(&self, x: i32, y: i32, z: i32) -> Option<&str> {
        let entry = self.store.block_entry(x, y, z)?;
        self.visuals.block_name(entry)
    }

    /// Network runtime ID at world coordinates, when a runtime entry exists.
    pub(crate) fn block_runtime_id(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        self.store.block_runtime_id(x, y, z)
    }

    /// Collision boxes of one block, in 1/16-block units. Empty for air,
    /// liquids, plants, and other blocks a player passes through.
    fn block_boxes(&self, x: i32, y: i32, z: i32) -> Vec<ModelBox> {
        let Some(entry) = self.store.block_entry(x, y, z) else {
            return Vec::new();
        };
        let info = self.visuals.resolve(entry);
        if info.layer == BlockRenderLayer::Air
            || self.visuals.block_name(entry).is_some_and(is_passable)
        {
            return Vec::new();
        }
        match info.shape {
            BlockShape::Cube | BlockShape::Fence | BlockShape::Pane => vec![ModelBox::FULL],
            BlockShape::Cross => Vec::new(),
            BlockShape::Boxes(model) => model.boxes().to_vec(),
        }
    }

    /// Whether the block has any collision box.
    #[cfg(test)]
    fn is_solid(&self, x: i32, y: i32, z: i32) -> bool {
        !self.block_boxes(x, y, z).is_empty()
    }

    /// Whether the crosshair can select the block: anything but air and
    /// liquids, including plants and glass.
    pub(crate) fn is_targetable(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(entry) = self.store.block_entry(x, y, z) else {
            return false;
        };
        self.visuals.resolve(entry).layer != BlockRenderLayer::Air && !self.is_liquid_at(x, y, z)
    }

    fn is_liquid_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.is_water_at(x, y, z)
            || matches!(
                self.block_name(x, y, z)
                    .map(|name| name.strip_prefix("minecraft:").unwrap_or(name)),
                Some("lava" | "flowing_lava")
            )
    }

    /// Whether the block at world coordinates is air (including air variants).
    pub(crate) fn is_air(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(entry) = self.store.block_entry(x, y, z) else {
            return false;
        };
        self.visuals.is_air(entry)
    }

    /// Whether the block at world coordinates is water.
    pub(crate) fn is_water_at(&self, x: i32, y: i32, z: i32) -> bool {
        matches!(
            self.block_name(x, y, z)
                .map(|name| name.strip_prefix("minecraft:").unwrap_or(name)),
            Some("water" | "flowing_water" | "bubble_column")
        )
    }

    /// Whether the block at world coordinates is climbable (ladder/vine/scaffolding).
    pub(crate) fn is_climbable_at(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(name) = self.block_name(x, y, z) else {
            return false;
        };
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        matches!(short, "ladder" | "vine" | "scaffolding")
            || short.ends_with("_vine")
            || short.ends_with("_vines")
    }

    /// Returns shape-accurate collision AABBs intersecting the broadphase box.
    pub(crate) fn collision_aabbs(
        &self,
        min: bol_physics::Vec3f,
        max: bol_physics::Vec3f,
    ) -> Vec<bol_physics::Aabb> {
        if ![min.x, min.y, min.z, max.x, max.y, max.z]
            .iter()
            .all(|value| value.is_finite())
        {
            return Vec::new();
        }
        let x0 = min.x.floor() as i32;
        let x1 = max.x.ceil() as i32;
        let y0 = min.y.floor() as i32;
        let y1 = max.y.ceil() as i32;
        let z0 = min.z.floor() as i32;
        let z1 = max.z.ceil() as i32;
        let mut out = Vec::new();
        for y in y0..=y1 {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    for model_box in self.block_boxes(x, y, z) {
                        let corner = |sixteenths: [u8; 3]| {
                            bol_physics::Vec3f::new(
                                x as f32 + f32::from(sixteenths[0]) / 16.0,
                                y as f32 + f32::from(sixteenths[1]) / 16.0,
                                z as f32 + f32::from(sixteenths[2]) / 16.0,
                            )
                        };
                        out.push(bol_physics::Aabb::new(
                            corner(model_box.min),
                            corner(model_box.max),
                        ));
                    }
                }
            }
        }
        out
    }

    /// Casts a ray from `origin` in the Bedrock look direction described by
    /// `yaw_deg` and `pitch_deg` (Bedrock degrees: yaw `0` faces `+Z` and
    /// positive pitch looks down) and returns the first targetable block hit within
    /// `max_distance`, together with the hit face (`0` down, `1` up, `2`
    /// north, `3` south, `4` west, `5` east) and runtime ID.
    pub(crate) fn raycast_block(
        &self,
        origin: [f32; 3],
        yaw_deg: f32,
        pitch_deg: f32,
        max_distance: f32,
    ) -> Option<(UBlockPos, i32, u32)> {
        if !origin.iter().all(|value| value.is_finite())
            || !yaw_deg.is_finite()
            || !pitch_deg.is_finite()
            || !max_distance.is_finite()
            || max_distance < 0.0
            || origin
                .iter()
                .any(|v| v.abs() > bol_physics::MAX_CORRECTION_COORDINATE)
        {
            return None;
        }
        let yaw = yaw_deg.to_radians();
        let pitch = pitch_deg.to_radians();
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        let (sin_pitch, cos_pitch) = pitch.sin_cos();
        // Snap trigonometric roundoff before computing both the first and later crossings.
        let dir = [-sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch]
            .map(|v| if v.abs() < f32::EPSILON { 0.0 } else { v });
        if dir.iter().all(|value| value.abs() < f32::EPSILON) {
            return None;
        }

        let mut x = origin[0].floor() as i32;
        let mut y = origin[1].floor() as i32;
        let mut z = origin[2].floor() as i32;

        let step_x = if dir[0] > 0.0 { 1 } else { -1 };
        let step_y = if dir[1] > 0.0 { 1 } else { -1 };
        let step_z = if dir[2] > 0.0 { 1 } else { -1 };

        let t_delta_x = if dir[0].abs() < f32::EPSILON {
            f32::INFINITY
        } else {
            (1.0 / dir[0]).abs()
        };
        let t_delta_y = if dir[1].abs() < f32::EPSILON {
            f32::INFINITY
        } else {
            (1.0 / dir[1]).abs()
        };
        let t_delta_z = if dir[2].abs() < f32::EPSILON {
            f32::INFINITY
        } else {
            (1.0 / dir[2]).abs()
        };

        let mut t_max_x = if dir[0] > 0.0 {
            ((x + 1) as f32 - origin[0]) / dir[0]
        } else if dir[0] < 0.0 {
            (origin[0] - x as f32) / -dir[0]
        } else {
            f32::INFINITY
        };
        let mut t_max_y = if dir[1] > 0.0 {
            ((y + 1) as f32 - origin[1]) / dir[1]
        } else if dir[1] < 0.0 {
            (origin[1] - y as f32) / -dir[1]
        } else {
            f32::INFINITY
        };
        let mut t_max_z = if dir[2] > 0.0 {
            ((z + 1) as f32 - origin[2]) / dir[2]
        } else if dir[2] < 0.0 {
            (origin[2] - z as f32) / -dir[2]
        } else {
            f32::INFINITY
        };

        let mut distance = 0.0_f32;
        let mut last_face = 1;
        loop {
            if distance > max_distance {
                return None;
            }
            if self.is_targetable(x, y, z) {
                let runtime_id = self.block_runtime_id(x, y, z).unwrap_or(0);
                return Some((UBlockPos::new(x, y, z), last_face, runtime_id));
            }
            if t_max_x <= t_max_y && t_max_x <= t_max_z {
                x = x.saturating_add(step_x);
                distance = t_max_x;
                t_max_x += t_delta_x;
                last_face = if step_x > 0 { 4 } else { 5 };
            } else if t_max_y <= t_max_z {
                y = y.saturating_add(step_y);
                distance = t_max_y;
                t_max_y += t_delta_y;
                last_face = if step_y > 0 { 0 } else { 1 };
            } else {
                z = z.saturating_add(step_z);
                distance = t_max_z;
                t_max_z += t_delta_z;
                last_face = if step_z > 0 { 2 } else { 3 };
            }
            if !distance.is_finite() {
                return None;
            }
        }
    }
}

impl bol_physics::BlockWorld for ServerWorldView<'_> {
    fn colliders(
        &self,
        min: bol_physics::Vec3f,
        max: bol_physics::Vec3f,
    ) -> Vec<bol_physics::Aabb> {
        self.collision_aabbs(min, max)
    }

    fn is_in_water(&self, position: bol_physics::Vec3f) -> bool {
        let (x, y, z) = (
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        );
        if !self.is_water_at(x, y, z) {
            return false;
        }
        let Some(entry) = self.store.block_entry(x, y, z) else {
            return false;
        };
        match self.visuals.resolve(entry).shape {
            BlockShape::Boxes(model) => model
                .boxes()
                .iter()
                .any(|b| (position.y - y as f32) * 16.0 < f32::from(b.max[1])),
            _ => true,
        }
    }

    fn is_climbable(&self, position: bol_physics::Vec3f) -> bool {
        self.is_climbable_at(
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        )
    }
}

/// Updates one block inside a runtime paletted storage, growing the palette
/// and widening `bits_per_block` when needed. Returns an error for malformed
/// storage or persistent (non-runtime) layers.
pub(crate) fn set_storage_runtime_block(
    storage: &mut PalettedStorage,
    x: usize,
    y: usize,
    z: usize,
    runtime_id: i32,
) -> Result<(), &'static str> {
    if x >= 16 || y >= 16 || z >= 16 {
        return Err("local block coordinate out of range");
    }
    if !storage.is_runtime {
        return Err("persistent storage layer cannot store runtime ids");
    }
    if storage.indices.len() != SUBCHUNK_VOLUME {
        return Err("storage index count is not 4096");
    }
    let palette_index = match storage
        .palette
        .iter()
        .position(|entry| matches!(entry, PaletteEntry::Runtime(id) if *id == runtime_id))
    {
        Some(index) => index,
        None => {
            if storage.palette.len() >= SUBCHUNK_VOLUME {
                // Exclude the replaced cell so even 4096 unique cells can change.
                let mut used = [false; SUBCHUNK_VOLUME];
                let target = yzx_index(x, y, z);
                for (cell, &index) in storage.indices.iter().enumerate() {
                    if cell != target {
                        *used
                            .get_mut(usize::from(index))
                            .ok_or("invalid palette index")? = true;
                    }
                }
                let free = used.iter().position(|v| !*v).ok_or("palette is full")?;
                storage.palette[free] = PaletteEntry::Runtime(runtime_id);
                storage.indices[target] = free as u16;
                return Ok(());
            }
            storage.palette.push(PaletteEntry::Runtime(runtime_id));
            storage.palette.len() - 1
        }
    };
    let required_bpb = bits_for_palette_len(storage.palette.len());
    if required_bpb > storage.bits_per_block {
        storage.bits_per_block = required_bpb;
    }
    let feature_index = yzx_index(x, y, z);
    storage.indices[feature_index] =
        u16::try_from(palette_index).map_err(|_| "palette index overflow")?;
    Ok(())
}

fn bits_for_palette_len(len: usize) -> u8 {
    if len <= 1 {
        0
    } else if len == 2 {
        1
    } else if len <= 4 {
        2
    } else if len <= 8 {
        3
    } else if len <= 16 {
        4
    } else if len <= 32 {
        5
    } else if len <= 64 {
        6
    } else if len <= 256 {
        8
    } else {
        16
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_core::{ChunkPos, DimensionId};
    use bol_mesh::vertex::Face;
    use bol_render::atlas::TILE_STONE;
    use bol_session::StartGame;
    use bol_world::subchunk::{PaletteEntry, SUBCHUNK_VOLUME, SubChunk, yzx_index};
    use bol_world::{CHUNK_VERSION_1_21_40, ChunkColumn};

    const VANILLA_AIR: i32 = 11_996;
    const VANILLA_STONE: i32 = 2_403;
    const VANILLA_LEAVES: i32 = 2_623;
    const VANILLA_WATER: i32 = 8_785;

    fn test_column(x: i32, z: i32) -> ChunkColumn {
        ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(x, z),
            DimensionId::Overworld,
        )
        .unwrap()
    }

    fn visuals() -> BlockVisuals {
        BlockVisuals::from_start_game(&StartGame::default(), None)
    }

    fn storage_with_block(x: usize, y: usize, z: usize, runtime_id: i32) -> PalettedStorage {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(x, y, z)] = 1;
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![
                PaletteEntry::Runtime(VANILLA_AIR),
                PaletteEntry::Runtime(runtime_id),
            ],
            indices,
        }
    }

    fn column_with_storage(cx: i32, cz: i32, sy: i8, storage: PalettedStorage) -> ChunkColumn {
        let mut column = test_column(cx, cz);
        column
            .set_subchunk(
                sy,
                SubChunk {
                    version: 8,
                    subchunk_y: None,
                    layers: vec![storage],
                },
            )
            .unwrap();
        column
    }

    #[test]
    fn shallow_water_does_not_submerge_entire_block() {
        use bol_physics::{BlockWorld as _, Vec3f};
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, -1, storage_with_block(0, 15, 0, VANILLA_WATER + 7)),
        );
        let view = ServerWorldView::new(&store, &visuals);
        assert!(view.is_in_water(Vec3f::new(0.5, -0.99, 0.5)));
        assert!(!view.is_in_water(Vec3f::new(0.5, -0.1, 0.5)));
    }

    #[test]
    fn vertical_ray_on_integer_boundary_does_not_step_sideways() {
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 0, storage_with_block(1, 0, 1, VANILLA_STONE)),
        );
        let view = ServerWorldView::new(&store, &visuals);
        assert!(view.raycast_block([1.5, 2., 1.], 0., 90., 5.).is_some());
        assert!(
            view.raycast_block([f32::MAX, 0., 0.], -90., 0., 5.)
                .is_none()
        );
    }

    #[test]
    fn palette_growth_is_accounted_and_evicts_oldest() {
        let column = column_with_storage(1, 0, 0, storage_with_block(0, 0, 0, VANILLA_STONE));
        let size = column.estimated_bytes();
        let mut store = ServerChunkStore::with_limits(3, size * 2);
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 0, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        store.insert([1, 0], column);
        assert!(store.set_block(16, 0, 0, 0, VANILLA_WATER).unwrap());
        assert!(!store.has_column_at(0, 0));
        assert_eq!(store.bytes(), store.columns[&[1, 0]].estimated_bytes());
        store.set_block(16, 0, 0, 0, VANILLA_STONE).unwrap();
        assert_eq!(store.bytes(), size + std::mem::size_of::<PaletteEntry>());
    }

    #[test]
    fn full_palette_can_replace_one_unique_cell() {
        let mut s = PalettedStorage {
            bits_per_block: 16,
            is_runtime: true,
            palette: (0..4096).map(PaletteEntry::Runtime).collect(),
            indices: (0..4096).collect(),
        };
        set_storage_runtime_block(&mut s, 1, 2, 3, 9999).unwrap();
        assert_eq!(s.get(1, 2, 3), Some(&PaletteEntry::Runtime(9999)));
        assert_eq!(s.palette.len(), 4096);
        assert_eq!(s.get(0, 0, 0), Some(&PaletteEntry::Runtime(0)));
    }

    #[test]
    fn unstoreable_columns_do_not_evict_loaded_terrain() {
        let size = test_column(0, 0).estimated_bytes();
        let mut store = ServerChunkStore::with_limits(1, size);
        store.insert([0, 0], test_column(0, 0));
        store.insert(
            [1, 0],
            column_with_storage(1, 0, 0, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        assert!(store.has_column_at(0, 0));
        assert_eq!(store.bytes(), size);
        let mut disabled = ServerChunkStore::with_limits(0, size);
        disabled.insert([0, 0], test_column(0, 0));
        assert!(disabled.is_empty());
    }

    #[test]
    fn server_chunk_store_evicts_fifo_by_insertion_order_and_byte_budget() {
        let sample = test_column(0, 0).estimated_bytes();
        let mut store = ServerChunkStore::with_limits(4096, sample * 2);
        store.insert([10, 10], test_column(10, 10));
        store.insert([-5, 3], test_column(-5, 3));
        assert_eq!(store.len(), 2);
        assert_eq!(store.bytes(), sample * 2);
        store.insert([0, 0], test_column(0, 0));
        assert_eq!(store.len(), 2);
        assert_eq!(store.bytes(), sample * 2);
        assert!(!store.columns.contains_key(&[10, 10]));
        assert!(store.columns.contains_key(&[-5, 3]));
        assert!(store.columns.contains_key(&[0, 0]));
        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.bytes(), 0);
    }

    #[test]
    fn server_chunk_store_enforces_count_cap_and_refreshes_replaced_position() {
        let sample = test_column(0, 0).estimated_bytes();
        let mut store = ServerChunkStore::with_limits(2, sample * 100);
        store.insert([1, 1], test_column(1, 1));
        store.insert([2, 2], test_column(2, 2));
        store.insert([1, 1], test_column(1, 1));
        assert_eq!(store.len(), 2);
        assert_eq!(store.bytes(), sample * 2);
        store.insert([3, 3], test_column(3, 3));
        assert_eq!(store.len(), 2);
        assert!(!store.columns.contains_key(&[2, 2]));
        assert!(store.columns.contains_key(&[1, 1]));
        assert!(store.columns.contains_key(&[3, 3]));
    }

    #[test]
    fn mesh_scene_skips_air_and_culls_faces_against_stored_neighbors() {
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 4, storage_with_block(15, 0, 0, VANILLA_STONE)),
        );
        let scene = store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
        assert_eq!(scene.entries.len(), 1);
        assert_eq!(scene.candidate_subchunks, 1);
        assert!(!scene.truncated);
        assert!(scene.mesh_bytes > 0);
        assert_eq!(scene.entries[0].origin, [0.0, 64.0, 0.0]);
        assert_eq!(scene.entries[0].mesh.quad_count(), 6);
        assert_eq!(scene.entries[0].mesh.opaque.vertices.len(), 24);
        assert!(scene.entries[0].mesh.cutout.vertices.is_empty());
        assert!(scene.entries[0].mesh.translucent.vertices.is_empty());

        // Adding an east neighbor with a block touching the shared boundary
        // culls the touching faces on both sides (6 -> 5 quads each).
        store.insert(
            [1, 0],
            column_with_storage(1, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        let scene = store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
        assert_eq!(scene.entries.len(), 2);
        assert_eq!(scene.candidate_subchunks, 2);
        assert_eq!(scene.entries[0].mesh.quad_count(), 5);
        assert_eq!(scene.entries[1].mesh.quad_count(), 5);

        // Uniform-air subchunks emit no placed scene entry.
        let mut air_store = ServerChunkStore::new();
        air_store.insert(
            [0, 0],
            column_with_storage(
                0,
                0,
                -4,
                PalettedStorage {
                    is_runtime: true,
                    bits_per_block: 0,
                    palette: vec![PaletteEntry::Runtime(VANILLA_AIR)],
                    indices: vec![0; SUBCHUNK_VOLUME],
                },
            ),
        );
        let scene = air_store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
        assert!(scene.entries.is_empty());
        assert_eq!(scene.mesh_bytes, 0);
    }

    #[test]
    fn server_scene_applies_biome_tint_from_chunk_data3d() {
        use crate::biome_tint::biome_colors;
        use crate::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB};
        use bol_mesh::vertex::Face;

        let visuals = visuals();
        let mesh_for = |runtime_id: i32, biome: Option<i32>| {
            let mut column = column_with_storage(0, 0, 4, storage_with_block(0, 1, 0, runtime_id));
            if let Some(biome) = biome {
                // Section `sy = 4` covers world Y 64..79, which maps to
                // Data3D section index 8 (world min Y -64). Keep every other
                // section on plains so a wrong section offset would fall back
                // to the default tint instead of the requested biome.
                let mut sections =
                    vec![bol_world::BiomeSection::uniform(1); bol_world::BIOME_SECTION_COUNT];
                let section_index = (4 * 16 - bol_world::WORLD_MIN_Y) / 16;
                sections[section_index as usize] = bol_world::BiomeSection::uniform(biome);
                column.data3d = Some(
                    bol_world::Data3D::from_network_sections(DimensionId::Overworld, sections)
                        .unwrap(),
                );
            }
            let mut store = ServerChunkStore::new();
            store.insert([0, 0], column);
            let scene = store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
            assert_eq!(scene.entries.len(), 1);
            scene.entries.into_iter().next().unwrap().mesh
        };

        // Grass: only the top face takes the desert biome swatch.
        let desert = biome_colors(2);
        let mesh = mesh_for(10_539, Some(2));
        let top_faces: Vec<_> = mesh
            .opaque
            .vertices
            .iter()
            .filter(|v| v.face() == Face::Up)
            .collect();
        assert_eq!(top_faces.len(), 4);
        assert!(top_faces.iter().all(|v| v.tint_rgb() == desert.grass));
        let side = mesh
            .opaque
            .vertices
            .iter()
            .find(|v| v.face() == Face::North)
            .unwrap();
        assert_eq!(side.tint_rgb(), [255, 255, 255]);

        // Leaves and water: every face takes the swamp biome swatch.
        let swamp = biome_colors(6);
        let leaves = mesh_for(VANILLA_LEAVES, Some(6));
        assert_eq!(leaves.cutout.vertices.len(), 24);
        assert!(
            leaves
                .cutout
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == swamp.foliage)
        );
        let water = mesh_for(VANILLA_WATER, Some(6));
        assert_eq!(water.translucent.vertices.len(), 24);
        assert!(
            water
                .translucent
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == swamp.water)
        );

        // Missing Data3D and unknown biome IDs fall back to IMPL-037 defaults.
        let grass_default = mesh_for(10_539, None);
        assert!(
            grass_default
                .opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .all(|v| v.tint_rgb() == GRASS_TINT_RGB)
        );
        let leaves_unknown = mesh_for(VANILLA_LEAVES, Some(999));
        assert!(
            leaves_unknown
                .cutout
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == LEAVES_TINT_RGB)
        );
        let water_unknown = mesh_for(VANILLA_WATER, Some(999));
        assert!(
            water_unknown
                .translucent
                .vertices
                .iter()
                .all(|v| v.tint_rgb() == WATER_TINT_RGB)
        );
    }

    #[test]
    fn server_scene_meshes_liquid_depth_surface_heights_and_lava_layer() {
        use bol_mesh::vertex::Face;

        let visuals = visuals();
        let mesh_at = |runtime_id: i32| {
            let mut store = ServerChunkStore::new();
            store.insert(
                [0, 0],
                column_with_storage(0, 0, 4, storage_with_block(0, 0, 0, runtime_id)),
            );
            let scene = store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
            assert_eq!(scene.entries.len(), 1);
            scene.entries.into_iter().next().unwrap().mesh
        };

        // Runtime IDs 8785..=8800 are water liquid_depth 0..=15.
        let source = mesh_at(VANILLA_WATER);
        assert_eq!(source.translucent.vertices.len(), 24);
        assert!(
            source
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .all(|v| v.pos_units()[1] == 16)
        );

        let depth1 = mesh_at(8_786);
        assert_eq!(depth1.translucent.vertices.len(), 24);
        assert!(
            depth1
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .all(|v| v.pos_units()[1] == 14)
        );

        let falling = mesh_at(8_793);
        assert!(
            falling
                .translucent
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .all(|v| v.pos_units()[1] == 16)
        );

        // Runtime ID 5131 is lava with liquid_depth=4 (height 8/16).
        let lava = mesh_at(5_131);
        assert_eq!(lava.opaque.vertices.len(), 24);
        assert!(lava.translucent.vertices.is_empty());
        assert!(
            lava.opaque
                .vertices
                .iter()
                .filter(|v| v.face() == Face::Up)
                .all(|v| v.pos_units()[1] == 8)
        );
    }

    #[test]
    fn mesh_scene_bounds_camera_window_and_mesh_byte_budget() {
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        store.insert(
            [10, 0],
            column_with_storage(10, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        let near = store.mesh_scene(&visuals, [0.0, 65.0, 0.0]);
        assert_eq!(near.candidate_subchunks, 1);
        assert_eq!(near.entries.len(), 1);
        let far = store.mesh_scene(&visuals, [160.0, 65.0, 0.0]);
        assert_eq!(far.candidate_subchunks, 1);
        assert_eq!(far.entries.len(), 1);
        assert_eq!(far.entries[0].origin, [160.0, 64.0, 0.0]);

        // A second equal-sized subchunk is rejected once the byte budget would
        // be exceeded; candidates are visited nearest-first.
        let single_bytes = near.mesh_bytes;
        assert!(single_bytes > 0);
        store.insert(
            [1, 0],
            column_with_storage(1, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        let limited = store.mesh_scene_with_limits(
            &visuals,
            [0.0, 65.0, 0.0],
            SceneMeshLimits {
                max_mesh_bytes: single_bytes,
                ..SceneMeshLimits::default()
            },
        );
        assert!(limited.truncated);
        assert_eq!(limited.entries.len(), 1);
        assert_eq!(limited.entries[0].origin, [0.0, 64.0, 0.0]);
        assert_eq!(limited.mesh_bytes, single_bytes);

        let too_small = store.mesh_scene_with_limits(
            &visuals,
            [0.0, 65.0, 0.0],
            SceneMeshLimits {
                max_mesh_bytes: single_bytes - 1,
                ..SceneMeshLimits::default()
            },
        );
        assert!(too_small.truncated);
        assert!(too_small.entries.is_empty());
        assert_eq!(too_small.mesh_bytes, 0);

        // Dense cutout sections are budgeted by generated mesh bytes too.
        let mut dense = ServerChunkStore::new();
        let dense_storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![
                PaletteEntry::Runtime(VANILLA_AIR),
                PaletteEntry::Runtime(VANILLA_LEAVES),
            ],
            indices: vec![1; SUBCHUNK_VOLUME],
        };
        dense.insert([0, 0], column_with_storage(0, 0, 4, dense_storage));
        let dense_scene = dense.mesh_scene_with_limits(
            &visuals,
            [0.0, 65.0, 0.0],
            SceneMeshLimits {
                max_mesh_bytes: 1,
                ..SceneMeshLimits::default()
            },
        );
        assert!(dense_scene.truncated);
        assert!(dense_scene.entries.is_empty());
    }

    #[test]
    fn world_view_queries_names_updates_raycast_and_collisions() {
        use bol_physics::BlockWorld as _;

        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 0, storage_with_block(0, 0, 0, VANILLA_STONE)),
        );
        let view = ServerWorldView::new(&store, &visuals);
        assert_eq!(view.block_name(0, 0, 0), Some("minecraft:stone"));
        assert_eq!(view.block_runtime_id(0, 0, 0), Some(VANILLA_STONE as u32));
        assert!(view.is_solid(0, 0, 0));
        assert!(!view.is_air(0, 0, 0));
        assert!(!view.is_solid(1, 0, 0));
        assert!(view.is_air(1, 0, 0));

        // 0.5 block-relative-in-cell origin above the block, straight down.
        let raycast_origin = [0.5, 2.5, 0.5];
        assert_eq!(
            view.raycast_block(raycast_origin, 0.0, 90.0, 6.0),
            Some((UBlockPos::new(0, 0, 0), 1, VANILLA_STONE as u32))
        );
        assert_eq!(view.raycast_block(raycast_origin, 0.0, 90.0, 1.0), None);
        assert_eq!(view.raycast_block(raycast_origin, 0.0, 0.0, 6.0), None);

        let colliders = view.colliders(
            bol_physics::Vec3f::new(-1.0, -1.0, -1.0),
            bol_physics::Vec3f::new(2.0, 2.0, 2.0),
        );
        assert_eq!(colliders.len(), 1);
        assert_eq!(colliders[0].min.x, 0.0);
        assert_eq!(colliders[0].max.y, 1.0);

        // Local edits and authoritative updates share the same storage path.
        assert_eq!(store.set_block(0, 0, 0, 0, VANILLA_AIR), Ok(true));
        assert_eq!(store.block_runtime_id(0, 0, 0), Some(VANILLA_AIR as u32));
        let view = ServerWorldView::new(&store, &visuals);
        assert!(view.is_air(0, 0, 0));
        assert!(view.block_name(0, 0, 0) == Some("minecraft:air"));
        let update = UpdateBlock {
            position: UBlockPos::new(0, 0, 0),
            new_block_runtime_id: VANILLA_STONE as u32,
            flags: 0,
            layer: 0,
        };
        assert_eq!(store.apply_update_block(&update), Ok(true));
        assert_eq!(store.block_runtime_id(0, 0, 0), Some(VANILLA_STONE as u32));
        assert_eq!(
            store.apply_update_block(&UpdateBlock {
                position: UBlockPos::new(100, 0, 0),
                new_block_runtime_id: VANILLA_STONE as u32,
                flags: 0,
                layer: 0,
            }),
            Ok(false)
        );
        assert!(
            store
                .apply_update_block(&UpdateBlock {
                    position: UBlockPos::new(0, 0, 0),
                    new_block_runtime_id: VANILLA_STONE as u32,
                    flags: 0,
                    layer: 2,
                })
                .is_err()
        );
    }

    #[test]
    fn world_view_detects_water_and_persistent_climbables() {
        use bol_nbt::Tag;
        use bol_physics::BlockWorld as _;

        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 0, storage_with_block(0, 0, 0, VANILLA_WATER)),
        );
        let view = ServerWorldView::new(&store, &visuals);
        assert_eq!(view.block_name(0, 0, 0), Some("minecraft:water"));
        assert!(view.is_water_at(0, 0, 0));
        assert!(!view.is_solid(0, 0, 0));
        assert!(view.is_in_water(bol_physics::Vec3f::new(0.5, 0.5, 0.5)));

        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(1, 0, 0)] = 1;
        let persistent = PalettedStorage {
            is_runtime: false,
            bits_per_block: 1,
            palette: vec![
                PaletteEntry::Persistent(BTreeMap::from([(
                    "name".to_owned(),
                    Tag::String("minecraft:air".to_owned()),
                )])),
                PaletteEntry::Persistent(BTreeMap::from([(
                    "name".to_owned(),
                    Tag::String("minecraft:ladder".to_owned()),
                )])),
            ],
            indices,
        };
        let mut column = test_column(0, 0);
        column
            .set_subchunk(
                0,
                SubChunk {
                    version: 8,
                    subchunk_y: None,
                    layers: vec![persistent],
                },
            )
            .unwrap();
        let mut store = ServerChunkStore::new();
        store.insert([0, 0], column);
        let view = ServerWorldView::new(&store, &visuals);
        assert_eq!(view.block_name(1, 0, 0), Some("minecraft:ladder"));
        assert!(view.is_climbable_at(1, 0, 0));
        assert!(!view.is_climbable_at(0, 0, 0));
        assert!(view.is_climbable(bol_physics::Vec3f::new(1.5, 0.5, 0.5)));
        assert!(store.set_block(1, 0, 0, 0, VANILLA_AIR).is_err());
    }

    #[test]
    fn storage_palette_growth_widens_bits_and_rejects_invalid_writes() {
        let mut storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 0,
            palette: vec![PaletteEntry::Runtime(VANILLA_AIR)],
            indices: vec![0; SUBCHUNK_VOLUME],
        };
        assert!(set_storage_runtime_block(&mut storage, 0, 0, 0, 1).is_ok());
        assert_eq!(storage.bits_per_block, 1);
        assert!(set_storage_runtime_block(&mut storage, 1, 0, 0, 2).is_ok());
        assert_eq!(storage.bits_per_block, 2);
        assert!(set_storage_runtime_block(&mut storage, 2, 0, 0, 3).is_ok());
        assert_eq!(storage.bits_per_block, 2);
        assert!(set_storage_runtime_block(&mut storage, 3, 0, 0, 4).is_ok());
        assert_eq!(storage.bits_per_block, 3);
        assert_eq!(storage.palette.len(), 5);
        assert_eq!(storage.indices[yzx_index(3, 0, 0)], 4);
        assert!(set_storage_runtime_block(&mut storage, 16, 0, 0, 1).is_err());
        assert!(set_storage_runtime_block(&mut storage, 0, 16, 0, 1).is_err());
        assert!(set_storage_runtime_block(&mut storage, 0, 0, 16, 1).is_err());

        let mut persistent = PalettedStorage {
            is_runtime: false,
            bits_per_block: 0,
            palette: vec![PaletteEntry::Runtime(VANILLA_AIR)],
            indices: vec![0; SUBCHUNK_VOLUME],
        };
        assert!(set_storage_runtime_block(&mut persistent, 0, 0, 0, 1).is_err());
        let mut malformed = PalettedStorage {
            is_runtime: true,
            bits_per_block: 0,
            palette: vec![PaletteEntry::Runtime(VANILLA_AIR)],
            indices: vec![0; 10],
        };
        assert!(set_storage_runtime_block(&mut malformed, 0, 0, 0, 1).is_err());
    }

    #[test]
    fn progressive_scene_mesh_bounds_work_per_step_and_keeps_full_window() {
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        for cx in 0..4 {
            store.insert(
                [cx, 0],
                column_with_storage(cx, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
            );
        }
        let mut job = store.start_scene_mesh([0.0, 65.0, 0.0], SceneMeshLimits::default());
        assert!(!store.step_scene_mesh(&visuals, &mut job, 1, Duration::from_secs(60)));
        assert_eq!(job.processed_candidates, 1);
        assert!(!store.step_scene_mesh(&visuals, &mut job, 1, Duration::from_secs(60)));
        assert_eq!(job.processed_candidates, 2);
        assert!(store.step_scene_mesh(&visuals, &mut job, 8, Duration::from_secs(60)));
        let scene = job.into_result();
        assert!(!scene.truncated);
        assert_eq!(scene.candidate_subchunks, 4);
        assert_eq!(scene.processed_candidates, 4);
        assert_eq!(scene.entries.len(), 4);

        // Stepping to completion processes every candidate in the window.
        let mut job = store.start_scene_mesh([0.0, 65.0, 0.0], SceneMeshLimits::default());
        assert!(store.step_scene_mesh(&visuals, &mut job, 8, Duration::from_secs(60)));
        let scene = job.into_result();
        assert!(!scene.truncated);
        assert_eq!(scene.processed_candidates, 4);
        assert_eq!(scene.entries.len(), 4);

        // Only the mesh-byte budget may truncate the window.
        let single_bytes = scene.mesh_bytes / 4;
        let mut job = store.start_scene_mesh(
            [0.0, 65.0, 0.0],
            SceneMeshLimits {
                max_mesh_bytes: single_bytes,
                ..SceneMeshLimits::default()
            },
        );
        assert!(store.step_scene_mesh(&visuals, &mut job, 8, Duration::from_secs(60)));
        let scene = job.into_result();
        assert!(scene.truncated);
        assert_eq!(scene.entries.len(), 1);
        assert_eq!(scene.processed_candidates, 2);
    }

    #[test]
    fn passable_names_do_not_swallow_solid_blocks() {
        for name in [
            "minecraft:torch",
            "minecraft:colored_torch_blue",
            "minecraft:golden_rail",
            "minecraft:water",
            "minecraft:oak_button",
            "minecraft:ladder",
            "minecraft:twisting_vines",
            "minecraft:rail",
            "minecraft:lever",
        ] {
            assert!(is_passable(name), "{name}");
        }
        for name in [
            "minecraft:stone",
            "minecraft:glass",
            "minecraft:ice",
            "minecraft:trapdoor",
            "custom:trail",
            "minecraft:oak_fence_gate",
            "minecraft:cobblestone_wall",
            "minecraft:oak_fence",
            "minecraft:glass_pane",
            "minecraft:iron_bars",
        ] {
            assert!(!is_passable(name), "{name}");
        }
    }

    #[test]
    fn liquids_are_neither_solid_nor_targetable() {
        let mut store = ServerChunkStore::new();
        store.insert(
            [0, 0],
            column_with_storage(0, 0, 0, storage_with_block(1, 1, 1, VANILLA_WATER)),
        );
        store.insert(
            [1, 0],
            column_with_storage(1, 0, 0, storage_with_block(1, 1, 1, VANILLA_STONE)),
        );
        let visuals = visuals();
        let view = ServerWorldView::new(&store, &visuals);
        assert!(view.block_boxes(1, 1, 1).is_empty());
        assert!(!view.is_targetable(1, 1, 1));
        assert_eq!(view.block_boxes(17, 1, 1), vec![ModelBox::FULL]);
        assert!(view.is_targetable(17, 1, 1));
    }

    #[test]
    fn mesh_scene_writes_block_light_from_emitters_and_sky_light_into_vertices() {
        // Lava (runtime ID 5127, liquid_depth=0, emission 15) next to stone:
        // the stone cell receives block light 14 and its faces sample the
        // adjacent air cell (13) plus its own 14, so every stone vertex is 14.
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(2, 4, 2)] = 1;
        indices[yzx_index(3, 4, 2)] = 2;
        let storage = PalettedStorage {
            is_runtime: true,
            bits_per_block: 2,
            palette: vec![
                PaletteEntry::Runtime(VANILLA_AIR),
                PaletteEntry::Runtime(5_127),
                PaletteEntry::Runtime(VANILLA_STONE),
            ],
            indices,
        };
        let mut store = ServerChunkStore::new();
        store.insert([0, 0], column_with_storage(0, 0, 4, storage));
        let scene = store.mesh_scene(&visuals(), [0.0, 65.0, 0.0]);
        assert_eq!(scene.entries.len(), 1);
        let vertices = &scene.entries[0].mesh.opaque.vertices;
        let stone_vertices: Vec<_> = vertices
            .iter()
            .filter(|v| v.texture_layer() == TILE_STONE)
            .collect();
        // Lava is a height-adjusted liquid box, so it does not occlude the
        // touching stone face; the stone keeps all six faces (24 vertices).
        assert_eq!(stone_vertices.len(), 24);
        for face in [Face::Up, Face::North, Face::South] {
            let face_lights: Vec<_> = stone_vertices
                .iter()
                .filter(|v| v.face() == face)
                .map(|v| v.light())
                .collect();
            assert_eq!(
                face_lights,
                vec![(13, 15); 4],
                "expected {face:?} faces lit to (13,15) around the lava, got {face_lights:?}"
            );
        }
        // The cell under the stone is shadowed from direct sky by the stone
        // itself and receives one-level-scattered sky light 14 from the open
        // column beside it.
        let down_lights: Vec<_> = stone_vertices
            .iter()
            .filter(|v| v.face() == Face::Down)
            .map(|v| v.light())
            .collect();
        assert_eq!(
            down_lights,
            vec![(13, 14); 4],
            "expected stone bottom face to receive scattered sky light 14, got {down_lights:?}"
        );
        let west_lights: Vec<_> = stone_vertices
            .iter()
            .filter(|v| v.face() == Face::West)
            .map(|v| v.light())
            .collect();
        assert_eq!(
            west_lights,
            vec![(15, 0); 4],
            "expected stone face touching lava to read the lava cell light (15,0), got {west_lights:?}"
        );
        let east_lights: Vec<_> = stone_vertices
            .iter()
            .filter(|v| v.face() == Face::East)
            .map(|v| v.light())
            .collect();
        assert_eq!(
            east_lights,
            vec![(11, 15); 4],
            "expected stone east face to wrap light around the opaque block to (11,15), got {east_lights:?}"
        );

        // Under a full opaque roof the sky light drops to zero; an isolated
        // block under open sky keeps sky light 15 on every face.
        let mut roofed_cells = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                roofed_cells.push((x, 8, z, 1));
            }
        }
        let mut roofed_indices = vec![0u16; SUBCHUNK_VOLUME];
        for &(x, y, z, value) in &roofed_cells {
            roofed_indices[yzx_index(x, y, z)] = value;
        }
        roofed_indices[yzx_index(8, 4, 8)] = 1;
        let roofed = PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![
                PaletteEntry::Runtime(VANILLA_AIR),
                PaletteEntry::Runtime(VANILLA_STONE),
            ],
            indices: roofed_indices,
        };
        let mut store = ServerChunkStore::new();
        store.insert([0, 0], column_with_storage(0, 0, 4, roofed));
        let scene = store.mesh_scene(&visuals(), [0.0, 65.0, 0.0]);
        assert_eq!(scene.entries.len(), 1);
        let vertices = &scene.entries[0].mesh.opaque.vertices;
        let under_roof: Vec<_> = vertices
            .iter()
            .filter(|v| {
                let p = v.pos_units();
                (7 * 16..=9 * 16).contains(&p[0])
                    && (3 * 16..=5 * 16).contains(&p[1])
                    && (7 * 16..=9 * 16).contains(&p[2])
            })
            .collect();
        assert!(!under_roof.is_empty());
        assert!(
            under_roof.iter().all(|v| v.light().1 == 0),
            "expected roofed stone sky light 0, got {:?}",
            under_roof.iter().map(|v| v.light()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn column_presence_handles_negative_coordinates() {
        let mut store = ServerChunkStore::new();
        store.insert([-1, 0], test_column(-1, 0));
        assert!(store.has_column_at(-1, 15));
        assert!(!store.has_column_at(0, 0));
        assert!(!store.has_column_at(-17, 0));
    }
}
