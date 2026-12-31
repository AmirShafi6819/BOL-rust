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
use bol_mesh::mesher::{SubChunkMesh, SubChunkNeighbors, mesh_subchunk};
use bol_render::renderer::PlacedSubChunk;
use bol_world::ChunkColumn;
use bol_world::subchunk::PalettedStorage;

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
/// Maximum candidate subchunks scanned per scene rebuild.
pub(crate) const MAX_SCENE_CANDIDATES: usize = 256;
/// Maximum non-empty subchunks emitted per scene rebuild.
pub(crate) const MAX_SCENE_SUBCHUNKS: usize = 64;

/// Budgets applied while meshing a server scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SceneMeshLimits {
    pub(crate) horizontal_radius_chunks: i32,
    pub(crate) vertical_radius_sections: i32,
    pub(crate) max_mesh_bytes: usize,
    pub(crate) max_candidates: usize,
    pub(crate) max_subchunks: usize,
}

impl Default for SceneMeshLimits {
    fn default() -> Self {
        Self {
            horizontal_radius_chunks: MAX_SCENE_HORIZONTAL_RADIUS_CHUNKS,
            vertical_radius_sections: MAX_SCENE_VERTICAL_RADIUS_SECTIONS,
            max_mesh_bytes: MAX_SCENE_MESH_BYTES,
            max_candidates: MAX_SCENE_CANDIDATES,
            max_subchunks: MAX_SCENE_SUBCHUNKS,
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

    /// Meshes a bounded, camera-centered window of stored subchunks with all
    /// six neighbor references resolved against the stored columns.
    ///
    /// Candidates are limited to `horizontal_radius_chunks` columns and
    /// `vertical_radius_sections` sections around the camera section and
    /// visited nearest-first. Processing stops at `max_candidates`, at
    /// `max_subchunks` emitted non-empty subchunks, or when the next mesh would
    /// exceed `max_mesh_bytes`; the result marks truncation when a budget
    /// stopped before the window finished.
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
            if job.entries.len() >= job.limits.max_subchunks
                || job.processed_candidates >= job.limits.max_candidates
            {
                job.truncated = job.next < job.candidates.len();
                break;
            }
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
        let mesh = mesh_subchunk(storage, neighbors, |entry| visuals.resolve(entry));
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

#[cfg(test)]
mod tests {
    use super::*;
    use bol_core::{ChunkPos, DimensionId};
    use bol_session::StartGame;
    use bol_world::subchunk::{PaletteEntry, SUBCHUNK_VOLUME, SubChunk, yzx_index};
    use bol_world::{CHUNK_VERSION_1_21_40, ChunkColumn};

    const VANILLA_AIR: i32 = 11_996;
    const VANILLA_STONE: i32 = 2_403;
    const VANILLA_LEAVES: i32 = 2_623;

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
    fn progressive_scene_mesh_bounds_work_per_step_and_caps_candidates() {
        let visuals = visuals();
        let mut store = ServerChunkStore::new();
        for cx in 0..4 {
            store.insert(
                [cx, 0],
                column_with_storage(cx, 0, 4, storage_with_block(0, 0, 0, VANILLA_STONE)),
            );
        }
        let limits = SceneMeshLimits {
            max_candidates: 2,
            max_subchunks: 64,
            ..SceneMeshLimits::default()
        };
        let mut job = store.start_scene_mesh([0.0, 65.0, 0.0], limits);
        assert!(!store.step_scene_mesh(&visuals, &mut job, 1, Duration::from_secs(60)));
        assert_eq!(job.processed_candidates, 1);
        assert!(store.step_scene_mesh(&visuals, &mut job, 1, Duration::from_secs(60)));
        assert_eq!(job.processed_candidates, 2);
        let scene = job.into_result();
        assert!(scene.truncated);
        assert_eq!(scene.candidate_subchunks, 4);
        assert_eq!(scene.processed_candidates, 2);
        assert_eq!(scene.entries.len(), 2);

        let mut job = store.start_scene_mesh(
            [0.0, 65.0, 0.0],
            SceneMeshLimits {
                max_candidates: 4,
                max_subchunks: 1,
                ..SceneMeshLimits::default()
            },
        );
        assert!(store.step_scene_mesh(&visuals, &mut job, 4, Duration::from_secs(60)));
        let scene = job.into_result();
        assert!(scene.truncated);
        assert_eq!(scene.entries.len(), 1);
        assert_eq!(scene.processed_candidates, 1);
    }
}
