//! Real window + surface integration (`IMPL-006`): opens an actual OS window
//! via winit's `ApplicationHandler` event-loop (0.30+ API, synchronous --
//! no async runtime, so this stays ADR-0002-compliant), creates a `wgpu`
//! surface from it, configures it, builds the real chunk render pipeline
//! (`crate::pipeline::ChunkPipeline`), uploads a real mesh and texture,
//! renders it with a depth buffer and a camera, handles resize, and reads
//! the rendered pixels back so tests can assert on real on-screen output.

use std::sync::Arc;
use std::time::Instant;

use wgpu::util::DeviceExt;
use wgpu::{
    Color, CompositeAlphaMode, Device, Instance, PresentMode, Queue, RequestAdapterOptions,
    Surface, SurfaceConfiguration, TextureFormat, TextureUsages,
};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::camera::{Camera, CameraUniform};
use crate::device::request_device;
use crate::mesh_upload::{GpuMesh, upload_mesh_buffer};
use crate::pipeline::ChunkPipeline;
use crate::texture::{GpuTexture, create_depth_texture, upload_rgba8};

/// Clear color used behind the rendered geometry, so tests have a known
/// background value to assert against at pixels the quad doesn't cover.
pub const CLEAR_COLOR: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// Errors from opening a real window and rendering into it.
#[derive(Debug)]
pub enum WindowRenderError {
    /// winit could not create or drive an event loop (e.g. no display server).
    EventLoop(winit::error::EventLoopError),
    /// winit could not create the window itself.
    Window(winit::error::OsError),
    /// `wgpu` could not create a surface from the window handle.
    Surface(wgpu::CreateSurfaceError),
    /// No adapter was compatible with the created surface.
    NoCompatibleAdapter,
    /// The compatible adapter could not produce a device/queue.
    Device(wgpu::RequestDeviceError),
    /// The chunk render pipeline failed to build (e.g. shader validation).
    Pipeline(crate::pipeline::PipelineError),
    /// The event loop exited before a frame was rendered.
    NoFrameRendered,
    /// Acquiring the next surface texture did not yield a usable texture.
    AcquireFrame(&'static str),
}

impl std::fmt::Display for WindowRenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "winit event loop failed: {e}"),
            Self::Window(e) => write!(f, "window creation failed: {e}"),
            Self::Surface(e) => write!(f, "surface creation failed: {e}"),
            Self::NoCompatibleAdapter => write!(f, "no adapter was compatible with the surface"),
            Self::Device(e) => write!(f, "device request failed: {e}"),
            Self::Pipeline(e) => write!(f, "chunk pipeline build failed: {e}"),
            Self::NoFrameRendered => write!(f, "the window closed before a frame was rendered"),
            Self::AcquireFrame(reason) => {
                write!(f, "could not acquire a surface texture: {reason}")
            }
        }
    }
}

impl std::error::Error for WindowRenderError {}

/// Tightly-packed pixel bytes read back from a rendered frame.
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

fn smoke_test_quad() -> bol_mesh::mesher::MeshBuffer {
    use bol_mesh::vertex::{Face, PackedChunkVertex};
    let v = |x: u8, y: u8| {
        PackedChunkVertex::pack(x, y, 8, Face::South, 3, 0, 15, 15, 0, 0, [255, 255, 255])
    };
    bol_mesh::mesher::MeshBuffer {
        vertices: vec![v(4, 4), v(12, 4), v(12, 12), v(4, 12)],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

struct FrameApp {
    instance: Instance,
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    surface: Option<Surface<'static>>,
    device: Option<Device>,
    queue: Option<Queue>,
    format: TextureFormat,
    depth_texture: Option<GpuTexture>,
    pipeline: Option<ChunkPipeline>,
    camera: Camera,
    camera_buffer: Option<wgpu::Buffer>,
    camera_bind_group: Option<wgpu::BindGroup>,
    texture_bind_group: Option<wgpu::BindGroup>,
    mesh: Option<GpuMesh>,
    last_frame_at: Option<Instant>,
    frames_to_render: u32,
    frames_rendered: u32,
    resize_after_first_frame: Option<(u32, u32)>,
    results: Vec<Result<CapturedFrame, WindowRenderError>>,
}

impl FrameApp {
    fn new(width: u32, height: u32) -> Self {
        Self {
            instance: Instance::new(wgpu::InstanceDescriptor::new_without_display_handle()),
            width,
            height,
            window: None,
            surface: None,
            device: None,
            queue: None,
            format: TextureFormat::Rgba8UnormSrgb,
            depth_texture: None,
            pipeline: None,
            camera: Camera::new(width as f32 / height.max(1) as f32),
            camera_buffer: None,
            camera_bind_group: None,
            texture_bind_group: None,
            mesh: None,
            last_frame_at: None,
            frames_to_render: 1,
            frames_rendered: 0,
            resize_after_first_frame: None,
            results: Vec::new(),
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, err: WindowRenderError) {
        self.results.push(Err(err));
        event_loop.exit();
    }

    fn handle_resize(&mut self, new_width: u32, new_height: u32) {
        if new_width == 0 || new_height == 0 {
            return;
        }
        self.width = new_width;
        self.height = new_height;
        self.camera.resize(new_width, new_height);
        if let (Some(surface), Some(device)) = (&self.surface, &self.device) {
            surface.configure(
                device,
                &SurfaceConfiguration {
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                    format: self.format,
                    color_space: wgpu::SurfaceColorSpace::Auto,
                    width: new_width,
                    height: new_height,
                    present_mode: PresentMode::Fifo,
                    alpha_mode: CompositeAlphaMode::Opaque,
                    view_formats: vec![],
                    desired_maximum_frame_latency: 2,
                },
            );
            self.depth_texture = Some(create_depth_texture(device, new_width, new_height));
        }
    }

    fn render_and_capture(&mut self) -> Result<CapturedFrame, WindowRenderError> {
        let surface = self
            .surface
            .as_ref()
            .expect("surface configured in resumed()");
        let device = self
            .device
            .as_ref()
            .expect("device configured in resumed()");
        let queue = self.queue.as_ref().expect("queue configured in resumed()");
        let pipeline = self.pipeline.as_ref().expect("pipeline built in resumed()");
        let depth_texture = self
            .depth_texture
            .as_ref()
            .expect("depth texture built in resumed()");
        let camera_buffer = self
            .camera_buffer
            .as_ref()
            .expect("camera buffer built in resumed()");
        let camera_bind_group = self
            .camera_bind_group
            .as_ref()
            .expect("camera bind group built in resumed()");
        let texture_bind_group = self
            .texture_bind_group
            .as_ref()
            .expect("texture bind group built in resumed()");
        let mesh = self.mesh.as_ref().expect("mesh uploaded in resumed()");

        let now = Instant::now();
        let _dt = self
            .last_frame_at
            .map_or(0.0, |prev| (now - prev).as_secs_f32());
        self.last_frame_at = Some(now);

        let mut camera_uniform = CameraUniform::identity();
        camera_uniform.update(&self.camera);
        queue.write_buffer(camera_buffer, 0, bytemuck::bytes_of(&camera_uniform));

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Timeout => {
                return Err(WindowRenderError::AcquireFrame("timeout"));
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                return Err(WindowRenderError::AcquireFrame("occluded"));
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                return Err(WindowRenderError::AcquireFrame("outdated"));
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                return Err(WindowRenderError::AcquireFrame("lost"));
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(WindowRenderError::AcquireFrame("validation error"));
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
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
                    view: &depth_texture.view,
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
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, camera_bind_group, &[]);
            pass.set_bind_group(1, texture_bind_group, &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }

        let bytes_per_row = self.width * 4;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bol-render window readback buffer"),
            size: u64::from(bytes_per_row) * u64::from(self.height),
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
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("device poll failed");
        rx.recv()
            .expect("map_async callback never fired")
            .expect("buffer mapping failed");
        let pixels = slice
            .get_mapped_range()
            .expect("mapped range unavailable after a successful map_async")
            .to_vec();
        buffer.unmap();

        queue.present(frame);

        Ok(CapturedFrame {
            width: self.width,
            height: self.height,
            format: self.format,
            pixels,
        })
    }
}

impl ApplicationHandler for FrameApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render smoke-test window")
            .with_inner_size(PhysicalSize::new(self.width, self.height))
            .with_visible(true);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => return self.fail(event_loop, WindowRenderError::Window(e)),
        };

        let surface = match self.instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => return self.fail(event_loop, WindowRenderError::Surface(e)),
        };

        let adapter_result =
            pollster::block_on(self.instance.request_adapter(&RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }));
        let adapter = match adapter_result {
            Ok(a) => a,
            Err(_) => return self.fail(event_loop, WindowRenderError::NoCompatibleAdapter),
        };

        let (device, queue) = match request_device(&adapter, "bol-render window device") {
            Ok(dq) => dq,
            Err(e) => return self.fail(event_loop, WindowRenderError::Device(e)),
        };

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .first()
            .copied()
            .unwrap_or(TextureFormat::Bgra8UnormSrgb);
        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: self.width,
            height: self.height,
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

        let pipeline = match ChunkPipeline::new(&device, format) {
            Ok(p) => p,
            Err(e) => return self.fail(event_loop, WindowRenderError::Pipeline(e)),
        };
        let depth_texture = create_depth_texture(&device, self.width, self.height);

        self.camera = Camera::new(self.width as f32 / self.height.max(1) as f32);
        self.camera.position = glam::Vec3::new(8.0, 8.0, 24.0);
        let camera_uniform = CameraUniform::identity();
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bol-render window camera buffer"),
            contents: bytemuck::bytes_of(&camera_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_bind_group = pipeline.create_camera_bind_group(&device, &camera_buffer);

        let atlas = upload_rgba8(
            &device,
            &queue,
            "bol-render smoke-test atlas",
            1,
            1,
            &[255, 255, 255, 255],
        )
        .expect("1x1 white texture upload must succeed");
        let atlas_sampler = atlas
            .sampler
            .as_ref()
            .expect("color texture always has a sampler");
        let texture_bind_group =
            pipeline.create_texture_bind_group(&device, &atlas.view, atlas_sampler);

        let mesh_buffer = smoke_test_quad();
        let mesh = upload_mesh_buffer(&device, "bol-render smoke-test quad", &mesh_buffer)
            .expect("smoke-test quad is non-empty");

        self.format = format;
        self.window = Some(window.clone());
        self.surface = Some(surface);
        self.device = Some(device);
        self.queue = Some(queue);
        self.pipeline = Some(pipeline);
        self.depth_texture = Some(depth_texture);
        self.camera_buffer = Some(camera_buffer);
        self.camera_bind_group = Some(camera_bind_group);
        self.texture_bind_group = Some(texture_bind_group);
        self.mesh = Some(mesh);

        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => {
                let result = self.render_and_capture();
                let is_err = result.is_err();
                self.results.push(result);
                self.frames_rendered += 1;

                if !is_err {
                    if let Some((w, h)) = self.resize_after_first_frame.take() {
                        self.handle_resize(w, h);
                    }
                }

                if is_err || self.frames_rendered >= self.frames_to_render {
                    event_loop.exit();
                } else if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::Resized(new_size) => {
                self.handle_resize(new_size.width, new_size.height);
            }
            WindowEvent::CloseRequested => {
                self.results.push(Err(WindowRenderError::NoFrameRendered));
                event_loop.exit();
            }
            _ => {}
        }
    }
}

/// Opens a real OS window, renders one depth-tested frame with the real
/// chunk pipeline, and returns the pixels read back to host memory.
pub fn render_one_frame(width: u32, height: u32) -> Result<CapturedFrame, WindowRenderError> {
    render_one_frame_with_options(width, height, false)
}

/// Same as [`render_one_frame`], but `allow_any_thread` controls whether
/// the event loop may be created off the main thread (test-only use).
pub fn render_one_frame_with_options(
    width: u32,
    height: u32,
    allow_any_thread: bool,
) -> Result<CapturedFrame, WindowRenderError> {
    let frames = render_frames_with_options(width, height, allow_any_thread, 1, None)?;
    frames
        .into_iter()
        .next()
        .ok_or(WindowRenderError::NoFrameRendered)
}

/// Renders `frame_count` frames; `resize_after_first_frame` (test-only)
/// triggers a resize between the first and second frame.
///
/// # Errors
///
/// Returns the first [`WindowRenderError`] encountered.
pub fn render_frames_with_options(
    width: u32,
    height: u32,
    allow_any_thread: bool,
    frame_count: u32,
    resize_after_first_frame: Option<(u32, u32)>,
) -> Result<Vec<CapturedFrame>, WindowRenderError> {
    let mut builder = EventLoop::builder();
    if allow_any_thread {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
        EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
    }
    let event_loop = builder.build().map_err(WindowRenderError::EventLoop)?;
    let mut app = FrameApp::new(width, height);
    app.frames_to_render = frame_count.max(1);
    app.resize_after_first_frame = resize_after_first_frame;
    event_loop
        .run_app(&mut app)
        .map_err(WindowRenderError::EventLoop)?;
    if app.results.is_empty() {
        return Err(WindowRenderError::NoFrameRendered);
    }
    app.results.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_display_server() -> bool {
        std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
    }

    #[test]
    fn opens_a_real_window_and_reads_back_the_cleared_frame() {
        if !has_display_server() {
            eprintln!("no display server available in this environment; skipping");
            return;
        }
        const W: u32 = 64;
        const H: u32 = 64;
        let frame = match render_one_frame_with_options(W, H, true) {
            Ok(f) => f,
            Err(WindowRenderError::EventLoop(e)) => {
                eprintln!("event loop unavailable ({e}); skipping");
                return;
            }
            Err(e) => panic!("render_one_frame failed: {e}"),
        };
        assert_eq!(frame.width, W);
        assert_eq!(frame.height, H);
        assert_eq!(frame.pixels.len(), (W * H * 4) as usize);
        let px = &frame.pixels[0..4];
        assert!(
            px[0] < 10 && px[1] < 10 && px[2] < 10,
            "expected clear color at top-left corner, got {px:?}"
        );
    }

    #[test]
    fn renders_a_lit_textured_quad_distinguishable_from_the_background() {
        if !has_display_server() {
            eprintln!("no display server available in this environment; skipping");
            return;
        }
        const W: u32 = 64;
        const H: u32 = 64;
        let frame = match render_one_frame_with_options(W, H, true) {
            Ok(f) => f,
            Err(WindowRenderError::EventLoop(e)) => {
                eprintln!("event loop unavailable ({e}); skipping");
                return;
            }
            Err(e) => panic!("render_one_frame failed: {e}"),
        };
        let idx = ((H / 2 * W + W / 2) * 4) as usize;
        let center = &frame.pixels[idx..idx + 4];
        let corner = &frame.pixels[0..4];
        let center_brightness: u32 =
            u32::from(center[0]) + u32::from(center[1]) + u32::from(center[2]);
        let corner_brightness: u32 =
            u32::from(corner[0]) + u32::from(corner[1]) + u32::from(corner[2]);
        assert!(
            center_brightness > corner_brightness,
            "expected quad brighter than background: center={center:?} corner={corner:?}"
        );
    }

    #[test]
    fn resize_between_frames_reconfigures_surface_and_depth_buffer() {
        if !has_display_server() {
            eprintln!("no display server available in this environment; skipping");
            return;
        }
        const W: u32 = 64;
        const H: u32 = 64;
        const RESIZED_W: u32 = 96;
        const RESIZED_H: u32 = 48;
        let frames = match render_frames_with_options(W, H, true, 2, Some((RESIZED_W, RESIZED_H))) {
            Ok(f) => f,
            Err(WindowRenderError::EventLoop(e)) => {
                eprintln!("event loop unavailable ({e}); skipping");
                return;
            }
            Err(e) => panic!("render_frames_with_options failed: {e}"),
        };
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].width, W);
        assert_eq!(frames[0].height, H);
        assert_eq!(
            frames[1].width, RESIZED_W,
            "second frame must reflect resized width"
        );
        assert_eq!(
            frames[1].height, RESIZED_H,
            "second frame must reflect resized height"
        );
        assert_eq!(frames[1].pixels.len(), (RESIZED_W * RESIZED_H * 4) as usize);
    }
}
