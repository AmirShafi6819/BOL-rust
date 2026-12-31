//! Bounded per-subchunk block-light and sky-light fields (`M2-014`).
//!
//! The solver works on one `16x16x16` subchunk plus the six cardinal neighbor
//! storages already supplied to the mesher. It is intentionally a clean-room
//! approximation rather than a full cross-chunk light engine:
//! - **Block light** seeds each cell from `BlockRenderInfo::emissive_light`
//!   (clamped to `0..=15`). Emissive cells on the touching boundary of a
//!   cardinal neighbor seed the adjacent current-subchunk cell at
//!   `emission - 1`. A cardinal BFS then attenuates one level per traversed
//!   non-opaque cell. Opaque-layer cells block incoming light (but still emit
//!   their own light).
//! - **Sky light** fills columns straight down from the subchunk top with
//!   level `15` until an opaque-layer cell, after checking the `up` neighbor
//!   column for blockers. All directly lit cells seed a cardinal BFS that
//!   scatters light around roofs/overhangs at one level per block. Missing
//!   neighbors/top-of-world data are treated as open sky.

use std::collections::VecDeque;

use bol_world::subchunk::{PaletteEntry, PalettedStorage, SUBCHUNK_VOLUME, yzx_index};

use crate::mesher::{BlockRenderInfo, BlockRenderLayer, SubChunkNeighbors, sample_entry};

/// Solved block-light and sky-light levels for one `16x16x16` subchunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubChunkLighting {
    block: [u8; SUBCHUNK_VOLUME],
    sky: [u8; SUBCHUNK_VOLUME],
}

impl SubChunkLighting {
    /// Computes block and sky light for `storage` using its palette descriptors
    /// and the six cardinal neighbors for boundary emission/occlusion.
    pub(crate) fn compute(
        storage: &PalettedStorage,
        neighbors: SubChunkNeighbors<'_>,
        palette_info: &[BlockRenderInfo],
        resolve: &mut impl FnMut(&PaletteEntry) -> BlockRenderInfo,
    ) -> Self {
        let mut opaque = [false; SUBCHUNK_VOLUME];
        let mut block = [0u8; SUBCHUNK_VOLUME];
        let mut sky = [0u8; SUBCHUNK_VOLUME];

        for x in 0..16usize {
            for z in 0..16usize {
                for y in 0..16usize {
                    let idx = yzx_index(x, y, z);
                    let Some(&palette_index) = storage.indices.get(idx) else {
                        continue;
                    };
                    let info = palette_info
                        .get(usize::from(palette_index))
                        .copied()
                        .unwrap_or(BlockRenderInfo::AIR);
                    let is_opaque = info.layer == BlockRenderLayer::Opaque;
                    opaque[idx] = is_opaque;
                    block[idx] = info.emissive_light.min(15);
                }
            }
        }

        // Seed touching boundary cells with emitters from the six cardinal
        // neighbor subchunks. The emitter's light crosses the boundary at one
        // level less, matching the normal one-block attenuation below.
        for coordinate in 0..16i32 {
            for other in 0..16i32 {
                let boundary_samples = [
                    ([-1, coordinate, other], [0, coordinate, other]),
                    ([16, coordinate, other], [15, coordinate, other]),
                    ([coordinate, -1, other], [coordinate, 0, other]),
                    ([coordinate, 16, other], [coordinate, 15, other]),
                    ([coordinate, other, -1], [coordinate, other, 0]),
                    ([coordinate, other, 16], [coordinate, other, 15]),
                ];
                for (sample_pos, local_pos) in boundary_samples {
                    let Some(entry) = sample_entry(
                        storage,
                        neighbors,
                        sample_pos[0],
                        sample_pos[1],
                        sample_pos[2],
                    ) else {
                        continue;
                    };
                    let emission = resolve(entry).emissive_light.min(15);
                    if emission <= 1 {
                        continue;
                    }
                    let target = yzx_index(
                        local_pos[0] as usize,
                        local_pos[1] as usize,
                        local_pos[2] as usize,
                    );
                    if opaque[target] {
                        continue;
                    }
                    block[target] = block[target].max(emission - 1);
                }
            }
        }

        propagate(&mut block, &opaque);

        // Direct skylight: scan each column down from the top boundary until
        // the first opaque-layer cell. The up neighbor (when present) blocks
        // the whole column if it contains any opaque cell.
        if neighbors.up.is_none() && !opaque.contains(&true) {
            sky.fill(15);
            return Self { block, sky };
        }
        let mut sky_queue = VecDeque::new();
        for x in 0..16usize {
            for z in 0..16usize {
                let blocked_above = neighbors.up.is_some_and(|up| {
                    (0..16usize).any(|y| {
                        up.get(x, y, z)
                            .map(|entry| resolve(entry).layer == BlockRenderLayer::Opaque)
                            .unwrap_or(false)
                    })
                });
                let mut direct = !blocked_above;
                for y in (0..16usize).rev() {
                    let idx = yzx_index(x, y, z);
                    if opaque[idx] {
                        direct = false;
                        continue;
                    }
                    if direct {
                        sky[idx] = 15;
                        sky_queue.push_back(idx);
                    }
                }
            }
        }

        propagate_seeded(&mut sky, &opaque, sky_queue);

        Self { block, sky }
    }

    /// Returns `(block_light, sky_light)` at local block coordinates
    /// (`0..16` on each axis).
    pub(crate) fn cell_light(&self, x: i32, y: i32, z: i32) -> Option<(u8, u8)> {
        if !(0..16).contains(&x) || !(0..16).contains(&y) || !(0..16).contains(&z) {
            return None;
        }
        let idx = yzx_index(x as usize, y as usize, z as usize);
        Some((self.block[idx], self.sky[idx]))
    }
}

fn propagate(light: &mut [u8; SUBCHUNK_VOLUME], opaque: &[bool; SUBCHUNK_VOLUME]) {
    let mut queue = VecDeque::new();
    for (idx, &level) in light.iter().enumerate() {
        if level > 1 {
            queue.push_back(idx);
        }
    }
    propagate_seeded(light, opaque, queue);
}

fn propagate_seeded(
    light: &mut [u8; SUBCHUNK_VOLUME],
    opaque: &[bool; SUBCHUNK_VOLUME],
    mut queue: VecDeque<usize>,
) {
    while let Some(idx) = queue.pop_front() {
        let level = light[idx];
        if level <= 1 {
            continue;
        }
        let x = idx >> 8;
        let z = (idx >> 4) & 0x0F;
        let y = idx & 0x0F;
        let next = level - 1;
        let neighbors = [
            (x.wrapping_sub(1), y, z),
            (x + 1, y, z),
            (x, y.wrapping_sub(1), z),
            (x, y + 1, z),
            (x, y, z.wrapping_sub(1)),
            (x, y, z + 1),
        ];
        for (nx, ny, nz) in neighbors {
            if nx >= 16 || ny >= 16 || nz >= 16 {
                continue;
            }
            let nidx = yzx_index(nx, ny, nz);
            if opaque[nidx] || next <= light[nidx] {
                continue;
            }
            light[nidx] = next;
            if next > 1 {
                queue.push_back(nidx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_info(entry: &PaletteEntry) -> BlockRenderInfo {
        match entry {
            PaletteEntry::Runtime(0) => BlockRenderInfo::AIR,
            PaletteEntry::Runtime(1) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
            }
            PaletteEntry::Runtime(2) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 15)
            }
            PaletteEntry::Runtime(3) => {
                BlockRenderInfo::uniform(BlockRenderLayer::Cutout, 1, [255, 255, 255], false, 14)
            }
            _ => BlockRenderInfo::AIR,
        }
    }

    fn storage(palette_len: usize, cells: &[(usize, usize, usize, u16)]) -> PalettedStorage {
        let mut indices = vec![0u16; SUBCHUNK_VOLUME];
        for &(x, y, z, value) in cells {
            indices[yzx_index(x, y, z)] = value;
        }
        PalettedStorage {
            is_runtime: true,
            bits_per_block: 8,
            palette: (0..palette_len as i32).map(PaletteEntry::Runtime).collect(),
            indices,
        }
    }

    fn compute(storage: &PalettedStorage, neighbors: SubChunkNeighbors<'_>) -> SubChunkLighting {
        let palette_info: Vec<_> = storage.palette.iter().map(test_info).collect();
        SubChunkLighting::compute(storage, neighbors, &palette_info, &mut test_info)
    }

    #[test]
    fn every_cardinal_neighbor_seeds_the_matching_boundary() {
        let air = storage(1, &[]);
        let emitter = storage(
            3,
            &[
                (0, 8, 8, 2),
                (15, 8, 8, 2),
                (8, 0, 8, 2),
                (8, 15, 8, 2),
                (8, 8, 0, 2),
                (8, 8, 15, 2),
            ],
        );
        let light = compute(
            &air,
            SubChunkNeighbors {
                west: Some(&emitter),
                east: Some(&emitter),
                up: Some(&emitter),
                down: Some(&emitter),
                north: Some(&emitter),
                south: Some(&emitter),
            },
        );
        for (x, y, z) in [
            (0, 8, 8),
            (15, 8, 8),
            (8, 0, 8),
            (8, 15, 8),
            (8, 8, 0),
            (8, 8, 15),
        ] {
            assert_eq!(light.cell_light(x, y, z).unwrap().0, 14);
        }
    }

    #[test]
    fn open_sky_fast_path_preserves_emitter_light() {
        let lit = compute(&storage(4, &[(8, 8, 8, 3)]), SubChunkNeighbors::default());
        assert_eq!(lit.cell_light(8, 8, 8), Some((14, 15)));
        assert_eq!(lit.cell_light(8, 8, 9), Some((13, 15)));
        assert!(lit.sky.iter().all(|&level| level == 15));
    }

    #[test]
    fn block_light_falls_off_with_distance_and_stops_at_opaque_cells() {
        let open = storage(3, &[(4, 4, 4, 2)]);
        let lighting = compute(&open, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(4, 4, 4).unwrap().0, 15);
        assert_eq!(lighting.cell_light(5, 4, 4).unwrap().0, 14);
        assert_eq!(lighting.cell_light(6, 4, 4).unwrap().0, 13);
        assert_eq!(lighting.cell_light(4, 5, 4).unwrap().0, 14);

        // A single opaque neighbor is dark; light wraps around it through
        // open cells, so the adjacent diagonal cell still receives 13.
        let blocked = storage(3, &[(4, 4, 4, 2), (5, 4, 4, 1)]);
        let lighting = compute(&blocked, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(5, 4, 4).unwrap().0, 0);
        assert_eq!(lighting.cell_light(5, 5, 4).unwrap().0, 13);

        // A full opaque wall at x=5 encloses the emitter column; no cell on
        // the far side can receive light.
        let mut wall_cells = vec![(4, 4, 4, 2)];
        for y in 0..16 {
            for z in 0..16 {
                wall_cells.push((5, y, z, 1));
            }
        }
        let wall = storage(3, &wall_cells);
        let lighting = compute(&wall, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(5, 4, 4).unwrap().0, 0);
        assert_eq!(lighting.cell_light(6, 4, 4).unwrap().0, 0);
        assert_eq!(lighting.cell_light(5, 5, 4).unwrap().0, 0);
    }

    #[test]
    fn sky_light_fills_open_columns_and_stops_under_a_full_roof() {
        let open = storage(2, &[(4, 4, 4, 1)]);
        let lighting = compute(&open, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(0, 0, 0).unwrap().1, 15);
        assert_eq!(lighting.cell_light(4, 4, 4).unwrap().1, 0);
        assert_eq!(lighting.cell_light(4, 5, 4).unwrap().1, 15);

        let mut roof_cells = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                roof_cells.push((x, 8, z, 1));
            }
        }
        let roofed = storage(2, &roof_cells);
        let lighting = compute(&roofed, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(4, 4, 4).unwrap().1, 0);
        assert_eq!(lighting.cell_light(8, 9, 8).unwrap().1, 15);
        assert_eq!(lighting.cell_light(8, 8, 8).unwrap().1, 0);
    }

    #[test]
    fn sky_light_scatters_under_a_partial_roof() {
        let mut cells = Vec::new();
        for x in 7..=9 {
            for z in 7..=9 {
                cells.push((x, 8, z, 1));
            }
        }
        let storage = storage(2, &cells);
        let lighting = compute(&storage, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(6, 7, 8).unwrap().1, 15);
        assert_eq!(lighting.cell_light(7, 7, 8).unwrap().1, 14);
        assert_eq!(lighting.cell_light(8, 7, 8).unwrap().1, 13);
    }

    #[test]
    fn opaque_up_neighbor_columns_block_direct_sky() {
        let mut up_cells = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                up_cells.push((x, 0, z, 1));
            }
        }
        let up = storage(2, &up_cells);
        let current = storage(1, &[]);
        let lighting = compute(
            &current,
            SubChunkNeighbors {
                up: Some(&up),
                ..SubChunkNeighbors::default()
            },
        );
        assert_eq!(lighting.cell_light(0, 0, 0).unwrap().1, 0);
        assert_eq!(lighting.cell_light(8, 15, 8).unwrap().1, 0);
    }

    #[test]
    fn neighbor_boundary_emitter_seeds_touching_cell_at_one_lower_level() {
        let west = storage(3, &[(15, 8, 8, 2)]);
        let current = storage(1, &[]);
        let lighting = compute(
            &current,
            SubChunkNeighbors {
                west: Some(&west),
                ..SubChunkNeighbors::default()
            },
        );
        assert_eq!(lighting.cell_light(0, 8, 8).unwrap().0, 14);
        assert_eq!(lighting.cell_light(1, 8, 8).unwrap().0, 13);
        assert_eq!(lighting.cell_light(0, 9, 8).unwrap().0, 13);
    }

    #[test]
    fn non_opaque_emitter_seeds_its_own_cell() {
        let torch = storage(4, &[(3, 3, 3, 3)]);
        let lighting = compute(&torch, SubChunkNeighbors::default());
        assert_eq!(lighting.cell_light(3, 3, 3).unwrap().0, 14);
        assert_eq!(lighting.cell_light(4, 3, 3).unwrap().0, 13);
    }
}
