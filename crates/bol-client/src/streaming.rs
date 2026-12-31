//! Dynamic horizontal subchunk-window streaming (`IMPL-025`).
//!
//! The clean-room client demo world is conceptually infinite along X/Z with a
//! single render layer at `y = 0`. [`ChunkStreamer`] owns the currently loaded
//! window around the camera's floor-divided subchunk center:
//!
//! - the center is derived from the camera's world position with floor
//!   division, so crossing a `16`-block boundary in either direction (including
//!   negative coordinates) shifts the window;
//! - a window is a `(2 * radius + 1)^2` horizontal grid of [`ChunkPos`] cells;
//! - chunks are fetched through a caller-supplied loader closure, which may
//!   return `None` for unavailable chunks;
//! - every loaded cell is meshed **neighbor-aware** using only other cells that
//!   are actually loaded in the new window (so no opaque boundary faces are
//!   culled against an unrendered outside chunk);
//! - nothing is reloaded or re-meshed while the camera stays inside the same
//!   center chunk.
//!
//! The streamer produces CPU-side [`PlacedSubChunk`] entries only; the client
//! uploads the replaced window with
//! [`bol_render::renderer::Renderer::upload_subchunk_meshes_placed`](bol_render::renderer::Renderer::upload_subchunk_meshes_placed)
//! whenever [`ChunkStreamer::update`] reports a shift.

use std::collections::{BTreeMap, BTreeSet};

use bol_mesh::mesher::{BlockRenderInfo, SubChunkNeighbors, mesh_subchunk};
use bol_render::renderer::PlacedSubChunk;
use bol_world::subchunk::{PaletteEntry, PalettedStorage};
use glam::Vec3;

use crate::demo_scene::{SUBCHUNK_SIZE, resolve_block};

/// Default horizontal streaming radius in subchunks (`1` => a `3x3` window,
/// matching the original `3x1x3` demo grid around the initial camera).
pub const DEFAULT_STREAM_RADIUS: i32 = 1;

/// Horizontal subchunk coordinate in the single-layer (`y = 0`) streaming
/// world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkPos {
    /// Subchunk X coordinate (world X divided by `16`, floored).
    pub x: i32,
    /// Subchunk Z coordinate (world Z divided by `16`, floored).
    pub z: i32,
}

impl ChunkPos {
    /// Computes the subchunk containing `position` using floor division, so
    /// coordinates just below zero map to the negative subchunk (for example
    /// `-0.01` maps to `-1`).
    #[must_use]
    pub fn from_world_position(position: Vec3) -> Self {
        Self {
            x: (position.x / SUBCHUNK_SIZE).floor() as i32,
            z: (position.z / SUBCHUNK_SIZE).floor() as i32,
        }
    }

    /// World-space origin of this subchunk's `16^3` block volume (`y` is always
    /// `0` for the single-layer demo world).
    #[must_use]
    pub fn origin(self) -> [f32; 3] {
        [
            self.x as f32 * SUBCHUNK_SIZE,
            0.0,
            self.z as f32 * SUBCHUNK_SIZE,
        ]
    }
}

/// Summary of a stream-window rebuild reported by [`ChunkStreamer::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamUpdate {
    /// New center subchunk coordinate.
    pub center: ChunkPos,
    /// Monotonic rebuild counter starting at `1` for the first update.
    pub generation: u64,
    /// Number of chunks returned by the loader in the new window.
    pub loaded: usize,
    /// Chunk coordinates present in the new window but absent from the previous
    /// loaded window.
    pub added: usize,
    /// Chunk coordinates present in the previous loaded window but absent from
    /// the new window.
    pub removed: usize,
    /// Number of non-empty material-pass buckets across the new scene (matches
    /// what the renderer will upload as GPU mesh buckets).
    pub mesh_bucket_count: usize,
}

/// Owns one streamed horizontal subchunk window around the camera.
#[derive(Debug, Clone)]
pub struct ChunkStreamer {
    horizontal_radius: i32,
    center: Option<ChunkPos>,
    generation: u64,
    loaded_coords: BTreeSet<ChunkPos>,
    scene: Vec<PlacedSubChunk>,
}

impl ChunkStreamer {
    /// Creates an empty streamer whose window extends `horizontal_radius`
    /// chunks on each side of the center (`0` => one chunk, `1` => `3x3`).
    /// Negative radii are clamped to `0`.
    #[must_use]
    pub fn new(horizontal_radius: i32) -> Self {
        Self {
            horizontal_radius: horizontal_radius.max(0),
            center: None,
            generation: 0,
            loaded_coords: BTreeSet::new(),
            scene: Vec::new(),
        }
    }

    /// Horizontal streaming radius in subchunks.
    #[must_use]
    pub fn horizontal_radius(&self) -> i32 {
        self.horizontal_radius
    }

    /// Current center subchunk coordinate, or `None` before the first update.
    #[must_use]
    pub fn center(&self) -> Option<ChunkPos> {
        self.center
    }

    /// Number of completed window rebuilds (`0` before the first update).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// World-placed, neighbor-aware meshes for the current window in
    /// deterministic row-major (`z` outer, `x` inner) order.
    #[must_use]
    pub fn scene(&self) -> &[PlacedSubChunk] {
        &self.scene
    }

    /// Forces the next [`Self::update`] call to rebuild the current window even
    /// when the camera center is unchanged (for example after the active
    /// terrain atlas changed and meshes must be regenerated with new tiles).
    pub fn invalidate(&mut self) {
        self.center = None;
    }

    /// Recomputes the streamed window around `position`.
    ///
    /// Returns `None` without calling `load` when `position` lies in the same
    /// center subchunk as the previous update. Otherwise calls `load` for every
    /// cell in the new window, neighbor-meshes the cells that were returned,
    /// replaces the stored scene, and returns the [`StreamUpdate`] summary.
    ///
    /// Chunks outside the new window are never used as meshing neighbors even
    /// if they were part of the previous window; `load` is also not called for
    /// them, so exterior faces at the window edge remain visible.
    pub fn update<F>(&mut self, position: Vec3, load: F) -> Option<StreamUpdate>
    where
        F: FnMut(ChunkPos) -> Option<PalettedStorage>,
    {
        self.update_with_resolver(position, load, resolve_block)
    }

    /// Like [`Self::update`], but resolves each palette entry with `resolve`
    /// so the demo streamer can mesh against the active atlas (for example the
    /// dynamic user game-data atlas instead of the fallback atlas).
    pub fn update_with_resolver<F, R>(
        &mut self,
        position: Vec3,
        mut load: F,
        resolve: R,
    ) -> Option<StreamUpdate>
    where
        F: FnMut(ChunkPos) -> Option<PalettedStorage>,
        R: Fn(&PaletteEntry) -> BlockRenderInfo,
    {
        let new_center = ChunkPos::from_world_position(position);
        if self.center == Some(new_center) {
            return None;
        }

        let mut loaded: Vec<(ChunkPos, PalettedStorage)> = Vec::new();
        let mut index_by_pos: BTreeMap<ChunkPos, usize> = BTreeMap::new();
        let mut window_coords = BTreeSet::new();
        let mut new_coords = BTreeSet::new();
        for dz in -self.horizontal_radius..=self.horizontal_radius {
            for dx in -self.horizontal_radius..=self.horizontal_radius {
                let pos = ChunkPos {
                    x: new_center.x.saturating_add(dx),
                    z: new_center.z.saturating_add(dz),
                };
                if !window_coords.insert(pos) {
                    continue;
                }
                if let Some(storage) = load(pos) {
                    index_by_pos.insert(pos, loaded.len());
                    new_coords.insert(pos);
                    loaded.push((pos, storage));
                }
            }
        }

        let added = new_coords.difference(&self.loaded_coords).count();
        let removed = self.loaded_coords.difference(&new_coords).count();

        let mut scene = Vec::with_capacity(loaded.len());
        let mut mesh_bucket_count = 0usize;
        for (pos, storage) in &loaded {
            let neighbor = |dx: i32, dz: i32| -> Option<&PalettedStorage> {
                let coord = ChunkPos {
                    x: pos.x.checked_add(dx)?,
                    z: pos.z.checked_add(dz)?,
                };
                index_by_pos.get(&coord).map(|&index| &loaded[index].1)
            };
            let neighbors = SubChunkNeighbors {
                west: neighbor(-1, 0),
                east: neighbor(1, 0),
                north: neighbor(0, -1),
                south: neighbor(0, 1),
                ..SubChunkNeighbors::default()
            };
            let mesh = mesh_subchunk(storage, neighbors, &resolve);
            for buffer in [&mesh.opaque, &mesh.cutout, &mesh.translucent] {
                if !buffer.vertices.is_empty() && !buffer.indices.is_empty() {
                    mesh_bucket_count += 1;
                }
            }
            scene.push(PlacedSubChunk {
                origin: pos.origin(),
                mesh,
            });
        }

        self.center = Some(new_center);
        self.generation += 1;
        self.loaded_coords = new_coords;
        self.scene = scene;

        Some(StreamUpdate {
            center: new_center,
            generation: self.generation,
            loaded: loaded.len(),
            added,
            removed,
            mesh_bucket_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::INITIAL_CAMERA_POSITION;
    use crate::demo_scene::{build_demo_scene, build_demo_storage};
    use bol_world::subchunk::PaletteEntry;
    use bol_world::{SUBCHUNK_VOLUME, yzx_index};

    fn demo_window<F>(streamer: &mut ChunkStreamer, position: Vec3, mut load: F) -> StreamUpdate
    where
        F: FnMut(ChunkPos) -> Option<PalettedStorage>,
    {
        streamer
            .update(position, &mut load)
            .expect("center change must produce an update")
    }

    fn single_block_storage(
        block_runtime_id: i32,
        x: usize,
        y: usize,
        z: usize,
    ) -> PalettedStorage {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(x, y, z)] = 1;
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![
                PaletteEntry::Runtime(0),
                PaletteEntry::Runtime(block_runtime_id),
            ],
            indices,
        }
    }

    fn empty_storage() -> PalettedStorage {
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 0,
            palette: vec![PaletteEntry::Runtime(0)],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }
    }

    #[test]
    fn chunk_position_uses_floor_division_and_scales_origins() {
        assert_eq!(
            ChunkPos::from_world_position(Vec3::new(0.0, 13.5, 0.0)),
            ChunkPos { x: 0, z: 0 }
        );
        assert_eq!(
            ChunkPos::from_world_position(Vec3::new(15.99, 0.0, 16.0)),
            ChunkPos { x: 0, z: 1 }
        );
        assert_eq!(
            ChunkPos::from_world_position(Vec3::new(-0.01, 0.0, -16.0)),
            ChunkPos { x: -1, z: -1 }
        );
        assert_eq!(
            ChunkPos::from_world_position(Vec3::new(-16.0, 0.0, 31.5)),
            ChunkPos { x: -1, z: 1 }
        );
        assert_eq!(
            ChunkPos::from_world_position(INITIAL_CAMERA_POSITION),
            ChunkPos { x: 0, z: 1 }
        );
        assert_eq!(ChunkPos { x: -1, z: 2 }.origin(), [-16.0, 0.0, 32.0]);
        assert_eq!(ChunkStreamer::new(-4).horizontal_radius(), 0);
    }

    #[test]
    fn initial_window_matches_neighbor_aware_demo_scene_and_skips_same_chunk() {
        let demo = build_demo_scene();
        let mut streamer = ChunkStreamer::new(DEFAULT_STREAM_RADIUS);
        assert_eq!(streamer.center(), None);
        assert_eq!(streamer.generation(), 0);
        assert!(streamer.scene().is_empty());

        let first = demo_window(&mut streamer, INITIAL_CAMERA_POSITION, |_| {
            Some(build_demo_storage())
        });
        assert_eq!(first.center, ChunkPos { x: 0, z: 1 });
        assert_eq!(first.generation, 1);
        assert_eq!(first.loaded, 9);
        assert_eq!(first.added, 9);
        assert_eq!(first.removed, 0);
        assert_eq!(first.mesh_bucket_count, 27);
        assert_eq!(streamer.center(), Some(ChunkPos { x: 0, z: 1 }));
        assert_eq!(streamer.generation(), 1);
        assert_eq!(streamer.scene(), demo.as_slice());

        // Moving within the same center subchunk must not call the loader or
        // rebuild anything.
        let mut loader_calls = 0usize;
        let no_update = streamer.update(Vec3::new(15.9, 13.5, 31.9), |_| {
            loader_calls += 1;
            Some(empty_storage())
        });
        assert!(no_update.is_none());
        assert_eq!(loader_calls, 0);
        assert_eq!(streamer.generation(), 1);
        assert_eq!(streamer.scene(), demo.as_slice());

        // Crossing +X one block past the subchunk boundary shifts the window:
        // x=-1 leaves, x=2 enters (3 loaded/3 removed), same 9 chunks/27
        // buckets.
        let shifted = demo_window(&mut streamer, Vec3::new(16.0, 13.5, 24.0), |_| {
            Some(build_demo_storage())
        });
        assert_eq!(shifted.center, ChunkPos { x: 1, z: 1 });
        assert_eq!(shifted.generation, 2);
        assert_eq!(shifted.loaded, 9);
        assert_eq!(shifted.added, 3);
        assert_eq!(shifted.removed, 3);
        assert_eq!(shifted.mesh_bucket_count, 27);
        let origins: Vec<[f32; 3]> = streamer.scene().iter().map(|entry| entry.origin).collect();
        assert_eq!(origins.len(), 9);
        assert!(origins.iter().all(|origin| origin[0] >= 0.0));
        assert!(origins.contains(&[16.0, 0.0, 16.0]));
        assert!(!origins.contains(&[-16.0, 0.0, 16.0]));
        assert!(origins.contains(&[32.0, 0.0, 0.0]));
        assert!(origins.contains(&[32.0, 0.0, 32.0]));

        // Crossing into negative coordinates floors down: (0, -1) window spans
        // chunk x -1..=1 and z -2..=0.
        let negative = demo_window(&mut streamer, Vec3::new(15.99, 13.5, -0.01), |_| {
            Some(build_demo_storage())
        });
        assert_eq!(negative.center, ChunkPos { x: 0, z: -1 });
        assert_eq!(negative.generation, 3);
        assert_eq!(negative.loaded, 9);
        assert_eq!(negative.added, 7);
        assert_eq!(negative.removed, 7);
        let min_z = streamer
            .scene()
            .iter()
            .map(|entry| entry.origin[2])
            .fold(f32::INFINITY, f32::min);
        let max_z = streamer
            .scene()
            .iter()
            .map(|entry| entry.origin[2])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(min_z, -32.0);
        assert_eq!(max_z, 0.0);
        assert!(
            streamer
                .scene()
                .iter()
                .any(|entry| entry.origin == [0.0, 0.0, -16.0])
        );
    }

    #[test]
    fn streamed_meshes_use_only_neighbors_loaded_in_the_new_window() {
        // Two touching stone blocks across the chunk boundary at x=15 | x=0.
        let mut chunks = BTreeMap::new();
        chunks.insert(ChunkPos { x: 0, z: 0 }, single_block_storage(2, 15, 5, 5));
        chunks.insert(ChunkPos { x: 1, z: 0 }, single_block_storage(2, 0, 5, 5));

        let mut streamer = ChunkStreamer::new(1);
        let first = demo_window(&mut streamer, Vec3::new(8.0, 5.0, 8.0), |pos| {
            chunks.get(&pos).cloned()
        });
        assert_eq!(first.center, ChunkPos { x: 0, z: 0 });
        assert_eq!(first.loaded, 2);
        assert_eq!(first.mesh_bucket_count, 2);
        assert_eq!(streamer.scene().len(), 2);
        for entry in streamer.scene() {
            assert_eq!(
                entry.mesh.quad_count(),
                5,
                "touching opaque boundary faces must cull in both chunks: {:?}",
                entry.origin
            );
            assert!(entry.mesh.cutout.vertices.is_empty());
            assert!(entry.mesh.translucent.vertices.is_empty());
        }

        // Shift the window so chunk (0, 0) is no longer loaded: chunk (1, 0)'s
        // west boundary block must regain its previously culled face instead of
        // referencing an out-of-window chunk.
        let shifted = demo_window(&mut streamer, Vec3::new(32.0, 5.0, 8.0), |pos| {
            chunks.get(&pos).cloned()
        });
        assert_eq!(shifted.center, ChunkPos { x: 2, z: 0 });
        assert_eq!(shifted.loaded, 1);
        assert_eq!(shifted.added, 0);
        assert_eq!(shifted.removed, 1);
        assert_eq!(shifted.mesh_bucket_count, 1);
        assert_eq!(streamer.scene().len(), 1);
        let entry = &streamer.scene()[0];
        assert_eq!(entry.origin, [16.0, 0.0, 0.0]);
        assert_eq!(
            entry.mesh.quad_count(),
            6,
            "window-edge block must emit its west face when no loaded west neighbor exists"
        );
    }

    #[test]
    fn invalidate_forces_rebuild_at_the_same_center() {
        let mut streamer = ChunkStreamer::new(0);
        let position = Vec3::new(8.0, 0.0, 8.0);
        let first = demo_window(&mut streamer, position, |_| Some(build_demo_storage()));
        assert_eq!(first.generation, 1);
        assert!(
            streamer
                .update(position, |_| Some(build_demo_storage()))
                .is_none()
        );

        streamer.invalidate();
        let rebuilt = demo_window(&mut streamer, position, |_| Some(build_demo_storage()));
        assert_eq!(rebuilt.center, ChunkPos { x: 0, z: 0 });
        assert_eq!(rebuilt.generation, 2);
        assert_eq!(rebuilt.loaded, 1);
        assert_eq!(rebuilt.mesh_bucket_count, 3);
    }

    #[test]
    fn zero_and_wide_radii_size_the_window_grid() {
        let mut single = ChunkStreamer::new(0);
        let update = demo_window(&mut single, Vec3::new(8.0, 13.5, 8.0), |_| {
            Some(build_demo_storage())
        });
        assert_eq!(update.loaded, 1);
        assert_eq!(update.mesh_bucket_count, 3);
        assert_eq!(single.scene().len(), 1);
        assert_eq!(single.scene()[0].origin, [0.0, 0.0, 0.0]);

        let mut wide = ChunkStreamer::new(2);
        let update = demo_window(&mut wide, Vec3::new(8.0, 0.0, 8.0), |_| {
            Some(empty_storage())
        });
        assert_eq!(update.center, ChunkPos { x: 0, z: 0 });
        assert_eq!(update.loaded, 25);
        assert_eq!(update.added, 25);
        assert_eq!(update.removed, 0);
        assert_eq!(update.mesh_bucket_count, 0);
        assert_eq!(wide.scene().len(), 25);
        let min_x = wide
            .scene()
            .iter()
            .map(|entry| entry.origin[0])
            .fold(f32::INFINITY, f32::min);
        let max_x = wide
            .scene()
            .iter()
            .map(|entry| entry.origin[0])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(min_x, -32.0);
        assert_eq!(max_x, 32.0);
    }
}
