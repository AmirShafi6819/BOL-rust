//! Per-quad back-to-front index sorting for translucent subchunk meshes
//! (`IMPL-026`).
//!
//! `bol-mesh` emits each quad as six indices (two triangles sharing a
//! diagonal). [`Renderer`](crate::renderer::Renderer) already sorts whole
//! translucent mesh buckets farthest-first per frame (`IMPL-018`), but that
//! cannot order overlapping translucent quads inside one bucket. This module
//! reorders each bucket's six-index quad groups by squared camera distance to
//! the quad's world-space centroid (farthest first) with the original quad
//! index as a deterministic tie-break, while preserving each quad's six
//! indices verbatim so the mesher's diagonal flip and triangle winding (and
//! therefore back-face culling) are unchanged.

use std::fmt;

use bol_mesh::vertex::PackedChunkVertex;
use glam::Vec3;

/// Number of indices in one quad emitted by `bol-mesh` (two triangles).
pub const QUAD_INDEX_COUNT: usize = 6;

/// Why a translucent index list could not be validated or sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslucentSortError {
    /// The index list length is not a multiple of [`QUAD_INDEX_COUNT`] (`6`),
    /// so it cannot be split into complete two-triangle quads.
    IndexCountNotMultipleOfSix {
        /// Actual number of indices supplied.
        count: usize,
    },
    /// A quad references a vertex outside the mesh's vertex array.
    IndexOutOfBounds {
        /// The offending vertex index.
        index: u32,
        /// Number of vertices in the mesh.
        vertex_count: usize,
    },
}

impl fmt::Display for TranslucentSortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IndexCountNotMultipleOfSix { count } => write!(
                f,
                "translucent index count {count} is not a multiple of {QUAD_INDEX_COUNT}"
            ),
            Self::IndexOutOfBounds {
                index,
                vertex_count,
            } => write!(
                f,
                "translucent index {index} is out of bounds for {vertex_count} vertex/vertices"
            ),
        }
    }
}

impl std::error::Error for TranslucentSortError {}

/// Validates that `indices` splits into complete quads of six indices and
/// every referenced vertex is within `vertex_count`.
///
/// # Errors
///
/// Returns [`TranslucentSortError::IndexCountNotMultipleOfSix`] if the length
/// is not divisible by `6`, or [`TranslucentSortError::IndexOutOfBounds`] for
/// the first index `>= vertex_count`.
pub(crate) fn validate_translucent_indices(
    vertex_count: usize,
    indices: &[u32],
) -> Result<(), TranslucentSortError> {
    if indices.len() % QUAD_INDEX_COUNT != 0 {
        return Err(TranslucentSortError::IndexCountNotMultipleOfSix {
            count: indices.len(),
        });
    }
    for &index in indices {
        if !usize::try_from(index).is_ok_and(|value| value < vertex_count) {
            return Err(TranslucentSortError::IndexOutOfBounds {
                index,
                vertex_count,
            });
        }
    }
    Ok(())
}

/// World-space centroid of one quad: the mean of the unique vertex positions
/// referenced by its six indices plus the subchunk `origin`.
fn quad_centroid(
    vertices: &[PackedChunkVertex],
    quad: [u32; QUAD_INDEX_COUNT],
    origin: [f32; 3],
) -> Vec3 {
    let mut seen = [0u32; QUAD_INDEX_COUNT];
    let mut seen_len = 0usize;
    let mut local_sum = Vec3::ZERO;
    for index in quad {
        if seen[..seen_len].contains(&index) {
            continue;
        }
        seen[seen_len] = index;
        seen_len += 1;
        // Validation ran before this helper, so every index is in bounds.
        let pos = vertices[index as usize].pos_units();
        local_sum += Vec3::new(
            f32::from(pos[0]) / 16.0,
            f32::from(pos[1]) / 16.0,
            f32::from(pos[2]) / 16.0,
        );
    }
    // `seen_len >= 1` because a quad always has six indices.
    let centroid = local_sum / seen_len as f32;
    centroid + Vec3::from_array(origin)
}

/// Returns a copy of `indices` with each six-index quad group reordered
/// farthest-first by squared distance from `view_position` to the quad's
/// world-space centroid (`origin + local vertex positions`).
///
/// Ties keep the original quad order, making the result deterministic for
/// equal-distance or symmetric quads. The six indices within each quad are
/// never reordered, preserving existing diagonal flips and triangle winding.
///
/// # Errors
///
/// Returns [`TranslucentSortError`] if `indices` is not a multiple of six or
/// references a vertex outside `vertices`.
pub fn sort_translucent_indices(
    vertices: &[PackedChunkVertex],
    indices: &[u32],
    origin: [f32; 3],
    view_position: Vec3,
) -> Result<Vec<u32>, TranslucentSortError> {
    validate_translucent_indices(vertices.len(), indices)?;
    let mut quads: Vec<(f32, usize, [u32; QUAD_INDEX_COUNT])> =
        Vec::with_capacity(indices.len() / QUAD_INDEX_COUNT);
    for (quad_index, chunk) in indices.chunks_exact(QUAD_INDEX_COUNT).enumerate() {
        let quad = [chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5]];
        let centroid = quad_centroid(vertices, quad, origin);
        let distance_sq = (centroid - view_position).length_squared();
        quads.push((distance_sq, quad_index, quad));
    }
    // Farthest first (`b` before `a` for larger distance); equal distances
    // fall back to ascending original quad index.
    quads.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut sorted = Vec::with_capacity(indices.len());
    for (_, _, quad) in quads {
        sorted.extend_from_slice(&quad);
    }
    Ok(sorted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_mesh::vertex::Face;

    fn vertex(x: u8, y: u8, z: u8) -> PackedChunkVertex {
        PackedChunkVertex::pack(x, y, z, Face::South, 3, 0, 15, 15, 0, 0, [255, 255, 255])
    }

    /// Two overlapping quads in one mesh: quad A spans local x `0..=4` and
    /// quad B spans local x `4..=8`, both at `y 4..=8`, `z = 8`. With origin
    /// `[-4, 0, 0]` their world centroids are `(-2, 6, 8)` and `(2, 6, 8)`.
    fn two_overlapping_quads() -> (Vec<PackedChunkVertex>, Vec<u32>) {
        let vertices = vec![
            vertex(0, 4, 8),
            vertex(4, 4, 8),
            vertex(4, 8, 8),
            vertex(0, 8, 8),
            vertex(4, 4, 8),
            vertex(8, 4, 8),
            vertex(8, 8, 8),
            vertex(4, 8, 8),
        ];
        // Quad A uses the normal diagonal; quad B uses different indices and
        // a reversed winding to prove group contents/order are preserved.
        let indices = vec![0, 1, 2, 2, 3, 0, 4, 6, 5, 4, 7, 6];
        (vertices, indices)
    }

    #[test]
    fn sorts_quads_far_to_near_and_flips_with_camera() {
        let (vertices, indices) = two_overlapping_quads();
        let origin = [-4.0, 0.0, 0.0];
        let quad_a = [0, 1, 2, 2, 3, 0];
        let quad_b = [4, 6, 5, 4, 7, 6];

        // From x = -6, quad A (-2, 6, 8) is nearer than quad B (2, 6, 8),
        // so far quad B must be emitted first.
        let from_left =
            sort_translucent_indices(&vertices, &indices, origin, Vec3::new(-6.0, 8.0, 24.0))
                .expect("valid mesh sorts");
        let expected_left: Vec<u32> = quad_b.iter().chain(quad_a.iter()).copied().collect();
        assert_eq!(from_left, expected_left);

        // From x = 14 the order flips: quad A is farther and emits first.
        let from_right =
            sort_translucent_indices(&vertices, &indices, origin, Vec3::new(14.0, 8.0, 24.0))
                .expect("valid mesh sorts");
        let expected_right: Vec<u32> = quad_a.iter().chain(quad_b.iter()).copied().collect();
        assert_eq!(from_right, expected_right);
        assert_eq!(from_right.len(), indices.len());
    }

    #[test]
    fn equal_distance_ties_keep_original_quad_order_deterministically() {
        let (vertices, indices) = two_overlapping_quads();
        let origin = [-4.0, 0.0, 0.0];
        // x = 0 is the midpoint between the two quad centroids x = -2 and 2.
        let camera = Vec3::new(0.0, 8.0, 24.0);
        let first = sort_translucent_indices(&vertices, &indices, origin, camera)
            .expect("valid mesh sorts");
        assert_eq!(first, indices);
        for _ in 0..4 {
            let again = sort_translucent_indices(&vertices, &indices, origin, camera)
                .expect("valid mesh sorts");
            assert_eq!(again, indices, "tie order must be deterministic");
        }

        // Identical centroids are also a tie and keep upload order.
        let duplicate_indices = vec![0, 1, 2, 2, 3, 0, 4, 6, 5, 4, 7, 6];
        let mut coincident = vertices.clone();
        for (dst, src) in [(4, 0), (5, 1), (6, 2), (7, 3)] {
            coincident[dst] = vertices[src];
        }
        let tied = sort_translucent_indices(
            &coincident,
            &duplicate_indices,
            [0.0; 3],
            Vec3::new(50.0, -20.0, 7.0),
        )
        .expect("valid mesh sorts");
        assert_eq!(tied, duplicate_indices);
    }

    #[test]
    fn rejects_non_multiple_of_six_and_out_of_bounds_indices() {
        let (vertices, indices) = two_overlapping_quads();

        for count in [1usize, 5, 7, 11] {
            let bad = &indices[..count];
            assert_eq!(
                sort_translucent_indices(&vertices, bad, [0.0; 3], Vec3::ZERO),
                Err(TranslucentSortError::IndexCountNotMultipleOfSix { count })
            );
        }

        let mut out_of_bounds = indices.clone();
        out_of_bounds[4] = 8; // exactly one past the last valid vertex (7)
        assert_eq!(
            sort_translucent_indices(&vertices, &out_of_bounds, [0.0; 3], Vec3::ZERO),
            Err(TranslucentSortError::IndexOutOfBounds {
                index: 8,
                vertex_count: vertices.len(),
            })
        );

        // Empty index lists are valid (empty sorted output).
        assert_eq!(
            sort_translucent_indices(&[], &[], [0.0; 3], Vec3::ZERO),
            Ok(Vec::new())
        );

        // Indices without vertices are rejected, not silently skipped.
        assert_eq!(
            sort_translucent_indices(&[], &[0, 1, 2, 2, 1, 0], [0.0; 3], Vec3::ZERO),
            Err(TranslucentSortError::IndexOutOfBounds {
                index: 0,
                vertex_count: 0,
            })
        );
    }

    #[test]
    fn error_messages_identify_the_violation() {
        let multiple = TranslucentSortError::IndexCountNotMultipleOfSix { count: 5 };
        assert!(multiple.to_string().contains("5"));
        assert!(multiple.to_string().contains("multiple of 6"));
        let bounds = TranslucentSortError::IndexOutOfBounds {
            index: 9,
            vertex_count: 3,
        };
        assert!(bounds.to_string().contains("9"));
        assert!(bounds.to_string().contains("3 vertex"));
    }
}
