//! Bounded decoded server-chunk store and neighbor-aware scene meshing
//! (`M2-003`).
//!
//! Decoded `ChunkColumn`s from streamed `LevelChunk` packets are retained in a
//! FIFO [`ServerChunkStore`] bounded by both column count and estimated decoded
//! bytes. [`ServerChunkStore::mesh_scene`] converts the stored columns into
//! world-placed, neighbor-aware [`PlacedSubChunk`] meshes using the runtime
//! [`BlockVisuals`] resolved from `StartGame.block_palette`.

use std::collections::{BTreeMap, VecDeque};

use bol_mesh::mesher::{SubChunkNeighbors, mesh_subchunk};
use bol_render::renderer::PlacedSubChunk;
use bol_world::ChunkColumn;
use bol_world::subchunk::PalettedStorage;

use crate::block_registry::BlockVisuals;

/// Maximum decoded server chunk columns retained in memory.
pub(crate) const MAX_STORED_SERVER_CHUNKS: usize = 4096;
/// Maximum estimated decoded bytes retained across stored server chunks.
pub(crate) const MAX_STORED_SERVER_CHUNK_BYTES: usize = 128 * 1024 * 1024;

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

    /// Meshes every stored subchunk with all six neighbor references resolved
    /// against other stored columns/subchunks, returning non-empty placed
    /// subchunks in deterministic `(x, z, section_y)` order.
    pub(crate) fn mesh_scene(&self, visuals: &BlockVisuals) -> Vec<PlacedSubChunk> {
        let mut scene = Vec::new();
        for (&[cx, cz], column) in &self.columns {
            for (&sy, subchunk) in &column.subchunks {
                let Some(storage) = subchunk.layers.first() else {
                    continue;
                };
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
                    continue;
                }
                scene.push(PlacedSubChunk {
                    origin: [cx as f32 * 16.0, sy as f32 * 16.0, cz as f32 * 16.0],
                    mesh,
                });
            }
        }
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_core::{ChunkPos, DimensionId};
    use bol_session::{BlockPaletteEntry, StartGame};
    use bol_world::subchunk::{PaletteEntry, SUBCHUNK_VOLUME, SubChunk, yzx_index};
    use bol_world::{CHUNK_VERSION_1_21_40, ChunkColumn};

    fn test_column(x: i32, z: i32) -> ChunkColumn {
        ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(x, z),
            DimensionId::Overworld,
        )
        .unwrap()
    }

    fn visuals() -> BlockVisuals {
        let game = StartGame {
            block_palette: vec![
                BlockPaletteEntry {
                    name: "minecraft:air".to_owned(),
                    states: BTreeMap::new(),
                },
                BlockPaletteEntry {
                    name: "minecraft:stone".to_owned(),
                    states: BTreeMap::new(),
                },
            ],
            ..StartGame::default()
        };
        BlockVisuals::from_start_game(&game, None)
    }

    fn storage_with_block(x: usize, y: usize, z: usize, palette_index: u16) -> PalettedStorage {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        indices[yzx_index(x, y, z)] = palette_index;
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(1)],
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
            column_with_storage(0, 0, 4, storage_with_block(15, 0, 0, 1)),
        );
        let scene = store.mesh_scene(&visuals);
        assert_eq!(scene.len(), 1);
        assert_eq!(scene[0].origin, [0.0, 64.0, 0.0]);
        assert_eq!(scene[0].mesh.quad_count(), 6);
        assert_eq!(scene[0].mesh.opaque.vertices.len(), 24);
        assert!(scene[0].mesh.cutout.vertices.is_empty());
        assert!(scene[0].mesh.translucent.vertices.is_empty());

        // Adding an east neighbor with a block touching the shared boundary
        // culls the touching faces on both sides (6 -> 5 quads each).
        store.insert(
            [1, 0],
            column_with_storage(1, 0, 4, storage_with_block(0, 0, 0, 1)),
        );
        let scene = store.mesh_scene(&visuals);
        assert_eq!(scene.len(), 2);
        assert_eq!(scene[0].mesh.quad_count(), 5);
        assert_eq!(scene[1].mesh.quad_count(), 5);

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
                    palette: vec![PaletteEntry::Runtime(0)],
                    indices: vec![0; SUBCHUNK_VOLUME],
                },
            ),
        );
        assert!(air_store.mesh_scene(&visuals).is_empty());
    }
}
