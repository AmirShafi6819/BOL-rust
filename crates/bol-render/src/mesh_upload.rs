//! GPU vertex/index buffer upload for `bol-mesh` chunk geometry (`IMPL-006`).
//!
//! `bol-render` only reads [`bol_mesh::PackedChunkVertex`]/[`bol_mesh::mesher::MeshBuffer`]
//! and uploads them as-is; it does not duplicate meshing, culling, or AO
//! logic, which stays entirely in `bol-mesh` per the project's layering
//! rules.

use bol_mesh::mesher::MeshBuffer;
use bol_mesh::vertex::PackedChunkVertex;
use wgpu::util::DeviceExt;

/// A chunk mesh's vertex/index buffers plus its 1-entry per-instance world
/// origin buffer, uploaded and ready to bind for drawing. `None` from
/// [`upload_mesh_buffer`] (not this type) represents an empty mesh; once
/// constructed, a [`GpuMesh`] always has at least one index.
pub struct GpuMesh {
    /// Packed vertex buffer (12 bytes/vertex, see [`bol_mesh::PackedChunkVertex`]).
    pub vertex_buffer: wgpu::Buffer,
    /// Per-instance world origin buffer (vertex buffer slot 1, 16 bytes:
    /// `[origin.x, origin.y, origin.z, 0.0]` as `f32`s), placed in world
    /// units matching the camera space. The vertex shader translates the
    /// packed local positions by this origin.
    pub instance_buffer: wgpu::Buffer,
    /// The world origin this mesh's subchunk was uploaded at (same values as
    /// `instance_buffer`'s `xyz`); used for CPU-side frustum AABB culling.
    pub origin: [f32; 3],
    /// `u32` index buffer.
    pub index_buffer: wgpu::Buffer,
    /// Number of indices to draw (`index_buffer`'s element count, not byte length).
    pub index_count: u32,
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
/// translucent) as vertex + index GPU buffers, plus a 1-entry per-instance
/// buffer carrying the subchunk's world `origin`. Returns `None` for an empty
/// buffer (no vertices or no indices) rather than creating a zero-sized,
/// undrawable buffer pair.
#[must_use]
pub fn upload_mesh_buffer(
    device: &wgpu::Device,
    label: &str,
    buffer: &MeshBuffer,
    origin: [f32; 3],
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
    // One instance per mesh: origin.xyz + a reserved 0.0 fourth component,
    // matching chunk_origin_instance_layout's 16-byte Float32x4 stride.
    let instance_data: [f32; 4] = [origin[0], origin[1], origin[2], 0.0];
    let instance_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} origin instance buffer")),
        contents: bytemuck::cast_slice(&instance_data),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(&format!("{label} index buffer")),
        contents: bytemuck::cast_slice(&buffer.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    Some(GpuMesh {
        vertex_buffer,
        instance_buffer,
        origin,
        index_buffer,
        index_count: u32::try_from(buffer.indices.len()).unwrap_or(u32::MAX),
    })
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
        assert!(upload_mesh_buffer(&device, "empty", &empty, [0.0; 3]).is_none());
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
        let mesh = upload_mesh_buffer(&device, "test quad", &buffer, [16.0, 0.0, -32.0])
            .expect("non-empty buffer must upload");
        assert_eq!(mesh.index_count, 6);
        // The uploaded origin round-trips for CPU-side culling.
        assert_eq!(mesh.origin, [16.0, 0.0, -32.0]);
        // The 1-entry instance buffer is 16 bytes (Float32x4 stride).
        assert_eq!(mesh.instance_buffer.size(), 16);
    }
}
