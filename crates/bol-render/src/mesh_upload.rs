//! GPU vertex/index buffer upload for `bol-mesh` chunk geometry (`IMPL-006`).
//!
//! `bol-render` only reads [`bol_mesh::PackedChunkVertex`]/[`bol_mesh::mesher::MeshBuffer`]
//! and uploads them as-is; it does not duplicate meshing, culling, or AO
//! logic, which stays entirely in `bol-mesh` per the project's layering
//! rules.

use bol_mesh::mesher::MeshBuffer;
use bol_mesh::vertex::PackedChunkVertex;
use wgpu::util::DeviceExt;

use crate::translucent::{TranslucentSortError, validate_translucent_indices};

/// A chunk mesh's vertex/index buffers, uploaded and ready to bind for
/// drawing. `None` from [`upload_mesh_buffer`] (not this type) represents an
/// empty mesh; once constructed, a [`GpuMesh`] always has at least one index.
pub struct GpuMesh {
    /// Packed vertex buffer (12 bytes/vertex, see [`bol_mesh::PackedChunkVertex`]).
    pub vertex_buffer: wgpu::Buffer,
    /// `u32` index buffer.
    pub index_buffer: wgpu::Buffer,
    /// Number of indices to draw (`index_buffer`'s element count, not byte length).
    pub index_count: u32,
}

/// A translucent chunk mesh whose index buffer is rewritten each frame with
/// quads sorted back-to-front by camera distance (`IMPL-026`).
///
/// Vertex data stays static in [`vertex_buffer`](Self::vertex_buffer); the GPU
/// [`index_buffer`](Self::index_buffer) carries `COPY_DST` usage so
/// [`Renderer`](crate::renderer::Renderer) can upload the sorted order with
/// `Queue::write_buffer` before drawing. The CPU copies of [`vertices`](Self::vertices)
/// and [`indices`](Self::indices) are kept for that per-frame sort. `None` from
/// [`upload_translucent_mesh_buffer`] represents an empty bucket; once
/// constructed, a `TranslucentGpuMesh` always has at least one index.
pub struct TranslucentGpuMesh {
    /// Packed vertex buffer (12 bytes/vertex).
    pub vertex_buffer: wgpu::Buffer,
    /// `u32` index buffer created with `INDEX | COPY_DST` usage.
    pub index_buffer: wgpu::Buffer,
    /// Number of indices to draw (unchanged by per-frame ordering).
    pub index_count: u32,
    /// CPU copy of the vertices, used to compute quad centroids each frame.
    pub vertices: Vec<PackedChunkVertex>,
    /// CPU copy of the uploaded index list, the source for each frame's sort.
    pub indices: Vec<u32>,
}

/// Converts packed vertices to their exact little-endian GPU byte
/// representation (`word0`, `word1`, `word2`, each 4 bytes LE) without any
/// `unsafe` transmutation -- `PackedChunkVertex` does not implement
/// `bytemuck::Pod` (defined in `bol-mesh`, out of this crate's scope to
/// modify), so this builds the byte buffer explicitly instead.
fn vertices_to_bytes(vertices: &[PackedChunkVertex]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vertices.len() * 12);
    for vertex in vertices {
        bytes.extend_from_slice(&vertex.word0.to_le_bytes());
        bytes.extend_from_slice(&vertex.word1.to_le_bytes());
        bytes.extend_from_slice(&vertex.word2.to_le_bytes());
    }
    bytes
}

/// Uploads one [`MeshBuffer`] (one render-layer bucket: opaque, cutout, or
/// translucent) as vertex + index GPU buffers. Returns `None` for an empty
/// buffer (no vertices or no indices) rather than creating a zero-sized,
/// undrawable buffer pair.
#[must_use]
pub fn upload_mesh_buffer(
    device: &wgpu::Device,
    label: &str,
    buffer: &MeshBuffer,
) -> Option<GpuMesh> {
    if buffer.vertices.is_empty() || buffer.indices.is_empty() {
        return None;
    }
    let vertex_bytes = vertices_to_bytes(&buffer.vertices);
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} vertex buffer")),
        contents: &vertex_bytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} index buffer")),
        contents: bytemuck::cast_slice(&buffer.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    Some(GpuMesh {
        vertex_buffer,
        index_buffer,
        index_count: u32::try_from(buffer.indices.len()).unwrap_or(u32::MAX),
    })
}

/// Uploads one translucent [`MeshBuffer`] with a CPU-retained vertex/index
/// copy and a copy-destination-capable index buffer so the renderer can write
/// a per-frame back-to-front sorted index order (`IMPL-026`).
///
/// Returns `Ok(None)` when `buffer.indices` is empty (nothing to draw, matching
/// [`upload_mesh_buffer`]'s empty-buffer contract). A non-empty index list is
/// validated as complete six-index quads referencing existing vertices before
/// any GPU buffer is created; indices with no vertices are rejected as
/// out-of-bounds rather than silently skipped.
///
/// # Errors
///
/// Returns [`TranslucentSortError`] when the index count is not a multiple of
/// six or an index is out of bounds.
pub fn upload_translucent_mesh_buffer(
    device: &wgpu::Device,
    label: &str,
    buffer: &MeshBuffer,
) -> Result<Option<TranslucentGpuMesh>, TranslucentSortError> {
    if buffer.indices.is_empty() {
        return Ok(None);
    }
    validate_translucent_indices(buffer.vertices.len(), &buffer.indices)?;
    let vertex_bytes = vertices_to_bytes(&buffer.vertices);
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} vertex buffer")),
        contents: &vertex_bytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} index buffer")),
        contents: bytemuck::cast_slice(&buffer.indices),
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
    });
    Ok(Some(TranslucentGpuMesh {
        vertex_buffer,
        index_buffer,
        index_count: u32::try_from(buffer.indices.len()).unwrap_or(u32::MAX),
        vertices: buffer.vertices.clone(),
        indices: buffer.indices.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_mesh::vertex::Face;

    fn sample_vertex(x: u8) -> PackedChunkVertex {
        PackedChunkVertex::pack(x, 0, 0, Face::Up, 0, 0, 15, 15, 7, 0, [255, 255, 255])
    }

    #[test]
    fn vertices_to_bytes_produces_12_bytes_per_vertex_little_endian() {
        let vertices = [sample_vertex(1), sample_vertex(2)];
        let bytes = vertices_to_bytes(&vertices);
        assert_eq!(bytes.len(), 24);
        assert_eq!(&bytes[0..4], &vertices[0].word0.to_le_bytes());
        assert_eq!(&bytes[4..8], &vertices[0].word1.to_le_bytes());
        assert_eq!(&bytes[8..12], &vertices[0].word2.to_le_bytes());
        assert_eq!(&bytes[12..16], &vertices[1].word0.to_le_bytes());
    }

    #[test]
    fn vertices_to_bytes_handles_empty_slice() {
        assert!(vertices_to_bytes(&[]).is_empty());
    }

    #[test]
    fn upload_mesh_buffer_returns_none_for_empty_buffer() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let empty = MeshBuffer {
            vertices: Vec::new(),
            indices: Vec::new(),
        };
        assert!(upload_mesh_buffer(&device, "empty", &empty).is_none());
    }

    #[test]
    fn upload_mesh_buffer_uploads_a_single_quad() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let buffer = MeshBuffer {
            vertices: vec![
                sample_vertex(0),
                sample_vertex(1),
                sample_vertex(2),
                sample_vertex(3),
            ],
            indices: vec![0, 1, 2, 2, 3, 0],
        };
        let mesh = upload_mesh_buffer(&device, "test quad", &buffer)
            .expect("non-empty buffer must upload");
        assert_eq!(mesh.index_count, 6);
    }
}
