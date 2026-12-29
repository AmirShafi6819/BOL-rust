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
/// per-vertex AO darkening, biome tint, and block/sky light, then samples the
/// tile selected by `texture_layer_id` from the bound terrain atlas.
///
/// Bit layout (must stay in lockstep with `bol-mesh`'s `PackedChunkVertex::pack`):
/// - `word0`: `x:5 | y:5 | z:5 | normal:3 | ao:2 | uv:2 | block_light:4 | sky_light:4`
/// - `word1`: `texture_layer_id:16 | flags:16`
/// - `word2`: `r:8 | g:8 | b:8 | spare:8`
///
/// Atlas contract (must stay in lockstep with [`crate::atlas`]):
/// - row-major grid of `16x16`-texel tiles (`ATLAS_TILE_SIZE = 16u`);
/// - `texture_layer_id` selects tile `layer % cols`, `layer / cols`; layers
///   outside the atlas grid fall back to tile `0` (missing-texture tile);
/// - `uv_corner` (`0..=3`) selects the face corners in `bol-mesh`'s
///   `face_corners` order: `0` = bottom-left `(0,0)`, `1` = bottom-right
///   `(1,0)`, `2` = top-right `(1,1)`, `3` = top-left `(0,1)`. The UV is
///   interpolated across the face and quantized to a texel center so nearest
///   sampling never bleeds into adjacent atlas tiles.
///
/// Material entry points: `fs_main` returns straight-alpha lit color (used
/// by the opaque and alpha-blended translucent pipelines) and `fs_cutout`
/// discards fragments whose sampled atlas alpha is below `0.5` (cutout
/// pipeline, e.g. leaves).
///
/// World placement (`IMPL-016`): vertex buffer slot 1 is a per-instance
/// world-origin attribute (`@location(3)`, one instance per uploaded mesh);
/// the vertex shader translates the packed local position into camera/world
/// space with `world_pos = local + origin.xyz`, so one subchunk mesh can be
/// drawn at any world position.
pub const CHUNK_SHADER_SOURCE: &str = r#"
const ATLAS_TILE_SIZE: u32 = 16u;

struct CameraUniform {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0)
var<uniform> camera: CameraUniform;

@group(1) @binding(0)
var atlas_texture: texture_2d<f32>;
@group(1) @binding(1)
var atlas_sampler: sampler;

struct VertexInput {
    @location(0) word0: u32,
    @location(1) word1: u32,
    @location(2) word2: u32,
    // Per-instance subchunk world origin from vertex buffer slot 1
    // (`xyz` in world units matching the camera; `.w` reserved, 0.0).
    @location(3) origin: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) tint: vec3<f32>,
    @location(1) light: f32,
    @location(2) tile_uv: vec2<f32>,
    @location(3) @interpolate(flat) tile_index: u32,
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

    let r = f32(model.word2 & 0xFFu) / 255.0;
    let g = f32((model.word2 >> 8u) & 0xFFu) / 255.0;
    let b = f32((model.word2 >> 16u) & 0xFFu) / 255.0;

    let world_pos = vec3<f32>(x, y, z) + model.origin.xyz;
    // bol-mesh face corner order: 0=BL, 1=BR, 2=TR, 3=TL.
    let corner_u = select(0.0, 1.0, uv_corner == 1u || uv_corner == 2u);
    let corner_v = select(0.0, 1.0, uv_corner >= 2u);

    var out: VertexOutput;
    out.clip_position = camera.view_proj * vec4<f32>(world_pos, 1.0);
    out.tint = vec3<f32>(r, g, b);
    out.light = ao_factor(ao) * max(block_light, sky_light) / 15.0;
    out.tile_uv = vec2<f32>(corner_u, corner_v);
    out.tile_index = model.word1 & 0xFFFFu;
    return out;
}

fn sample_terrain(in: VertexOutput) -> vec4<f32> {
    let dims = textureDimensions(atlas_texture);
    let cols = max(dims.x / ATLAS_TILE_SIZE, 1u);
    let rows = max(dims.y / ATLAS_TILE_SIZE, 1u);
    let tile_count = cols * rows;
    let tile = select(in.tile_index, 0u, in.tile_index >= tile_count);
    let col = tile % cols;
    let row = tile / cols;
    let origin = vec2<f32>(f32(col * ATLAS_TILE_SIZE), f32(row * ATLAS_TILE_SIZE));

    // Quantize to the selected texel center inside this tile so nearest
    // sampling cannot bleed into a neighboring atlas tile at face edges.
    let clamped_uv = clamp(in.tile_uv, vec2<f32>(0.0), vec2<f32>(0.999));
    let texel = floor(clamped_uv * f32(ATLAS_TILE_SIZE));
    let atlas_dims = vec2<f32>(f32(dims.x), f32(dims.y));
    let atlas_uv = (origin + texel + 0.5) / atlas_dims;

    let sampled = textureSample(atlas_texture, atlas_sampler, atlas_uv);
    let lit = sampled.rgb * in.tint * max(in.light, 0.05);
    return vec4<f32>(lit, sampled.a);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return sample_terrain(in);
}

@fragment
fn fs_cutout(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = sample_terrain(in);
    if (color.a < 0.5) {
        discard;
    }
    return color;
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
