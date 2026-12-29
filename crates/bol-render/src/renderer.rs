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
    Color, CompositeAlphaMode, Device, Instance, PresentMode, Queue, RequestAdapterOptions,
    Surface, SurfaceConfiguration, TextureFormat, TextureUsages,
};
use winit::window::Window;

use crate::camera::{Camera, CameraUniform};
use crate::device::request_device;
use crate::mesh_upload::{GpuMesh, upload_mesh_buffer};
use crate::pipeline::{ChunkPipeline, PipelineError};
use crate::texture::{GpuTexture, TextureUploadError, create_depth_texture, upload_rgba8};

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
    /// The chunk render pipeline failed to build (e.g. shader validation).
    Pipeline(PipelineError),
    /// The built-in placeholder texture failed to upload (only possible on
    /// an internal invariant violation: a 1x1 RGBA8 buffer is always valid).
    Texture(TextureUploadError),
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
            Self::Pipeline(e) => write!(f, "chunk pipeline build failed: {e}"),
            Self::Texture(e) => write!(f, "placeholder texture upload failed: {e}"),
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
    device: Device,
    queue: Queue,
    config: SurfaceConfiguration,
    pipeline: ChunkPipeline,
    depth_texture: GpuTexture,
    camera: Camera,
    camera_buffer: wgpu::Buffer,
    camera_bind_group: wgpu::BindGroup,
    // Kept alive alongside the bind group that references it.
    _placeholder_texture: GpuTexture,
    texture_bind_group: wgpu::BindGroup,
    meshes: Vec<GpuMesh>,
}

impl Renderer {
    /// Creates a renderer bound to `window`: creates the surface, selects a
    /// compatible adapter, requests the device/queue, configures the surface
    /// for the window's current inner size, builds the chunk pipeline and
    /// depth buffer, and installs a 1x1 white placeholder texture.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError`] if any of the surface/adapter/device/
    /// pipeline setup steps fail.
    pub fn new(window: Arc<Window>) -> Result<Self, RendererError> {
        let instance = Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .map_err(RendererError::Surface)?;

        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|_| RendererError::NoCompatibleAdapter)?;

        let (device, queue) =
            request_device(&adapter, "bol-render window device").map_err(RendererError::Device)?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .first()
            .copied()
            .unwrap_or(TextureFormat::Bgra8UnormSrgb);

        // A minimized/not-yet-sized window may report 0 in either dimension;
        // wgpu requires a non-zero surface configuration, so clamp to 1 and
        // keep ignoring zero-sized resize requests later.
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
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
            device,
            queue,
            config,
            pipeline,
            depth_texture,
            camera,
            camera_buffer,
            camera_bind_group,
            _placeholder_texture: placeholder_texture,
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
                label: Some("bol-render window pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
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
                    texture: &frame.texture,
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
                format: self.config.format,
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
