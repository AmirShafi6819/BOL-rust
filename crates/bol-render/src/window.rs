//! Real window + smoke-test harness (`IMPL-006`): opens an actual OS window
//! via winit's `ApplicationHandler` event-loop (0.30+ API, synchronous -- no
//! async runtime, so this stays ADR-0002-compliant), drives a persistent
//! [`Renderer`] against it, renders depth-tested frames with the real chunk
//! pipeline, handles resize, and reads rendered pixels back for tests.
//!
//! This module is a **test/smoke-test harness**, not the production client
//! loop: each public `render_*` function opens its own window and blocks the
//! calling thread until the event loop exits. A real `bol-client` creates
//! [`Renderer`] once inside its own `ApplicationHandler::resumed` and calls
//! [`Renderer::render`] from `RedrawRequested`.

use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

pub use crate::renderer::{CLEAR_COLOR, CapturedFrame};
use crate::renderer::{Renderer, RendererError};

/// Errors from opening a real window and rendering into it.
#[derive(Debug)]
pub enum WindowRenderError {
    /// winit could not create or drive an event loop (e.g. no display server).
    EventLoop(winit::error::EventLoopError),
    /// winit could not create the window itself.
    Window(winit::error::OsError),
    /// The reusable [`Renderer`] failed to initialize or render a frame.
    Renderer(RendererError),
    /// The event loop exited before a frame was rendered.
    NoFrameRendered,
}

impl std::fmt::Display for WindowRenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "winit event loop failed: {e}"),
            Self::Window(e) => write!(f, "window creation failed: {e}"),
            Self::Renderer(e) => write!(f, "{e}"),
            Self::NoFrameRendered => write!(f, "the window closed before a frame was rendered"),
        }
    }
}

impl std::error::Error for WindowRenderError {}

impl From<RendererError> for WindowRenderError {
    fn from(error: RendererError) -> Self {
        Self::Renderer(error)
    }
}

fn smoke_test_quad() -> bol_mesh::mesher::MeshBuffer {
    use bol_mesh::vertex::{Face, PackedChunkVertex};
    let v = |x: u8, y: u8, uv_corner: u8| {
        PackedChunkVertex::pack(
            x,
            y,
            8,
            Face::South,
            3,
            uv_corner,
            15,
            15,
            crate::atlas::TILE_STONE,
            0,
            [255, 255, 255],
        )
    };
    bol_mesh::mesher::MeshBuffer {
        vertices: vec![v(4, 4, 0), v(12, 4, 1), v(12, 12, 2), v(4, 12, 3)],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

struct FrameApp {
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    frames_to_render: u32,
    frames_rendered: u32,
    resize_after_first_frame: Option<(u32, u32)>,
    results: Vec<Result<CapturedFrame, WindowRenderError>>,
}

impl FrameApp {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            window: None,
            renderer: None,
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
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(new_width, new_height);
        }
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

        let mut renderer = match Renderer::new(window.clone(), event_loop.owned_display_handle()) {
            Ok(r) => r,
            Err(e) => return self.fail(event_loop, e.into()),
        };

        let mut camera = *renderer.camera();
        camera.position = glam::Vec3::new(8.0, 8.0, 24.0);
        renderer.update_camera(&camera);
        renderer.upload_chunk_meshes(&[smoke_test_quad()]);

        self.window = Some(window.clone());
        self.renderer = Some(renderer);
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => {
                let result = self
                    .renderer
                    .as_mut()
                    .expect("renderer is initialized in resumed()")
                    .render_and_capture();
                let is_err = result.is_err();
                self.results.push(result.map_err(WindowRenderError::from));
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
