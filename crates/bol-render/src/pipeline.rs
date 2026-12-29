//! Chunk terrain render pipeline: bind group layouts, vertex buffer layout,
//! and the depth-tested `wgpu::RenderPipeline` that draws `bol-mesh` output
//! using [`crate::shader::CHUNK_SHADER_SOURCE`] (`IMPL-006`).

use crate::shader::{BLIT_SHADER_SOURCE, CHUNK_SHADER_SOURCE, ShaderCompileError, compile_wgsl};

/// Depth buffer format used throughout the renderer; kept as a single
/// constant so the pipeline, the depth texture, and the render pass all stay
/// in lockstep.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The chunk terrain pipeline plus the bind group layouts callers need to
/// build matching bind groups (camera uniform + atlas grid params in group 0,
/// texture+sampler in group 1).
#[derive(Debug)]
pub struct ChunkPipeline {
    /// The compiled, depth-tested render pipeline.
    pub pipeline: wgpu::RenderPipeline,
    /// Group 0: the `view_proj` uniform buffer (binding 0) and the terrain
    /// atlas grid params uniform buffer (binding 1).
    pub camera_bind_group_layout: wgpu::BindGroupLayout,
    /// Group 1: a texture + sampler binding pair (the block/terrain atlas).
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
}

/// Errors building a [`ChunkPipeline`].
#[derive(Debug)]
pub enum PipelineError {
    /// The embedded chunk shader failed to compile (should not happen for the
    /// project's own shader source, but the real device-side validation
    /// result is surfaced rather than assumed).
    Shader(ShaderCompileError),
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shader(e) => write!(f, "chunk pipeline shader error: {e}"),
        }
    }
}

impl std::error::Error for PipelineError {}

/// Group layout for a filterable 2D texture + sampler pair, shared by the
/// chunk terrain texture binding and the presentation blit.
fn texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("bol-render texture bind group layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// The 12-byte (`3 x u32`) vertex buffer layout matching
/// [`bol_mesh::PackedChunkVertex`] exactly: one `Uint32` attribute per word,
/// at shader locations `0`, `1`, `2` (see `CHUNK_SHADER_SOURCE`'s
/// `VertexInput`).
fn packed_chunk_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
        0 => Uint32,
        1 => Uint32,
        2 => Uint32,
    ];
    wgpu::VertexBufferLayout {
        array_stride: 12,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

impl ChunkPipeline {
    /// Builds the chunk terrain pipeline for a surface/target of
    /// `color_format`, depth-tested against [`DEPTH_FORMAT`].
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError::Shader`] if the embedded chunk shader fails
    /// device-side validation.
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
    ) -> Result<Self, PipelineError> {
        let shader = compile_wgsl(device, "bol-render chunk shader", CHUNK_SHADER_SOURCE)
            .map_err(PipelineError::Shader)?;

        let camera_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("bol-render camera bind group layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // Terrain atlas grid params (tiles per row, tile edge
                    // length in px) consumed by the chunk shader's UV decode
                    // (IMPL-013); see `atlas::tile_uv` for the Rust mirror.
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let texture_bind_group_layout = texture_bind_group_layout(device);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bol-render chunk pipeline layout"),
            bind_group_layouts: &[
                Some(&camera_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bol-render chunk pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(packed_chunk_vertex_layout())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            pipeline,
            camera_bind_group_layout,
            texture_bind_group_layout,
        })
    }

    /// Builds a group-0 bind group binding `camera_buffer` as the view/proj
    /// uniform (binding 0) and `atlas_params_buffer` as the terrain atlas
    /// grid params uniform (binding 1: `[tiles_per_row, tile_size, 0, 0]` as
    /// four `f32`s, matching the chunk shader's `AtlasParams` struct).
    #[must_use]
    pub fn create_camera_bind_group(
        &self,
        device: &wgpu::Device,
        camera_buffer: &wgpu::Buffer,
        atlas_params_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bol-render camera bind group"),
            layout: &self.camera_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: atlas_params_buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Builds a group-1 bind group binding the given texture view + sampler.
    #[must_use]
    pub fn create_texture_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bol-render texture bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }
}

/// Presentation blit pipeline: draws a fullscreen triangle sampling the
/// offscreen scene color target onto the swapchain surface. Surface textures
/// only need `RENDER_ATTACHMENT`; all readback/capture happens on the scene
/// target instead.
#[derive(Debug)]
pub struct BlitPipeline {
    /// The compiled blit render pipeline.
    pub pipeline: wgpu::RenderPipeline,
    /// Group 0: the offscreen scene texture + sampler.
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
}

impl BlitPipeline {
    /// Builds the blit pipeline targeting a surface with `target_format`.
    ///
    /// # Errors
    ///
    /// Returns [`PipelineError::Shader`] if the blit shader fails validation.
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
    ) -> Result<Self, PipelineError> {
        let shader = compile_wgsl(device, "bol-render blit shader", BLIT_SHADER_SOURCE)
            .map_err(PipelineError::Shader)?;
        let texture_bind_group_layout = texture_bind_group_layout(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bol-render blit pipeline layout"),
            bind_group_layouts: &[Some(&texture_bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bol-render blit pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(Self {
            pipeline,
            texture_bind_group_layout,
        })
    }

    /// Builds the group-0 bind group binding the scene texture + sampler.
    #[must_use]
    pub fn create_texture_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bol-render blit bind group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_chunk_vertex_layout_has_the_expected_12_byte_stride() {
        // Must match bol-mesh's PackedChunkVertex exactly: 3 x u32 = 12 bytes.
        assert_eq!(packed_chunk_vertex_layout().array_stride, 12);
    }

    #[test]
    fn chunk_pipeline_builds_successfully_on_available_adapter() {
        let Some((device, _queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let pipeline = ChunkPipeline::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
        assert!(pipeline.is_ok(), "pipeline build failed: {pipeline:?}");
    }

    #[test]
    fn camera_and_texture_bind_groups_can_be_created() {
        let Some((device, queue)) = crate::test_support::request_test_device() else {
            eprintln!("skipping: no wgpu adapter available in this environment");
            return;
        };
        let pipeline = ChunkPipeline::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb)
            .expect("pipeline must build");

        use wgpu::util::DeviceExt;
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("test camera buffer"),
            contents: bytemuck::bytes_of(&crate::camera::CameraUniform::identity()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        // 16-byte uniform matching the chunk shader's `AtlasParams` struct.
        let atlas_params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("test atlas params buffer"),
            contents: bytemuck::bytes_of(&[1.0f32, 1.0f32, 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let _camera_bind_group =
            pipeline.create_camera_bind_group(&device, &camera_buffer, &atlas_params_buffer);

        let texture = crate::texture::upload_rgba8(
            &device,
            &queue,
            "test atlas",
            1,
            1,
            &[255, 255, 255, 255],
        )
        .expect("1x1 texture upload must succeed");
        let sampler = texture.sampler.expect("color texture must have a sampler");
        let _texture_bind_group =
            pipeline.create_texture_bind_group(&device, &texture.view, &sampler);
    }
}
