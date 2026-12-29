//! Reusable, long-lived renderer (`IMPL-006` follow-up): owns the `wgpu`
//! surface, device, queue, chunk pipeline, depth buffer, camera uniform,
//! texture bind group, and uploaded chunk meshes, and exposes one-frame
//! operations suitable for a persistent `bol-client` run loop:
//! [`Renderer::new`], [`Renderer::update_camera`],
//! [`Renderer::upload_chunk_meshes`], [`Renderer::render`],
//! [`Renderer::render_and_capture`], and [`Renderer::resize`].
//!
//! The smoke-test harness in [`crate::window`] is implemented on top of this
//! type, so the exact code path exercised by the renderer tests is the code
//! path a real client will use.

use std::sync::Arc;

use bol_mesh::mesher::MeshBuffer;
use wgpu::util::DeviceExt;
use wgpu::{
    Color, CompositeAlphaMode, Device, Instance, PresentMode, Queue, Surface, SurfaceConfiguration,
    TextureFormat, TextureUsages,
};
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::AdapterSummary;
use crate::atlas::PackedAtlas;
use crate::camera::{Camera, CameraUniform};
use crate::device::request_device;
use crate::mesh_upload::{GpuMesh, upload_mesh_buffer};
use crate::pipeline::{BlitPipeline, ChunkPipeline, PipelineError};
use crate::texture::{
    GpuTexture, TextureUploadError, create_color_target, create_depth_texture, upload_rgba8,
};

/// Clear color used behind rendered geometry (also the value the smoke tests
/// assert at pixels geometry does not cover).
pub const CLEAR_COLOR: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// Errors from creating or driving a [`Renderer`].
#[derive(Debug)]
pub enum RendererError {
    /// `wgpu` could not create a surface from the window handle.
    Surface(wgpu::CreateSurfaceError),
    /// No adapter was compatible with the created surface.
    NoCompatibleAdapter,
    /// The compatible adapter could not produce a device/queue.
    Device(wgpu::RequestDeviceError),
    /// A render pipeline (chunk or presentation blit) failed to build (e.g.
    /// shader validation).
    Pipeline(PipelineError),
    /// No texture format supports the offscreen scene target's required
    /// usages (render attachment + copy source + texture binding).
    NoSceneFormat,
    /// The built-in placeholder texture failed to upload (only possible on
    /// an internal invariant violation: a 1x1 RGBA8 buffer is always valid).
    Texture(TextureUploadError),
    /// A terrain atlas upload declared a tile grid that does not match its
    /// pixel dimensions: `pack_atlas_rgba8` emits a full square grid
    /// (`width == height == tiles_per_row * tile_size`), the shader's UV
    /// decode relies on that, and the whole grid must stay within the
    /// shader-safe 4096px bound (f32 UV precision). The upload is rejected
    /// before touching the GPU rather than rendering a garbled atlas.
    AtlasLayoutMismatch {
        /// Tile grid columns the atlas declared.
        tiles_per_row: u32,
        /// Tile edge length in pixels the atlas declared.
        tile_size: u32,
        /// Atlas pixel width provided.
        width: u32,
        /// Atlas pixel height provided.
        height: u32,
    },
    /// Acquiring the next surface texture did not yield a usable texture.
    AcquireFrame(&'static str),
    /// Waiting for the GPU / mapping a readback buffer failed.
    Poll(String),
    /// The readback buffer could not be mapped for CPU access.
    BufferMap(String),
    /// The mapping callback's channel was dropped before it reported.
    MapChannelClosed,
}

impl std::fmt::Display for RendererError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surface(e) => write!(f, "surface creation failed: {e}"),
            Self::NoCompatibleAdapter => write!(f, "no adapter was compatible with the surface"),
            Self::Device(e) => write!(f, "device request failed: {e}"),
            Self::Pipeline(e) => write!(f, "render pipeline build failed: {e}"),
            Self::NoSceneFormat => {
                write!(f, "no texture format supports the offscreen scene target")
            }
            Self::Texture(e) => write!(f, "placeholder texture upload failed: {e}"),
            Self::AtlasLayoutMismatch {
                tiles_per_row,
                tile_size,
                width,
                height,
            } => write!(
                f,
                "terrain atlas layout mismatch: a {tiles_per_row}x{tiles_per_row} grid of \
                 {tile_size}px tiles needs a {}x{}px image, got {width}x{height} (max 4096x4096)",
                tiles_per_row.saturating_mul(tile_size),
                tiles_per_row.saturating_mul(tile_size)
            ),
            Self::AcquireFrame(reason) => {
                write!(f, "could not acquire a surface texture: {reason}")
            }
            Self::Poll(e) => write!(f, "device poll failed: {e}"),
            Self::BufferMap(e) => write!(f, "readback buffer mapping failed: {e}"),
            Self::MapChannelClosed => {
                write!(f, "readback mapping callback channel closed unexpectedly")
            }
        }
    }
}

impl std::error::Error for RendererError {}

/// Bytes per row for a `width`-pixel RGBA8 texture copy, padded up to
/// `wgpu`'s required [`wgpu::COPY_BYTES_PER_ROW_ALIGNMENT`] (256 bytes).
fn padded_bytes_per_row(width: u32) -> u32 {
    let unpadded = width * 4;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(alignment) * alignment
}

/// Render usages required of the offscreen scene target: rendered into,
/// sampled by the presentation blit, and copied out for frame capture.
fn scene_target_usages() -> TextureUsages {
    TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING
}

/// Picks the first color format (preferring the surface format so the blit
/// round-trip is color-space consistent) that supports the scene target's
/// required usages on `adapter`.
fn select_scene_format(adapter: &wgpu::Adapter, preferred: TextureFormat) -> Option<TextureFormat> {
    let required = scene_target_usages();
    let candidates = [
        preferred,
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Rgba8Unorm,
        TextureFormat::Bgra8Unorm,
    ];
    candidates.into_iter().find(|format| {
        adapter
            .get_texture_format_features(*format)
            .allowed_usages
            .contains(required)
    })
}

/// Tightly-packed pixel bytes read back from a rendered frame.
#[derive(Debug)]
pub struct CapturedFrame {
    /// Width of the captured frame, in pixels.
    pub width: u32,
    /// Height of the captured frame, in pixels.
    pub height: u32,
    /// Pixel format the `pixels` bytes are encoded in.
    pub format: TextureFormat,
    /// Tightly-packed pixel bytes, row-major, top-to-bottom.
    pub pixels: Vec<u8>,
}

/// A long-lived renderer bound to one window/surface.
///
/// Created once from the real window (on the main thread, under winit's
/// `ApplicationHandler` `resumed` callback in a real client), then driven
/// per frame: update the camera, upload/replace chunk meshes when the world
/// changes, and call [`Renderer::render`]. Resize handling is explicit via
/// [`Renderer::resize`].
pub struct Renderer {
    window: Arc<Window>,
    _instance: Instance,
    surface: Surface<'static>,
    adapter_summary: AdapterSummary,
    adapter_name: String,
    device: Device,
    queue: Queue,
    config: SurfaceConfiguration,
    pipeline: ChunkPipeline,
    blit_pipeline: BlitPipeline,
    _blit_sampler: wgpu::Sampler,
    scene_texture: GpuTexture,
    blit_bind_group: wgpu::BindGroup,
    depth_texture: GpuTexture,
    camera: Camera,
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,
    // Uniform consumed by the chunk shader's atlas UV decode
    // (`AtlasParams`: tiles per row, tile edge length in px, + 2 f32 padding
    // for uniform-address-space alignment). Kept in sync with the bound atlas
    // texture by `upload_terrain_atlas`.
    atlas_params_buffer: wgpu::Buffer,
    /// Grid geometry of the currently bound terrain texture.
    atlas_tiles_per_row: u32,
    atlas_tile_size: u32,
    // Kept alive alongside the bind group that references it: either the
    // built-in 1x1 white placeholder or the last uploaded terrain atlas.
    _terrain_texture: GpuTexture,
    texture_bind_group: wgpu::BindGroup,
    meshes: Vec<GpuMesh>,
}

impl Renderer {
    /// Creates a renderer bound to `window` and the event loop's
    /// `display_handle` (obtained from
    /// [`winit::event_loop::ActiveEventLoop::owned_display_handle`]): creates
    /// the surface, selects the best compatible adapter under ADR-0004's
    /// hardware-over-software policy, requests the device/queue, configures
    /// the surface for the window's current inner size, builds the chunk
    /// pipeline and depth buffer, and installs a 1x1 white placeholder
    /// texture.
    ///
    /// The display handle is required by `wgpu` 31 for GL/EGL presentation
    /// (especially on Wayland); omitting it makes the hardware GL adapter
    /// report the surface as unsupported and silently falls back to a
    /// software rasterizer.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError`] if any of the surface/adapter/device/
    /// pipeline setup steps fail.
    pub fn new(
        window: Arc<Window>,
        display_handle: OwnedDisplayHandle,
    ) -> Result<Self, RendererError> {
        let instance = Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(
            display_handle,
        )));
        let surface = instance
            .create_surface(window.clone())
            .map_err(RendererError::Surface)?;

        // ADR-0004: enumerate all adapters, keep those compatible with this
        // surface, and apply the hardware-over-software policy rather than
        // letting `request_adapter` pick an arbitrary backend (which on the
        // reference host prefers software Vulkan over hardware GL).
        let compatible: Vec<_> = crate::enumerate_adapters(&instance)
            .into_iter()
            .filter(|(adapter, _)| adapter.is_surface_supported(&surface))
            .collect();
        let summaries: Vec<_> = compatible.iter().map(|(_, summary)| *summary).collect();
        let best_summary =
            crate::select_best_adapter(&summaries).ok_or(RendererError::NoCompatibleAdapter)?;
        let adapter = compatible
            .into_iter()
            .find(|(_, summary)| *summary == best_summary)
            .map(|(adapter, _)| adapter)
            .ok_or(RendererError::NoCompatibleAdapter)?;
        let adapter_name = adapter.get_info().name;

        let (device, queue) =
            request_device(&adapter, "bol-render window device").map_err(RendererError::Device)?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .first()
            .copied()
            .unwrap_or(TextureFormat::Bgra8UnormSrgb);
        let scene_format =
            select_scene_format(&adapter, format).ok_or(RendererError::NoSceneFormat)?;

        // A minimized/not-yet-sized window may report 0 in either dimension;
        // wgpu requires a non-zero surface configuration, so clamp to 1 and
        // keep ignoring zero-sized resize requests later.
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let config = SurfaceConfiguration {
            // GL swapchain surfaces support render-attachment only; readback
            // happens on the offscreen scene target, never on the surface.
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: caps
                .present_modes
                .first()
                .copied()
                .unwrap_or(PresentMode::Fifo),
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(CompositeAlphaMode::Opaque),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let pipeline = ChunkPipeline::new(&device, format).map_err(RendererError::Pipeline)?;
        let blit_pipeline = BlitPipeline::new(&device, format).map_err(RendererError::Pipeline)?;
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bol-render scene blit sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let scene_texture = create_color_target(&device, scene_format, width, height);
        let blit_bind_group =
            blit_pipeline.create_texture_bind_group(&device, &scene_texture.view, &blit_sampler);
        let depth_texture = create_depth_texture(&device, width, height);

        let camera = Camera::new(width as f32 / height as f32);
        let mut camera_uniform = CameraUniform::identity();
        camera_uniform.update(&camera);
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bol-render window camera buffer"),
            contents: bytemuck::bytes_of(&camera_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        // Terrain atlas grid params consumed by the chunk shader's UV decode.
        // Starts matching the 1x1 white placeholder texture (one 1px tile);
        // `upload_terrain_atlas` rewrites it together with the texture bind
        // group. Four f32s: tiles_per_row, tile_size, + padding to the 16
        // bytes the WGSL uniform address space requires for the struct.
        let atlas_params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bol-render atlas params buffer"),
            contents: bytemuck::bytes_of(&[1.0f32, 1.0f32, 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_bind_group = pipeline.create_camera_bind_group(
            &device,
            &camera_buffer,
            &atlas_params_buffer,
        );

        let placeholder_texture = upload_rgba8(
            &device,
            &queue,
            "bol-render placeholder atlas",
            1,
            1,
            &[255, 255, 255, 255],
        )
        .map_err(RendererError::Texture)?;
        let placeholder_sampler = placeholder_texture
            .sampler
            .as_ref()
            .expect("color texture always has a sampler");
        let texture_bind_group = pipeline.create_texture_bind_group(
            &device,
            &placeholder_texture.view,
            placeholder_sampler,
        );

        Ok(Self {
            window,
            _instance: instance,
            surface,
            adapter_summary: best_summary,
            adapter_name,
            device,
            queue,
            config,
            pipeline,
            blit_pipeline,
            _blit_sampler: blit_sampler,
            scene_texture,
            blit_bind_group,
            depth_texture,
            camera,
            camera_buffer,
            camera_bind_group,
            atlas_params_buffer,
            atlas_tiles_per_row: 1,
            atlas_tile_size: 1,
            _terrain_texture: placeholder_texture,
            texture_bind_group,
            meshes: Vec::new(),
        })
    }

    /// The window this renderer is bound to.
    #[must_use]
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// Current render-target width in pixels (never zero).
    #[must_use]
    pub fn width(&self) -> u32 {
        self.config.width
    }

    /// Current render-target height in pixels (never zero).
    #[must_use]
    pub fn height(&self) -> u32 {
        self.config.height
    }

    /// Which backend/device type was selected (ADR-0004 hardware-over-software
    /// policy); usable by the client to log the active graphics device.
    #[must_use]
    pub fn adapter_summary(&self) -> AdapterSummary {
        self.adapter_summary
    }

    /// Human-readable name of the selected graphics adapter (for startup
    /// diagnostics/logging).
    #[must_use]
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// The surface color format this renderer was configured with.
    #[must_use]
    pub fn format(&self) -> TextureFormat {
        self.config.format
    }

    /// The current camera state (aspect updated by [`Renderer::resize`]).
    #[must_use]
    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Replaces the camera state used for the next frame's uniform upload.
    pub fn update_camera(&mut self, camera: &Camera) {
        self.camera = *camera;
    }

    /// Number of non-empty chunk meshes currently uploaded and drawn each
    /// frame.
    #[must_use]
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Replaces all uploaded chunk meshes with the non-empty entries of
    /// `meshes` and returns how many GPU meshes are now bound for drawing.
    ///
    /// Empty [`MeshBuffer`]s are skipped (matching [`upload_mesh_buffer`]'s
    /// contract) so they do not become undrawable zero-sized GPU buffers.
    pub fn upload_chunk_meshes(&mut self, meshes: &[MeshBuffer]) -> usize {
        self.meshes.clear();
        for (index, buffer) in meshes.iter().enumerate() {
            if let Some(gpu_mesh) = upload_mesh_buffer(
                &self.device,
                &format!("bol-render chunk mesh {index}"),
                buffer,
            ) {
                self.meshes.push(gpu_mesh);
            }
        }
        self.meshes.len()
    }

    /// Grid geometry of the terrain texture currently bound for chunk
    /// rendering: `(tiles_per_row, tile_size_px)`. `(1, 1)` is the built-in
    /// white placeholder installed by [`Renderer::new`]; a real atlas upload
    /// replaces both values (e.g. `(2, 16)` for a 2x2-grid atlas of
    /// [`bol_assets::fallback::FALLBACK_TILE_SIZE`] tiles).
    #[must_use]
    pub fn terrain_atlas_info(&self) -> (u32, u32) {
        (self.atlas_tiles_per_row, self.atlas_tile_size)
    }

    /// Uploads `atlas` (typically built by [`crate::atlas::pack_atlas_rgba8`]
    /// or [`crate::atlas::build_fallback_atlas`]) as the terrain atlas texture
    /// bound for all subsequent chunk draws, replacing the built-in 1x1 white
    /// placeholder.
    ///
    /// The chunk shader decodes each vertex' `texture_layer_id` onto the
    /// atlas' `tiles_per_row`-column grid of `tile_size`-pixel tiles, so the
    /// declared grid must match the packed image's pixel dimensions exactly;
    /// a mismatch is rejected with [`RendererError::AtlasLayoutMismatch`]
    /// (grid vs pixels) or [`RendererError::Texture`] (byte length) instead of
    /// rendering a garbled atlas.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::AtlasLayoutMismatch`] if `atlas`'s grid is
    /// degenerate or does not match its pixel dimensions, and
    /// [`RendererError::Texture`] if the GPU upload itself fails.
    pub fn upload_terrain_atlas(&mut self, atlas: &PackedAtlas) -> Result<(), RendererError> {
        const MAX_ATLAS_PIXELS: u32 = 4096;

        let (width, height) = atlas.pixel_size();
        let expected_width = atlas.tiles_per_row.checked_mul(atlas.tile_size);
        // `pack_atlas_rgba8`/`build_fallback_atlas` always emit a full square
        // grid (`width == height == tiles_per_row * tile_size`); the shader's
        // UV decode divides both axes by `tiles_per_row` and relies on it.
        let layout_ok = atlas.tiles_per_row >= 1
            && atlas.tile_size >= 1
            && expected_width == Some(width)
            && height == width
            && width <= MAX_ATLAS_PIXELS
            && height <= MAX_ATLAS_PIXELS;
        if !layout_ok {
            return Err(RendererError::AtlasLayoutMismatch {
                tiles_per_row: atlas.tiles_per_row,
                tile_size: atlas.tile_size,
                width,
                height,
            });
        }

        let texture = upload_rgba8(
            &self.device,
            &self.queue,
            "bol-render terrain atlas",
            width,
            height,
            &atlas.rgba,
        )
        .map_err(RendererError::Texture)?;
        let sampler = texture
            .sampler
            .as_ref()
            .expect("color texture always has a sampler");
        self.texture_bind_group = self
            .pipeline
            .create_texture_bind_group(&self.device, &texture.view, sampler);

        // Keep the shader's grid params in lockstep with the bound texture.
        self.queue.write_buffer(
            &self.atlas_params_buffer,
            0,
            bytemuck::bytes_of(&[
                f32::from(atlas.tiles_per_row),
                f32::from(atlas.tile_size),
                0.0f32,
                0.0f32,
            ]),
        );
        self.atlas_tiles_per_row = atlas.tiles_per_row;
        self.atlas_tile_size = atlas.tile_size;
        self._terrain_texture = texture;
        Ok(())
    }

    /// Handles a surface size change: reconfigures the surface, recreates the
    /// depth buffer, and updates the camera aspect ratio. Zero dimensions
    /// (minimized window) are ignored rather than producing a degenerate
    /// surface/projection.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if width == self.config.width && height == self.config.height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        let scene_format = self.scene_texture.format;
        self.scene_texture = create_color_target(&self.device, scene_format, width, height);
        self.blit_bind_group = self.blit_pipeline.create_texture_bind_group(
            &self.device,
            &self.scene_texture.view,
            &self._blit_sampler,
        );
        self.depth_texture = create_depth_texture(&self.device, width, height);
        self.camera.resize(width, height);
    }

    /// Renders one frame to the current surface texture and presents it.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::AcquireFrame`] if the surface texture could
    /// not be acquired.
    pub fn render(&mut self) -> Result<(), RendererError> {
        self.render_impl(false).map(|_| ())
    }

    /// Renders one frame, presents it, and returns the rendered pixels read
    /// back to host memory (used by tests and frame-capture tooling).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError`] if surface acquisition, readback mapping, or
    /// device polling fails.
    pub fn render_and_capture(&mut self) -> Result<CapturedFrame, RendererError> {
        self.render_impl(true)?
            .ok_or(RendererError::MapChannelClosed)
    }

    fn render_impl(&mut self, capture: bool) -> Result<Option<CapturedFrame>, RendererError> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout => {
                return Err(RendererError::AcquireFrame("timeout"));
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                return Err(RendererError::AcquireFrame("occluded"));
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                return Err(RendererError::AcquireFrame("outdated"));
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                return Err(RendererError::AcquireFrame("lost"));
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(RendererError::AcquireFrame("validation error"));
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut camera_uniform = CameraUniform::identity();
        camera_uniform.update(&self.camera);
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&camera_uniform));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("bol-render window encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bol-render scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_texture.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_texture.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline.pipeline);
            pass.set_bind_group(0, &self.camera_bind_group, &[]);
            pass.set_bind_group(1, &self.texture_bind_group, &[]);
            for mesh in &self.meshes {
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
            }
        }

        // Present the offscreen scene target onto the surface with a
        // fullscreen triangle. This keeps the surface render-attachment-only
        // (GL-compatible) while readback happens on the scene target.
        {
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bol-render blit pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_pipeline(&self.blit_pipeline.pipeline);
            blit_pass.set_bind_group(0, &self.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
        }

        let readback = if capture {
            let width = self.config.width;
            let height = self.config.height;
            let bytes_per_row = padded_bytes_per_row(width);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("bol-render window readback buffer"),
                size: u64::from(bytes_per_row) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.scene_texture.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            Some(buffer)
        } else {
            None
        };

        self.queue.submit(std::iter::once(encoder.finish()));

        let captured = if let Some(buffer) = readback {
            let slice = buffer.slice(..);
            let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result.map_err(|e| e.to_string()));
            });
            self.device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: None,
                })
                .map_err(|e| RendererError::Poll(e.to_string()))?;
            rx.recv()
                .map_err(|_| RendererError::MapChannelClosed)?
                .map_err(RendererError::BufferMap)?;
            let padded_row_bytes = padded_bytes_per_row(self.config.width);
            let tight_row_bytes = self.config.width * 4;
            let pixels = {
                let mapped = slice
                    .get_mapped_range()
                    .map_err(|e| RendererError::BufferMap(e.to_string()))?;
                if padded_row_bytes == tight_row_bytes {
                    mapped.to_vec()
                } else {
                    // Strip the 256-byte row padding so CapturedFrame stays
                    // tightly packed regardless of window width.
                    let mut tight =
                        Vec::with_capacity((tight_row_bytes * self.config.height) as usize);
                    for row in 0..self.config.height {
                        let start = (row * padded_row_bytes) as usize;
                        tight.extend_from_slice(&mapped[start..start + tight_row_bytes as usize]);
                    }
                    tight
                }
            };
            buffer.unmap();
            Some(CapturedFrame {
                width: self.config.width,
                height: self.config.height,
                format: self.scene_texture.format,
                pixels,
            })
        } else {
            None
        };

        self.queue.present(frame);
        Ok(captured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_layout_mismatch_reports_declared_vs_provided_grid() {
        let err = RendererError::AtlasLayoutMismatch {
            tiles_per_row: 2,
            tile_size: 16,
            width: 31,
            height: 32,
        };
        let msg = err.to_string();
        assert!(msg.contains("2x2 grid"), "unexpected message: {msg}");
        assert!(msg.contains("got 31x32"), "unexpected message: {msg}");
    }

    #[test]
    fn padded_bytes_per_row_aligns_rgba8_rows_to_256_bytes() {
        // 64 px * 4 = 256 bytes: already aligned.
        assert_eq!(padded_bytes_per_row(64), 256);
        // 80 px * 4 = 320 bytes -> padded to 512.
        assert_eq!(padded_bytes_per_row(80), 512);
        // 1 px * 4 = 4 bytes -> padded to 256.
        assert_eq!(padded_bytes_per_row(1), 256);
        // 800 px * 4 = 3200 bytes -> 3328 (13 * 256).
        assert_eq!(padded_bytes_per_row(800), 3328);
        for width in [1u32, 3, 17, 64, 80, 96, 127, 640, 1920] {
            assert_eq!(padded_bytes_per_row(width) % 256, 0);
            assert!(padded_bytes_per_row(width) >= width * 4);
        }
    }
}
