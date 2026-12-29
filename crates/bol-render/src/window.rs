//! Real window + surface integration (`IMPL-006`): opens an actual OS window
//! via winit's `ApplicationHandler` event-loop (0.30+ API, synchronous —
//! no async runtime, so this stays ADR-0002-compliant), creates a `wgpu`
//! surface from it, configures and renders one frame, and reads the rendered
//! pixels back so tests can assert on real on-screen output rather than only
//! the offscreen path in [`crate::offscreen`].

use std::sync::Arc;

use wgpu::{
    Color, CompositeAlphaMode, Device, Instance, PresentMode, Queue, RequestAdapterOptions,
    Surface, SurfaceConfiguration, TextureFormat, TextureUsages,
};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::device::request_device;

/// Clear color used for the one frame rendered by [`render_one_frame`], so
/// tests have a known value to assert against.
pub const CLEAR_COLOR: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// Errors from opening a real window and rendering one frame into it.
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
    /// The event loop exited before a frame was rendered (e.g. the window
    /// was closed first).
    NoFrameRendered,
    /// Acquiring the next surface texture did not yield a usable texture
    /// (timeout, occlusion, loss, or a validation error).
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
            Self::NoFrameRendered => write!(f, "the window closed before a frame was rendered"),
            Self::AcquireFrame(reason) => {
                write!(f, "could not acquire a surface texture: {reason}")
            }
        }
    }
}

impl std::error::Error for WindowRenderError {}

/// Tightly-packed RGBA (or BGRA, per `format`) pixel bytes read back from a
/// rendered frame, plus the format they are encoded in.
pub struct CapturedFrame {
    /// Width of the captured frame, in pixels.
    pub width: u32,
    /// Height of the captured frame, in pixels.
    pub height: u32,
    /// Pixel format the `pixels` bytes are encoded in (surface-native format,
    /// e.g. `Bgra8UnormSrgb`).
    pub format: TextureFormat,
    /// Tightly-packed pixel bytes, `bytes_per_row = width * 4`, row-major,
    /// top-to-bottom as returned by the surface readback.
    pub pixels: Vec<u8>,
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
    result: Option<Result<CapturedFrame, WindowRenderError>>,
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
            result: None,
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, err: WindowRenderError) {
        self.result = Some(Err(err));
        event_loop.exit();
    }

    /// Renders one clear-color frame to the configured surface and reads the
    /// presented texture back to host memory.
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
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bol-render window clear pass"),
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

        // Present after the copy so the readback sees the frame we just drew.
        // wgpu 31 moved presentation from `SurfaceTexture::present()` (older API
        // shape) to `Queue::present(SurfaceTexture)`, which takes ownership of
        // the texture and marks it presented internally.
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
            .with_title("bol-render offscreen-test window")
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

        self.format = format;
        self.window = Some(window.clone());
        self.surface = Some(surface);
        self.device = Some(device);
        self.queue = Some(queue);

        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => {
                let result = self.render_and_capture();
                self.result = Some(result);
                event_loop.exit();
            }
            WindowEvent::CloseRequested => {
                self.result = Some(Err(WindowRenderError::NoFrameRendered));
                event_loop.exit();
            }
            _ => {}
        }
    }
}

/// Opens a real OS window of `width` x `height`, creates a `wgpu` surface
/// compatible adapter/device/queue for it, renders exactly one clear-color
/// frame, and returns the rendered pixels read back to host memory.
///
/// Requires a live display server (`DISPLAY`/`WAYLAND_DISPLAY`); on a host
/// without one, winit's event loop creation itself fails and this returns
/// [`WindowRenderError::EventLoop`].
pub fn render_one_frame(width: u32, height: u32) -> Result<CapturedFrame, WindowRenderError> {
    render_one_frame_with_options(width, height, false)
}

/// Same as [`render_one_frame`], but with `allow_any_thread` controlling
/// whether the event loop may be created off the process's main thread.
///
/// Production callers (a real `bol-client` binary) should always pass
/// `false` and create the window from `main()`, per winit's documented
/// cross-platform requirement. This exists only so the test suite -- which
/// `cargo test` always runs on worker threads, never the real main thread --
/// can still exercise the real windowing path on Linux via the X11/Wayland
/// `any_thread` escape hatch, which upstream winit explicitly documents as
/// intended for exactly this use case.
pub fn render_one_frame_with_options(
    width: u32,
    height: u32,
    allow_any_thread: bool,
) -> Result<CapturedFrame, WindowRenderError> {
    let mut builder = EventLoop::builder();
    if allow_any_thread {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
        EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
    }
    let event_loop = builder.build().map_err(WindowRenderError::EventLoop)?;
    let mut app = FrameApp::new(width, height);
    event_loop
        .run_app(&mut app)
        .map_err(WindowRenderError::EventLoop)?;
    app.result
        .unwrap_or(Err(WindowRenderError::NoFrameRendered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_a_real_window_and_reads_back_the_cleared_frame() {
        if std::env::var("DISPLAY").is_err() && std::env::var("WAYLAND_DISPLAY").is_err() {
            eprintln!("no display server available in this environment; skipping");
            return;
        }

        const W: u32 = 64;
        const H: u32 = 64;
        // cargo test runs this on a worker thread, not the process's real
        // main thread, so the any-thread escape hatch is required here (and
        // only here -- see render_one_frame_with_options's doc comment).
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

        // CLEAR_COLOR is pure black; every channel but alpha must read near 0
        // regardless of whether the surface format is RGBA or BGRA order.
        let idx = ((H / 2 * W + W / 2) * 4) as usize;
        let px = &frame.pixels[idx..idx + 4];
        assert!(
            px[0] < 10 && px[1] < 10 && px[2] < 10,
            "expected the clear color (near-black) at frame center, got {px:?}"
        );
    }
}
