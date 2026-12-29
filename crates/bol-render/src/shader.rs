//! WGSL shader loading and compilation validation (`IMPL-006`).
//!
//! `wgpu`'s own `create_shader_module` does not return a `Result` -- shader
//! errors surface asynchronously through the device's error scope / uncaptured
//! error callback instead. This wraps that in a synchronous, testable
//! `Result` by pushing a validation error scope around the call.

/// A WGSL shader failed to parse or validate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderCompileError(pub String);

impl std::fmt::Display for ShaderCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WGSL shader compilation failed: {}", self.0)
    }
}

impl std::error::Error for ShaderCompileError {}

/// Compiles `source` as a WGSL shader module, surfacing any validation error
/// synchronously instead of only through `wgpu`'s uncaptured-error callback.
///
/// # Errors
///
/// Returns [`ShaderCompileError`] if `source` fails to parse or validate.
pub fn compile_wgsl(
    device: &wgpu::Device,
    label: &str,
    source: &str,
) -> Result<wgpu::ShaderModule, ShaderCompileError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let error = pollster::block_on(scope.pop());
    match error {
        Some(e) => Err(ShaderCompileError(e.to_string())),
        None => Ok(module),
    }
}

/// The chunk-terrain shader: unpacks [`bol_mesh::PackedChunkVertex`]'s 3x
/// `u32` words (see `crates/bol-mesh/src/vertex.rs` for the authoritative bit
/// layout this must match), applies the camera `view_proj` transform,
/// per-vertex AO darkening, biome tint, and block/sky light, then decodes the
/// quad's `uv_corner` (2 bits) and `texture_layer_id` (16 bits) into atlas UVs
/// and samples the bound terrain atlas at the tile each vertex selects.
///
/// The atlas grid geometry (columns per row, tile edge length in pixels)
/// comes in through a small uniform (`AtlasParams`, group 0 binding 1) that
/// [`crate::renderer::Renderer::upload_terrain_atlas`] keeps in sync with the
/// bound atlas texture. The grid math mirrors [`crate::atlas::tile_uv`]; the
/// two must stay in lockstep.
///
/// Bit layout (must stay in lockstep with `bol-mesh`'s `PackedChunkVertex::pack`):
/// - `word0`: `x:5 | y:5 | z:5 | normal:3 | ao:2 | uv:2 | block_light:4 | sky_light:4`
/// - `word1`: `texture_layer_id:16 | flags:16`
/// - `word2`: `r:8 | g:8 | b:8 | spare:8`
pub const CHUNK_SHADER_SOURCE: &str = r#"
struct CameraUniform {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0)
var<uniform> camera: CameraUniform;

// Atlas grid geometry mirrored from bol-render's `atlas` module
// (`PackedAtlas::tiles_per_row` / `tile_size`); trailing fields only pad the
// struct to the 16-byte alignment the uniform address space requires.
struct AtlasParams {
    tiles_per_row: f32,
    tile_size: f32,
    pad_a: f32,
    pad_b: f32,
};
@group(0) @binding(1)
var<uniform> atlas_params: AtlasParams;

@group(1) @binding(0)
var atlas_texture: texture_2d<f32>;
@group(1) @binding(1)
var atlas_sampler: sampler;

struct VertexInput {
    @location(0) word0: u32,
    @location(1) word1: u32,
    @location(2) word2: u32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) tint: vec3<f32>,
    @location(1) light: f32,
    @location(2) atlas_uv: vec2<f32>,
};

fn ao_factor(ao_level: u32) -> f32 {
    return 0.5 + 0.5 * (f32(ao_level) / 3.0);
}

@vertex
fn vs_main(model: VertexInput) -> VertexOutput {
    let x = f32(model.word0 & 0x1Fu);
    let y = f32((model.word0 >> 5u) & 0x1Fu);
    let z = f32((model.word0 >> 10u) & 0x1Fu);
    let ao = (model.word0 >> 18u) & 0x03u;
    let uv_corner = (model.word0 >> 20u) & 0x03u;
    let block_light = f32((model.word0 >> 22u) & 0x0Fu);
    let sky_light = f32((model.word0 >> 26u) & 0x0Fu);

    let texture_layer_id = model.word1 & 0xFFFFu;

    let r = f32(model.word2 & 0xFFu) / 255.0;
    let g = f32((model.word2 >> 8u) & 0xFFu) / 255.0;
    let b = f32((model.word2 >> 16u) & 0xFFu) / 255.0;

    // Decode the 2-bit quad corner into tile-local UV. The mesher emits
    // corners 0..3 = bottom-left, bottom-right, top-right, top-left (in
    // texture space, v = 0 is the top row of the atlas image). The half-texel
    // inset keeps nearest filtering from bleeding across the atlas seam.
    let half_texel = 0.5 / atlas_params.tile_size;
    let um = f32(uv_corner & 1u);
    let vm = f32(uv_corner >> 1u);
    let local_u = half_texel + um * (1.0 - 2.0 * half_texel);
    let local_v = half_texel + vm * (1.0 - 2.0 * half_texel);

    // Map the tile index row-major onto the tiles_per_row-column grid.
    let tile_x = f32(texture_layer_id % u32(atlas_params.tiles_per_row));
    let tile_y = f32(texture_layer_id / u32(atlas_params.tiles_per_row));

    let world_pos = vec3<f32>(x, y, z);

    var out: VertexOutput;
    out.clip_position = camera.view_proj * vec4<f32>(world_pos, 1.0);
    out.tint = vec3<f32>(r, g, b);
    out.light = ao_factor(ao) * max(block_light, sky_light) / 15.0;
    out.atlas_uv = vec2<f32>(
        (tile_x + local_u) / atlas_params.tiles_per_row,
        (tile_y + local_v) / atlas_params.tiles_per_row,
    );
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let sampled = textureSample(atlas_texture, atlas_sampler, in.atlas_uv);
    let lit = sampled.rgb * in.tint * max(in.light, 0.05);
    return vec4<f32>(lit, sampled.a);
}
"#;

/// Fullscreen blit shader: samples the offscreen scene color target and
/// presents it to the surface. Kept in a separate module/const from the chunk
/// shader so the scene pass and the presentation pass stay independent.
pub const BLIT_SHADER_SOURCE: &str = r#"
@group(0) @binding(0)
var scene_texture: texture_2d<f32>;
@group(0) @binding(1)
var scene_sampler: sampler;

struct BlitOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> BlitOutput {
    let x = f32((vertex_index << 1u) & 2u);
    let y = f32(vertex_index & 2u);
    var out: BlitOutput;
    out.clip_position = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@fragment
fn fs_main(in: BlitOutput) -> @location(0) vec4<f32> {
    return textureSample(scene_texture, scene_sampler, in.uv);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use bol_mesh::vertex::{Face, FLAG_TRANSLUCENT, PackedChunkVertex};

    #[test]
    fn valid_blit_shader_compiles_without_error() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let result = compile_wgsl(&device, "blit shader test", BLIT_SHADER_SOURCE);
        assert!(result.is_ok(), "blit shader must compile: {result:?}");
    }

    #[test]
    fn valid_chunk_shader_compiles_without_error() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let result = compile_wgsl(&device, "chunk shader test", CHUNK_SHADER_SOURCE);
        assert!(result.is_ok(), "chunk shader must compile: {result:?}");
    }

    #[test]
    fn chunk_shader_uv_and_layer_decode_bits_match_packed_vertex_layout() {
        // The shader unpacks uv_corner at word0 bits 20-21 and
        // texture_layer_id from word1's low 16 bits. Lock those offsets to
        // bol-mesh's authoritative pack function so a future repacking of
        // PackedChunkVertex cannot silently desync the shader decode.
        let vertex = PackedChunkVertex::pack(
            1,
            2,
            3,
            Face::South,
            3,
            2,
            15,
            15,
            77,
            FLAG_TRANSLUCENT,
            [255, 255, 255],
        );
        assert_eq!((vertex.word0 >> 20) & 0x03, 2, "uv_corner bits moved");
        assert_eq!(
            (vertex.word0 >> 22) & 0x0F, 15,
            "block_light bits moved past uv_corner"
        );
        assert_eq!(vertex.word1 & 0xFFFF, 77, "texture_layer_id bits moved");
        assert_eq!(vertex.word1 >> 16, FLAG_TRANSLUCENT, "flags bits moved");
    }

    #[test]
    fn malformed_wgsl_source_is_rejected_with_a_clear_error() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let broken = "this is not valid WGSL at all {{{";
        let result = compile_wgsl(&device, "broken shader test", broken);
        assert!(result.is_err(), "malformed WGSL must be rejected");
    }

    #[test]
    fn offscreen_triangle_shader_still_compiles_for_regression_safety() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let source = r#"
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
"#;
        assert!(compile_wgsl(&device, "regression shader test", source).is_ok());
    }
}
