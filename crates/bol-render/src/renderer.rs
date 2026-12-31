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

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::{Aabb3f, Frustum};
use wgpu::util::DeviceExt;
use wgpu::{
    Color, CompositeAlphaMode, Device, Instance, PresentMode, Queue, Surface, SurfaceConfiguration,
    TextureFormat, TextureUsages,
};
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::AdapterSummary;
use crate::atlas::{
    ATLAS_HEIGHT, ATLAS_WIDTH, AtlasMipError, TILE_SIZE, fallback_atlas_rgba,
    generate_tile_mip_chain,
};
use crate::camera::{Camera, CameraUniform};
use crate::device::request_device;
use crate::mesh_upload::{
    GpuMesh, TranslucentGpuMesh, upload_mesh_buffer, upload_translucent_mesh_buffer,
};
use crate::pipeline::{BlitPipeline, ChunkPipeline, MaterialPass, PipelineError};
use crate::texture::{
    GpuTexture, TextureUploadError, create_color_target, create_depth_texture,
    upload_rgba8_mipmapped,
};
use crate::translucent::{
    TranslucentSortError, sort_translucent_indices, validate_translucent_indices,
};

/// Clear color used behind rendered geometry (also the value the smoke tests
/// assert at pixels geometry does not cover).
pub const CLEAR_COLOR: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// Clean-room daylight sky color used by the client when it enables sky/fog
/// rendering (the renderer's default remains [`CLEAR_COLOR`] for tests and
/// headless capture harnesses).
pub const SKY_CLEAR_COLOR: Color = Color {
    r: 0.47,
    g: 0.65,
    b: 0.91,
    a: 1.0,
};

/// Sky clear color and linear distance-fog configuration for [`Renderer`].
#[derive(Debug, Clone, Copy)]
pub struct SkySettings {
    /// Color cleared behind rendered geometry.
    pub clear_color: Color,
    /// Color blended toward with linear distance fog.
    pub fog_color: Color,
    /// Distance where fog begins, in blocks.
    pub fog_start: f32,
    /// Distance where fog reaches full `fog_color`, in blocks; a non-positive
    /// or non-finite span disables fog.
    pub fog_end: f32,
}

impl SkySettings {
    /// Creates a sky/fog configuration.
    #[must_use]
    pub const fn new(clear_color: Color, fog_color: Color, fog_start: f32, fog_end: f32) -> Self {
        Self {
            clear_color,
            fog_color,
            fog_start,
            fog_end,
        }
    }

    /// Whether the fog span is finite and positive.
    #[must_use]
    pub fn fog_enabled(&self) -> bool {
        self.fog_start.is_finite()
            && self.fog_end.is_finite()
            && self.fog_end > self.fog_start
            && self.fog_end > 0.0
    }
}

impl Default for SkySettings {
    fn default() -> Self {
        Self::new(CLEAR_COLOR, CLEAR_COLOR, 0.0, 0.0)
    }
}

/// Validates terrain-atlas dimensions, generates the tile-safe mip chain,
/// and uploads it as a mipmapped RGBA8 texture. Shared by the default
/// fallback atlas and [`Renderer::upload_terrain_atlas`].
fn upload_terrain_atlas_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<GpuTexture, RendererError> {
    if width == 0 || height == 0 || width % TILE_SIZE != 0 || height % TILE_SIZE != 0 {
        return Err(RendererError::InvalidAtlasDimensions { width, height });
    }
    let levels = generate_tile_mip_chain(width, height, rgba).map_err(|error| match error {
        AtlasMipError::SizeMismatch { got, expected } => {
            RendererError::Texture(TextureUploadError::SizeMismatch { got, expected })
        }
        AtlasMipError::ZeroSized | AtlasMipError::NotTileAligned { .. } => {
            RendererError::InvalidAtlasDimensions { width, height }
        }
    })?;
    upload_rgba8_mipmapped(device, queue, label, &levels).map_err(RendererError::Texture)
}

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
    /// Terrain atlas dimensions are zero or not multiples of
    /// [`crate::atlas::TILE_SIZE`].
    InvalidAtlasDimensions {
        /// Width supplied by the caller, in pixels.
        width: u32,
        /// Height supplied by the caller, in pixels.
        height: u32,
    },
    /// A terrain texture (fallback atlas or uploaded atlas) failed to upload.
    Texture(TextureUploadError),
    /// Acquiring the next surface texture did not yield a usable texture.
    AcquireFrame(&'static str),
    /// Waiting for the GPU / mapping a readback buffer failed.
    Poll(String),
    /// The readback buffer could not be mapped for CPU access.
    BufferMap(String),
    /// The mapping callback's channel was dropped before it reported.
    MapChannelClosed,
    /// A translucent mesh bucket had malformed indices (not complete
    /// six-index quads or out-of-bounds vertex references) and was rejected
    /// before upload/sorting.
    InvalidTranslucentMesh(TranslucentSortError),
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
            Self::InvalidAtlasDimensions { width, height } => write!(
                f,
                "terrain atlas dimensions {width}x{height} must be non-zero multiples of {}",
                crate::atlas::TILE_SIZE
            ),
            Self::Texture(e) => write!(f, "terrain texture upload failed: {e}"),
            Self::AcquireFrame(reason) => {
                write!(f, "could not acquire a surface texture: {reason}")
            }
            Self::Poll(e) => write!(f, "device poll failed: {e}"),
            Self::BufferMap(e) => write!(f, "readback buffer mapping failed: {e}"),
            Self::MapChannelClosed => {
                write!(f, "readback mapping callback channel closed unexpectedly")
            }
            Self::InvalidTranslucentMesh(e) => {
                write!(f, "invalid translucent mesh: {e}")
            }
        }
    }
}

impl std::error::Error for RendererError {}

/// Squared distance from `camera_position` to the center of the `16^3`
/// subchunk AABB anchored at `origin`.
fn subchunk_distance_sq(origin: [f32; 3], camera_position: glam::Vec3) -> f32 {
    let center = glam::Vec3::new(origin[0] + 8.0, origin[1] + 8.0, origin[2] + 8.0);
    (center - camera_position).length_squared()
}

/// Array index of a [`MaterialPass`] in the renderer's per-pass mesh buckets.
const fn pass_index(pass: MaterialPass) -> usize {
    match pass {
        MaterialPass::Opaque => 0,
        MaterialPass::Cutout => 1,
        MaterialPass::Translucent => 2,
    }
}

/// Validates a translucent [`MeshBuffer`] before an upload mutates renderer
/// state. Empty buffers follow the existing upload contract (skipped without
/// error); non-empty buffers must contain complete six-index quads with
/// in-bounds vertex references.
fn validate_translucent_mesh_buffer(buffer: &MeshBuffer) -> Result<(), TranslucentSortError> {
    if buffer.indices.is_empty() {
        return Ok(());
    }
    validate_translucent_indices(buffer.vertices.len(), &buffer.indices)
}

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

/// A [`SubChunkMesh`] placed at a world-space origin for frustum-culled,
/// multi-subchunk rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedSubChunk {
    /// World-space position of the subchunk's local `(0,0,0)` corner, in
    /// blocks; local vertices `0..=16` are translated by this amount in the
    /// vertex shader. Must be finite.
    pub origin: [f32; 3],
    /// Per-material-pass geometry for this subchunk.
    pub mesh: SubChunkMesh,
}

/// GPU geometry stored for one uploaded mesh bucket.
enum PlacedGeometry {
    /// Static opaque/cutout geometry, also used by the legacy
    /// [`Renderer::upload_chunk_meshes`] opaque upload path.
    Static(GpuMesh),
    /// Translucent geometry with CPU source data so its GPU index buffer can
    /// be re-sorted back-to-front each frame (`IMPL-026`).
    Translucent(TranslucentGpuMesh),
}

impl PlacedGeometry {
    fn vertex_buffer(&self) -> &wgpu::Buffer {
        match self {
            Self::Static(gpu) => &gpu.vertex_buffer,
            Self::Translucent(gpu) => &gpu.vertex_buffer,
        }
    }

    fn index_buffer(&self) -> &wgpu::Buffer {
        match self {
            Self::Static(gpu) => &gpu.index_buffer,
            Self::Translucent(gpu) => &gpu.index_buffer,
        }
    }

    fn index_count(&self) -> u32 {
        match self {
            Self::Static(gpu) => gpu.index_count,
            Self::Translucent(gpu) => gpu.index_count,
        }
    }
}

/// One uploaded GPU bucket plus the world placement/culling data needed to
/// draw it.
struct PlacedMesh {
    geometry: PlacedGeometry,
    origin: [f32; 3],
    /// Index of this mesh's `vec3<f32>` origin inside the renderer's shared
    /// instance-origin vertex buffer.
    instance_slot: u32,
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
    sky: SkySettings,
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,
    // Kept alive alongside the bind group that references it.
    terrain_texture: GpuTexture,
    texture_bind_group: wgpu::BindGroup,
    /// Uploaded GPU meshes bucketed by [`MaterialPass`] (opaque, cutout,
    /// translucent), drawn in [`MaterialPass::ALL`] order each frame after
    /// view-frustum culling against each mesh's `origin` AABB. Opaque and
    /// cutout meshes draw in upload order; translucent meshes are sorted
    /// back-to-front by camera distance every frame at bucket granularity and
    /// per-quad within each bucket (`IMPL-026`).
    meshes: [Vec<PlacedMesh>; 3],
    /// Shared vertex buffer (slot 1, instance-step) holding one `vec3<f32>`
    /// world origin per uploaded mesh; `None` when no meshes are uploaded.
    instance_buffer: Option<wgpu::Buffer>,
    /// Number of mesh buckets drawn in the most recent frame.
    drawn_mesh_count: usize,
    /// Number of mesh buckets culled by the view frustum in the most recent
    /// frame.
    culled_mesh_count: usize,
    /// Indices into the translucent bucket drawn farthest-first in the most
    /// recent frame (culled meshes omitted).
    translucent_draw_order: Vec<usize>,
}

impl Renderer {
    /// Creates a renderer bound to `window` and the event loop's
    /// `display_handle` (obtained from
    /// [`winit::event_loop::ActiveEventLoop::owned_display_handle`]): creates
    /// the surface, selects the best compatible adapter under ADR-0004's
    /// hardware-over-software policy, requests the device/queue, configures
    /// the surface for the window's current inner size, builds the chunk
    /// pipeline and depth buffer, and installs the clean-room fallback terrain
    /// atlas from [`crate::atlas`].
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
        let camera_bind_group = pipeline.create_camera_bind_group(&device, &camera_buffer);

        let fallback_atlas = fallback_atlas_rgba();
        let terrain_texture = upload_terrain_atlas_texture(
            &device,
            &queue,
            "bol-render fallback terrain atlas",
            ATLAS_WIDTH,
            ATLAS_HEIGHT,
            &fallback_atlas,
        )?;
        let terrain_sampler = terrain_texture
            .sampler
            .as_ref()
            .expect("color texture always has a sampler");
        let texture_bind_group =
            pipeline.create_texture_bind_group(&device, &terrain_texture.view, terrain_sampler);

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
            sky: SkySettings::default(),
            camera_buffer,
            camera_bind_group,
            terrain_texture,
            texture_bind_group,
            meshes: [Vec::new(), Vec::new(), Vec::new()],
            instance_buffer: None,
            drawn_mesh_count: 0,
            culled_mesh_count: 0,
            translucent_draw_order: Vec::new(),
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

    /// Current sky clear color and distance-fog settings.
    #[must_use]
    pub fn sky_settings(&self) -> SkySettings {
        self.sky
    }

    /// Replaces the sky clear color and distance-fog settings used by
    /// subsequent frames.
    pub fn set_sky_settings(&mut self, sky: SkySettings) {
        self.sky = sky;
    }

    /// Replaces the camera state used for the next frame's uniform upload.
    pub fn update_camera(&mut self, camera: &Camera) {
        self.camera = *camera;
    }

    /// Number of non-empty chunk meshes currently uploaded and drawn each
    /// frame across all material passes.
    #[must_use]
    pub fn mesh_count(&self) -> usize {
        self.meshes.iter().map(Vec::len).sum()
    }

    /// Number of uploaded GPU meshes in one [`MaterialPass`] bucket.
    #[must_use]
    pub fn mesh_count_for_pass(&self, pass: MaterialPass) -> usize {
        self.meshes[pass_index(pass)].len()
    }

    /// Number of mesh buckets that passed view-frustum culling and were drawn
    /// in the most recently rendered frame (updated by [`Renderer::render`] /
    /// [`Renderer::render_and_capture`]).
    #[must_use]
    pub fn drawn_mesh_count(&self) -> usize {
        self.drawn_mesh_count
    }

    /// Number of mesh buckets rejected by view-frustum culling in the most
    /// recently rendered frame.
    #[must_use]
    pub fn culled_mesh_count(&self) -> usize {
        self.culled_mesh_count
    }

    /// Indices into the uploaded [`MaterialPass::Translucent`] bucket of the
    /// translucent meshes drawn in the most recent frame, in draw order
    /// (farthest from the camera first so alpha blending resolves
    /// back-to-front).
    ///
    /// Translucent meshes culled by the view frustum are omitted. The slice is
    /// cleared when meshes are replaced and holds nothing when a frame draws
    /// no translucent meshes.
    #[must_use]
    pub fn translucent_draw_order(&self) -> &[usize] {
        &self.translucent_draw_order
    }

    fn clear_meshes(&mut self) {
        for bucket in &mut self.meshes {
            bucket.clear();
        }
        self.instance_buffer = None;
        self.drawn_mesh_count = 0;
        self.culled_mesh_count = 0;
        self.translucent_draw_order.clear();
    }

    /// Uploads one non-empty static [`MeshBuffer`] into `pass`'s bucket at
    /// `origin`; empty buffers are skipped and return `false`.
    fn upload_static_pass_buffer(
        &mut self,
        pass: MaterialPass,
        index: usize,
        origin: [f32; 3],
        buffer: &MeshBuffer,
        origins: &mut Vec<[f32; 3]>,
    ) -> bool {
        let Some(gpu_mesh) = upload_mesh_buffer(
            &self.device,
            &format!("bol-render {} chunk mesh {index}", pass.name()),
            buffer,
        ) else {
            return false;
        };
        let instance_slot = u32::try_from(origins.len()).unwrap_or(u32::MAX);
        origins.push(origin);
        self.meshes[pass_index(pass)].push(PlacedMesh {
            geometry: PlacedGeometry::Static(gpu_mesh),
            origin,
            instance_slot,
        });
        true
    }

    /// Uploads one non-empty translucent [`MeshBuffer`] into the translucent
    /// bucket at `origin`, retaining CPU vertex/index copies for per-frame
    /// back-to-front sorting. Empty buffers are skipped (`Ok(false)`).
    fn upload_translucent_pass_buffer(
        &mut self,
        index: usize,
        origin: [f32; 3],
        buffer: &MeshBuffer,
        origins: &mut Vec<[f32; 3]>,
    ) -> Result<bool, TranslucentSortError> {
        let label = format!("bol-render translucent chunk mesh {index}");
        let Some(gpu_mesh) = upload_translucent_mesh_buffer(&self.device, &label, buffer)? else {
            return Ok(false);
        };
        let instance_slot = u32::try_from(origins.len()).unwrap_or(u32::MAX);
        origins.push(origin);
        self.meshes[pass_index(MaterialPass::Translucent)].push(PlacedMesh {
            geometry: PlacedGeometry::Translucent(gpu_mesh),
            origin,
            instance_slot,
        });
        Ok(true)
    }

    /// Uploads one subchunk's non-empty pass buckets at `origin`.
    fn upload_subchunk_at(
        &mut self,
        index: usize,
        origin: [f32; 3],
        subchunk: &SubChunkMesh,
        origins: &mut Vec<[f32; 3]>,
    ) -> Result<(), TranslucentSortError> {
        self.upload_static_pass_buffer(
            MaterialPass::Opaque,
            index,
            origin,
            &subchunk.opaque,
            origins,
        );
        self.upload_static_pass_buffer(
            MaterialPass::Cutout,
            index,
            origin,
            &subchunk.cutout,
            origins,
        );
        self.upload_translucent_pass_buffer(index, origin, &subchunk.translucent, origins)?;
        Ok(())
    }

    /// Builds the shared instance-origin vertex buffer from the origins of all
    /// uploaded meshes.
    fn finalize_mesh_upload(&mut self, origins: Vec<[f32; 3]>) {
        self.instance_buffer = if origins.is_empty() {
            None
        } else {
            let mut bytes = Vec::with_capacity(origins.len() * 12);
            for origin in &origins {
                for component in *origin {
                    bytes.extend_from_slice(&component.to_le_bytes());
                }
            }
            Some(
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("bol-render subchunk origins"),
                        contents: &bytes,
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
            )
        };
    }

    /// Current terrain atlas dimensions `(width, height)` in texels.
    #[must_use]
    pub fn terrain_atlas_dimensions(&self) -> (u32, u32) {
        (self.terrain_texture.width, self.terrain_texture.height)
    }

    /// Number of mip levels in the currently bound terrain atlas.
    ///
    /// A `16x16`-tile atlas always has [`crate::atlas::TILE_MIP_LEVELS`] (`5`)
    /// tile-safe levels, from `16x16` texels per tile down to `1x1`; the
    /// default fallback atlas uploaded by [`Renderer::new`] is mipmapped too.
    #[must_use]
    pub fn terrain_atlas_mip_levels(&self) -> u32 {
        self.terrain_texture.mip_level_count
    }

    /// Replaces the terrain atlas texture used by the chunk pipeline.
    ///
    /// `rgba` must be a tightly-packed `width * height * 4` RGBA8 buffer, and
    /// `width`/`height` must be non-zero multiples of [`crate::atlas::TILE_SIZE`]
    /// (`16` px). The atlas is interpreted as a row-major grid of `16x16` tiles;
    /// vertex `texture_layer_id` values outside the grid fall back to tile `0`.
    ///
    /// A complete tile-safe mip chain is generated with
    /// [`crate::atlas::generate_tile_mip_chain`] and uploaded as five mip
    /// levels (`16x16` down to `1x1` per tile) sampled with nearest filtering,
    /// so distant minification is stable without bleeding across tile
    /// boundaries (`IMPL-021`).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::InvalidAtlasDimensions`] if the dimensions are
    /// zero or not multiples of `16`, or [`RendererError::Texture`] if `rgba`
    /// length does not match `width * height * 4`. On error the previously
    /// bound atlas remains active.
    pub fn upload_terrain_atlas(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), RendererError> {
        let texture = upload_terrain_atlas_texture(
            &self.device,
            &self.queue,
            "bol-render terrain atlas",
            width,
            height,
            rgba,
        )?;
        let sampler = texture
            .sampler
            .as_ref()
            .expect("color texture always has a sampler");
        let bind_group =
            self.pipeline
                .create_texture_bind_group(&self.device, &texture.view, sampler);
        self.terrain_texture = texture;
        self.texture_bind_group = bind_group;
        Ok(())
    }

    /// Replaces all uploaded chunk meshes with the non-empty entries of
    /// `meshes` in the [`MaterialPass::Opaque`] bucket and returns how many
    /// GPU meshes are now bound for drawing.
    ///
    /// This is the opaque-only compatibility entry point; use
    /// [`Renderer::upload_subchunk_mesh`] or
    /// [`Renderer::upload_subchunk_meshes`] when geometry is separated into
    /// the opaque/cutout/translucent buckets produced by `bol-mesh`.
    ///
    /// Empty [`MeshBuffer`]s are skipped (matching [`upload_mesh_buffer`]'s
    /// contract) so they do not become undrawable zero-sized GPU buffers.
    pub fn upload_chunk_meshes(&mut self, meshes: &[MeshBuffer]) -> usize {
        self.clear_meshes();
        let mut origins = Vec::new();
        for (index, buffer) in meshes.iter().enumerate() {
            self.upload_static_pass_buffer(
                MaterialPass::Opaque,
                index,
                [0.0; 3],
                buffer,
                &mut origins,
            );
        }
        self.finalize_mesh_upload(origins);
        self.mesh_count()
    }

    /// Replaces all uploaded chunk meshes with the non-empty buckets of one
    /// [`SubChunkMesh`] at the world origin `(0, 0, 0)` and returns the total
    /// number of GPU meshes uploaded.
    ///
    /// Each non-empty bucket is drawn with its matching [`MaterialPass`]
    /// pipeline in [`MaterialPass::ALL`] order: opaque, then cutout
    /// (alpha-tested), then translucent (alpha-blended, no depth write), and
    /// is view-frustum culled against its `[0, 16]^3` world AABB. Translucent
    /// quads are re-sorted back-to-front within the bucket each frame
    /// (`IMPL-026`).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::InvalidTranslucentMesh`] if the translucent
    /// bucket contains non-six-index quads or out-of-bounds vertex indices;
    /// the previously uploaded meshes remain bound in that case.
    pub fn upload_subchunk_mesh(&mut self, mesh: &SubChunkMesh) -> Result<usize, RendererError> {
        self.upload_subchunk_mesh_at([0.0; 3], mesh)
    }

    /// Replaces all uploaded chunk meshes with the non-empty buckets of one
    /// [`SubChunkMesh`] placed at world-space `origin` and returns the total
    /// number of GPU meshes uploaded.
    ///
    /// Local subchunk coordinates `0..=16` are translated by `origin` in the
    /// vertex shader; the culling AABB is `[origin, origin + 16]` on every
    /// axis. `origin` must be finite. Translucent quads are re-sorted
    /// back-to-front within the bucket each frame (`IMPL-026`).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::InvalidTranslucentMesh`] if the translucent
    /// bucket contains non-six-index quads or out-of-bounds vertex indices;
    /// validation happens before any renderer state changes, so on error the
    /// previously uploaded meshes remain bound.
    pub fn upload_subchunk_mesh_at(
        &mut self,
        origin: [f32; 3],
        mesh: &SubChunkMesh,
    ) -> Result<usize, RendererError> {
        validate_translucent_mesh_buffer(&mesh.translucent)
            .map_err(RendererError::InvalidTranslucentMesh)?;
        self.clear_meshes();
        let mut origins = Vec::new();
        self.upload_subchunk_at(0, origin, mesh, &mut origins)
            .map_err(RendererError::InvalidTranslucentMesh)?;
        self.finalize_mesh_upload(origins);
        Ok(self.mesh_count())
    }

    /// Replaces all uploaded chunk meshes with the non-empty bucket entries
    /// of every [`SubChunkMesh`] in `meshes`, all at world origin
    /// `(0, 0, 0)`, and returns the total number of GPU meshes uploaded.
    ///
    /// Pass order is always opaque -> cutout -> translucent across all
    /// uploaded subchunks, regardless of the order of `meshes`. Within the
    /// opaque and cutout passes meshes draw in upload order; translucent
    /// meshes are sorted back-to-front by camera distance each frame, both
    /// across buckets and per six-index quad within each bucket (`IMPL-026`).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::InvalidTranslucentMesh`] if any translucent
    /// bucket contains non-six-index quads or out-of-bounds vertex indices;
    /// all inputs are validated before upload so on error the previously
    /// uploaded meshes remain bound.
    pub fn upload_subchunk_meshes(
        &mut self,
        meshes: &[SubChunkMesh],
    ) -> Result<usize, RendererError> {
        for mesh in meshes {
            validate_translucent_mesh_buffer(&mesh.translucent)
                .map_err(RendererError::InvalidTranslucentMesh)?;
        }
        self.clear_meshes();
        let mut origins = Vec::new();
        for (index, subchunk) in meshes.iter().enumerate() {
            self.upload_subchunk_at(index, [0.0; 3], subchunk, &mut origins)
                .map_err(RendererError::InvalidTranslucentMesh)?;
        }
        self.finalize_mesh_upload(origins);
        Ok(self.mesh_count())
    }

    /// Replaces all uploaded chunk meshes with a world-placed scene: every
    /// non-empty pass bucket of every [`PlacedSubChunk`] in `entries` is
    /// uploaded at its `origin`, and the total number of GPU mesh buckets is
    /// returned.
    ///
    /// Pass order remains opaque -> cutout -> translucent across all entries.
    /// Within the opaque and cutout passes meshes render in `entries` order;
    /// translucent meshes are sorted back-to-front from the camera each frame
    /// (see [`Renderer::translucent_draw_order`]), and each translucent
    /// bucket's quads are sorted back-to-front within the bucket (`IMPL-026`).
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::InvalidTranslucentMesh`] if any translucent
    /// bucket contains non-six-index quads or out-of-bounds vertex indices;
    /// all entries are validated before upload so on error the previously
    /// uploaded meshes remain bound.
    pub fn upload_subchunk_meshes_placed(
        &mut self,
        entries: &[PlacedSubChunk],
    ) -> Result<usize, RendererError> {
        for entry in entries {
            validate_translucent_mesh_buffer(&entry.mesh.translucent)
                .map_err(RendererError::InvalidTranslucentMesh)?;
        }
        self.clear_meshes();
        let mut origins = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            self.upload_subchunk_at(index, entry.origin, &entry.mesh, &mut origins)
                .map_err(RendererError::InvalidTranslucentMesh)?;
        }
        self.finalize_mesh_upload(origins);
        Ok(self.mesh_count())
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
    /// device polling fails, or if stored translucent geometry cannot be
    /// sorted (prevented by upload-time validation).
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
        camera_uniform.set_fog(
            [
                self.sky.fog_color.r as f32,
                self.sky.fog_color.g as f32,
                self.sky.fog_color.b as f32,
                self.sky.fog_color.a as f32,
            ],
            self.sky.fog_start,
            self.sky.fog_end,
        );
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&camera_uniform));

        let frustum =
            Frustum::from_view_proj(self.camera.view_projection_matrix().to_cols_array_2d());

        // Translucent buckets must blend back-to-front. Every uploaded bucket
        // is a full `16^3` subchunk AABB, so order buckets by squared camera
        // distance to their world-space center, farthest first, with the
        // upload index as a deterministic tie-break. Inside each bucket,
        // overlapping quads are then sorted back-to-front by centroid distance
        // and written to that mesh's dynamic index buffer (`IMPL-026`).
        let translucent_bucket = &self.meshes[pass_index(MaterialPass::Translucent)];
        let mut translucent_order: Vec<usize> = (0..translucent_bucket.len()).collect();
        let camera_position = self.camera.position;
        translucent_order.sort_by(|&a, &b| {
            let da = subchunk_distance_sq(translucent_bucket[a].origin, camera_position);
            let db = subchunk_distance_sq(translucent_bucket[b].origin, camera_position);
            db.total_cmp(&da).then_with(|| a.cmp(&b))
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("bol-render window encoder"),
            });
        let mut drawn_meshes = 0usize;
        let mut culled_meshes = 0usize;
        let mut drawn_translucent: Vec<usize> = Vec::new();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bol-render scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_texture.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.sky.clear_color),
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
            if self.mesh_count() > 0 {
                pass.set_bind_group(0, &self.camera_bind_group, &[]);
                pass.set_bind_group(1, &self.texture_bind_group, &[]);
            }
            for material in MaterialPass::ALL {
                let bucket = &self.meshes[pass_index(material)];
                if bucket.is_empty() {
                    continue;
                }
                pass.set_pipeline(self.pipeline.pipeline_for(material));
                let translucent = matches!(material, MaterialPass::Translucent);
                let translucent_slice: &[usize] =
                    if translucent { &translucent_order } else { &[] };
                for (slot, _) in bucket.iter().enumerate() {
                    let bucket_index = if translucent {
                        translucent_slice[slot]
                    } else {
                        slot
                    };
                    let placed = &bucket[bucket_index];
                    if !frustum.intersects_aabb(Aabb3f::for_subchunk(placed.origin)) {
                        culled_meshes += 1;
                        continue;
                    }
                    let Some(instance_buffer) = self.instance_buffer.as_ref() else {
                        continue;
                    };
                    let geometry = &placed.geometry;
                    if let PlacedGeometry::Translucent(gpu) = geometry {
                        let sorted = sort_translucent_indices(
                            &gpu.vertices,
                            &gpu.indices,
                            placed.origin,
                            camera_position,
                        )
                        .map_err(RendererError::InvalidTranslucentMesh)?;
                        // `Queue::write_buffer` copies into wgpu's staging belt
                        // and is guaranteed to execute before this frame's
                        // command buffer submission below.
                        self.queue.write_buffer(
                            &gpu.index_buffer,
                            0,
                            bytemuck::cast_slice(&sorted),
                        );
                    }
                    // Bind just this mesh's 12-byte origin slice as slot 1 so
                    // instance 0 carries its world translation without relying
                    // on a nonzero `first_instance`.
                    let start = u64::from(placed.instance_slot) * 12;
                    pass.set_vertex_buffer(0, geometry.vertex_buffer().slice(..));
                    pass.set_vertex_buffer(1, instance_buffer.slice(start..start + 12));
                    pass.set_index_buffer(
                        geometry.index_buffer().slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    pass.draw_indexed(0..geometry.index_count(), 0, 0..1);
                    drawn_meshes += 1;
                    if translucent {
                        drawn_translucent.push(bucket_index);
                    }
                }
            }
        }
        self.drawn_mesh_count = drawn_meshes;
        self.culled_mesh_count = culled_meshes;
        self.translucent_draw_order = drawn_translucent;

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
                        load: wgpu::LoadOp::Clear(self.sky.clear_color),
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
