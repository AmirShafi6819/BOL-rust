//! Persistent main-thread client run loop (`IMPL-014`).
//!
//! [`run`] builds a winit 0.30 [`EventLoop`] on the calling (main) thread,
//! creates the OS window once in [`ApplicationHandler::resumed`], creates the
//! long-lived [`Renderer`] bound to that window, uploads the clean-room demo
//! subchunk meshes, and then drives frames from `WindowEvent::RedrawRequested`
//! until `CloseRequested`, Escape, or the optional `--frames N` smoke limit.
//!
//! Input is wired synchronously: keyboard events feed
//! [`CameraController::set_key`], raw mouse motion (`DeviceEvent::MouseMotion`
//! while focused with a grabbed cursor) feeds
//! [`CameraController::apply_mouse_delta`], and held movement keys advance
//! the camera each frame with the measured frame delta. No async runtime, no
//! `unsafe`, and no `with_any_thread` (production event loops must stay on
//! the real main thread).

use std::sync::Arc;
use std::time::{Duration, Instant};

use bol_render::AdapterSummary;
use bol_render::renderer::{CapturedFrame, Renderer, RendererError};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::camera_controller::CameraController;
use crate::demo_scene;

/// Default inner window width in logical pixels.
pub const DEFAULT_WINDOW_WIDTH: u32 = 960;
/// Default inner window height in logical pixels.
pub const DEFAULT_WINDOW_HEIGHT: u32 = 600;
/// Title shown in the window decorations.
pub const WINDOW_TITLE: &str = "BOL-rust client";
/// Initial camera position above and in front of the demo subchunk.
pub const INITIAL_CAMERA_POSITION: Vec3 = Vec3::new(8.0, 13.5, 24.0);
/// Initial camera pitch in radians (slightly downward toward the terrain).
pub const INITIAL_CAMERA_PITCH: f32 = -0.38;
/// Initial camera yaw in radians (`0` looks down `-Z` at the demo subchunk).
pub const INITIAL_CAMERA_YAW: f32 = 0.0;
/// Maximum per-frame time delta (seconds) used for camera movement.
pub const MAX_FRAME_DELTA_SECONDS: f32 = 0.1;
/// Command-line usage text (also printed by `--help`).
pub const USAGE: &str = "usage: bol-client [--frames N] [--width W] [--height H] [--capture]\n\n\
    Options:\n  \
      --frames N  render N frames, print a summary, and exit (smoke check)\n  \
      --width W   initial window width in physical pixels (default 960)\n  \
      --height H  initial window height in physical pixels (default 600)\n  \
      --capture   with --frames: read back the final frame and print a\n  \
                  brightness diagnostic (visible-geometry verification)\n  \
      -h, --help  show this help\n\n\
    Controls: WASD/arrows move, Space/Shift move up/down, mouse looks, Esc exits.";

/// Configuration for one client run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppConfig {
    /// When set, exit the event loop after rendering this many frames.
    pub max_frames: Option<u32>,
    /// Initial window width in physical pixels.
    pub width: u32,
    /// Initial window height in physical pixels.
    pub height: u32,
    /// With `max_frames` set, read the final rendered frame back to host
    /// memory and return it in [`RunSummary::last_frame`] (smoke-test and
    /// diagnostic path; steady-state frames never pay readback cost).
    pub capture_last_frame: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            max_frames: None,
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            capture_last_frame: false,
        }
    }
}

impl AppConfig {
    /// Parses command-line arguments (excluding `argv[0]`).
    ///
    /// `--help` is handled by the binary before calling this; here only
    /// `--frames N` (with `N >= 1`), `--width W`/`--height H` (with
    /// `W/H >= 1`), and `--capture` are accepted.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message for unknown arguments, a missing
    /// value, or a non-numeric/zero frame count or window dimension.
    pub fn parse_args<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut config = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_ref() {
                "--frames" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--frames requires a frame count\n{USAGE}".to_string())?;
                    let frames: u32 = value.as_ref().parse().map_err(|_| {
                        format!("invalid --frames value '{}'\n{USAGE}", value.as_ref())
                    })?;
                    if frames == 0 {
                        return Err(format!("--frames must be at least 1\n{USAGE}"));
                    }
                    config.max_frames = Some(frames);
                }
                "--width" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--width requires a pixel count\n{USAGE}".to_string())?;
                    config.width = value.as_ref().parse().map_err(|_| {
                        format!("invalid --width value '{}'\n{USAGE}", value.as_ref())
                    })?;
                    if config.width == 0 {
                        return Err("--width must be at least 1\n{USAGE}".to_string());
                    }
                }
                "--height" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--height requires a pixel count\n{USAGE}".to_string())?;
                    config.height = value.as_ref().parse().map_err(|_| {
                        format!("invalid --height value '{}'\n{USAGE}", value.as_ref())
                    })?;
                    if config.height == 0 {
                        return Err("--height must be at least 1\n{USAGE}".to_string());
                    }
                }
                "--capture" => config.capture_last_frame = true,
                other => return Err(format!("unknown argument '{other}'\n{USAGE}")),
            }
        }
        Ok(config)
    }
}

/// Errors that abort a client run.
#[derive(Debug)]
pub enum ClientError {
    /// winit could not create or run the event loop.
    EventLoop(winit::error::EventLoopError),
    /// winit could not create the window.
    Window(winit::error::OsError),
    /// The renderer failed to initialize or render a frame.
    Renderer(RendererError),
    /// The event loop exited before the window/renderer was ever created.
    NeverResumed,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "event loop failed: {e}"),
            Self::Window(e) => write!(f, "window creation failed: {e}"),
            Self::Renderer(e) => write!(f, "renderer failed: {e}"),
            Self::NeverResumed => f.write_str("event loop exited before the window was created"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Summary of a completed client run, returned by [`run`].
/// Not `Clone`: the optional captured frame owns a large pixel buffer that
/// must not be duplicated implicitly.
#[derive(Debug)]
pub struct RunSummary {
    /// Number of frames rendered and presented.
    pub frames_rendered: u32,
    /// Wall-clock time from renderer startup to loop exit, when the loop
    /// ever started. With `--frames N` this is the denominator for
    /// frames-per-second benchmarking.
    pub elapsed: Option<Duration>,
    /// Number of GPU chunk meshes uploaded for the demo scene.
    pub mesh_count: usize,
    /// Renderer adapter name selected under ADR-0004.
    pub adapter_name: String,
    /// Backend + device-type classification of the selected adapter.
    pub adapter_summary: AdapterSummary,
    /// The final frame's pixels, when `capture_last_frame` was configured and
    /// the final frame was reached.
    pub last_frame: Option<CapturedFrame>,
}

/// Builds the event loop on the current (main) thread and runs the client
/// until the window closes, Escape is pressed, or `config.max_frames` frames
/// have been rendered.
///
/// # Errors
///
/// Returns [`ClientError`] if the event loop, window, or renderer fails to
/// initialize or if a frame render fails. Errors are never swallowed: the
/// run stops and reports the first fatal error.
pub fn run(config: AppConfig) -> Result<RunSummary, ClientError> {
    let event_loop = EventLoop::new().map_err(ClientError::EventLoop)?;
    let mut app = ClientApp::new(config);
    event_loop
        .run_app(&mut app)
        .map_err(ClientError::EventLoop)?;
    if let Some(error) = app.fatal_error.take() {
        return Err(error);
    }
    let (Some(adapter_name), Some(adapter_summary)) =
        (app.adapter_name.take(), app.adapter_summary)
    else {
        return Err(ClientError::NeverResumed);
    };
    Ok(RunSummary {
        frames_rendered: app.frames_rendered,
        elapsed: app.started_at.map(|started| started.elapsed()),
        mesh_count: app.mesh_count,
        adapter_name,
        adapter_summary,
        last_frame: app.last_capture,
    })
}

struct ClientApp {
    config: AppConfig,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    controller: CameraController,
    started_at: Option<Instant>,
    last_frame: Instant,
    frames_rendered: u32,
    mesh_count: usize,
    adapter_name: Option<String>,
    adapter_summary: Option<AdapterSummary>,
    focused: bool,
    cursor_grabbed: bool,
    cursor_grab_error: Option<String>,
    cursor_grab_warned: bool,
    fatal_error: Option<ClientError>,
    last_capture: Option<CapturedFrame>,
}

impl ClientApp {
    fn new(config: AppConfig) -> Self {
        Self {
            config,
            window: None,
            renderer: None,
            controller: CameraController::new(),
            started_at: None,
            last_frame: Instant::now(),
            frames_rendered: 0,
            mesh_count: 0,
            adapter_name: None,
            adapter_summary: None,
            focused: false,
            cursor_grabbed: false,
            cursor_grab_error: None,
            cursor_grab_warned: false,
            fatal_error: None,
            last_capture: None,
        }
    }

    fn fail(&mut self, error: ClientError) {
        if self.fatal_error.is_none() {
            self.fatal_error = Some(error);
        }
    }

    fn grab_cursor(&mut self) {
        if self.cursor_grabbed {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        // X11 does not implement `Locked`; `Confined` works there and raw
        // `DeviceEvent::MouseMotion` still drives look while the cursor is
        // hidden/confined. Wayland supports `Locked`.
        let mut last_error = None;
        for mode in [CursorGrabMode::Locked, CursorGrabMode::Confined] {
            match window.set_cursor_grab(mode) {
                Ok(()) => {
                    window.set_cursor_visible(false);
                    self.cursor_grabbed = true;
                    self.cursor_grab_error = None;
                    return;
                }
                Err(error) => last_error = Some(format!("{mode:?}: {error}")),
            }
        }
        self.cursor_grab_error = last_error;
    }

    fn release_cursor(&mut self) {
        if let Some(window) = &self.window {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
        self.cursor_grabbed = false;
        self.cursor_grab_error = None;
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        if code == KeyCode::Escape {
            if pressed && !event.repeat {
                event_loop.exit();
            }
            return;
        }
        if self.renderer.is_some() {
            self.controller.set_key(code, pressed);
        }
    }

    fn render_frame(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .min(Duration::from_secs_f32(MAX_FRAME_DELTA_SECONDS))
            .as_secs_f32();
        self.last_frame = now;

        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let mut camera = *renderer.camera();
        self.controller.apply_movement(&mut camera, dt);
        renderer.update_camera(&camera);
        // On the configured final frame, read the frame back (visible-
        // geometry verification / screenshots); every other frame takes the
        // cheap present-only path.
        let is_final_frame = self
            .config
            .max_frames
            .is_some_and(|max| self.frames_rendered + 1 >= max);
        let result = if is_final_frame && self.config.capture_last_frame {
            renderer.render_and_capture().map(Some)
        } else {
            renderer.render().map(|()| None)
        };
        match result {
            Ok(Some(frame)) => self.last_capture = Some(frame),
            Ok(None) => {}
            Err(error) => {
                self.fatal_error = Some(ClientError::Renderer(error));
                event_loop.exit();
                return;
            }
        }

        self.frames_rendered += 1;
        if self.focused && !self.cursor_grabbed {
            // A grab requested on `Focused(true)` can fail with `NOT_VIEWABLE`
            // before the window is mapped; retry for the first few frames and
            // warn once if the desktop still refuses to confine the pointer.
            self.grab_cursor();
            if !self.cursor_grabbed && self.frames_rendered >= 3 && !self.cursor_grab_warned {
                self.cursor_grab_warned = true;
                let reason = self.cursor_grab_error.as_deref().unwrap_or("unknown error");
                eprintln!("bol-client: cursor grab unavailable ({reason}); mouse look disabled");
            }
        }
        if self
            .config
            .max_frames
            .is_some_and(|max| self.frames_rendered >= max)
        {
            event_loop.exit();
            return;
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

impl ApplicationHandler for ClientApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.renderer.is_some() {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            return;
        }

        let attributes = WindowAttributes::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size(PhysicalSize::new(self.config.width, self.config.height))
            .with_visible(true);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.fail(ClientError::Window(error));
                event_loop.exit();
                return;
            }
        };

        let mut renderer = match Renderer::new(window.clone(), event_loop.owned_display_handle()) {
            Ok(renderer) => renderer,
            Err(error) => {
                self.fail(ClientError::Renderer(error));
                event_loop.exit();
                return;
            }
        };

        let mut camera = *renderer.camera();
        camera.position = INITIAL_CAMERA_POSITION;
        camera.yaw = INITIAL_CAMERA_YAW;
        camera.pitch = INITIAL_CAMERA_PITCH;
        renderer.update_camera(&camera);

        let meshes = demo_scene::build_demo_meshes();
        let mesh_count = renderer.upload_chunk_meshes(&meshes);
        let adapter_name = renderer.adapter_name().to_string();
        let adapter_summary = renderer.adapter_summary();
        println!(
            "bol-client: adapter=\"{adapter_name}\" summary={adapter_summary:?} \
             atlas={:?} meshes={mesh_count} ({} demo subchunk buffer(s))",
            renderer.terrain_atlas_dimensions(),
            meshes.len(),
        );

        self.window = Some(window.clone());
        self.renderer = Some(renderer);
        self.mesh_count = mesh_count;
        self.adapter_name = Some(adapter_name);
        self.adapter_summary = Some(adapter_summary);
        self.started_at = Some(Instant::now());
        self.last_frame = Instant::now();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => self.render_frame(event_loop),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, event),
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if focused {
                    self.grab_cursor();
                } else {
                    self.release_cursor();
                    self.controller.clear_keys();
                }
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        let DeviceEvent::MouseMotion { delta } = event else {
            return;
        };
        if !(self.focused && self.cursor_grabbed) {
            return;
        }
        if let Some(renderer) = self.renderer.as_mut() {
            let mut camera = *renderer.camera();
            self.controller
                .apply_mouse_delta(&mut camera, delta.0, delta.1);
            renderer.update_camera(&camera);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_defaults_to_unbounded_run() {
        let config = AppConfig::parse_args(Vec::<&str>::new()).expect("empty args are valid");
        assert_eq!(config, AppConfig::default());
        assert_eq!(config.max_frames, None);
    }

    #[test]
    fn parse_args_accepts_frames_limit() {
        let config = AppConfig::parse_args(["--frames", "3"]).expect("valid --frames");
        assert_eq!(config.max_frames, Some(3));
    }

    #[test]
    fn parse_args_rejects_bad_frames_and_unknown_flags() {
        assert!(AppConfig::parse_args(["--frames"]).is_err());
        assert!(AppConfig::parse_args(["--frames", "0"]).is_err());
        assert!(AppConfig::parse_args(["--frames", "abc"]).is_err());
        assert!(AppConfig::parse_args(["--nope"]).is_err());
    }

    #[test]
    fn parse_args_defaults_window_size_to_the_documented_constants() {
        let config = AppConfig::default();
        assert_eq!(config.width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(config.height, DEFAULT_WINDOW_HEIGHT);
        assert!(!config.capture_last_frame);
    }

    #[test]
    fn parse_args_accepts_window_size_and_capture() {
        let config = AppConfig::parse_args(["--width", "96", "--height", "64", "--capture"])
            .expect("valid flags");
        assert_eq!(config.width, 96);
        assert_eq!(config.height, 64);
        assert!(config.capture_last_frame);
        // Flags are independent: --capture alone keeps the default size.
        let config = AppConfig::parse_args(["--capture"]).expect("valid flags");
        assert_eq!(
            (config.width, config.height),
            (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT)
        );
    }

    #[test]
    fn parse_args_rejects_bad_window_dimensions() {
        assert!(AppConfig::parse_args(["--width"]).is_err());
        assert!(AppConfig::parse_args(["--width", "0"]).is_err());
        assert!(AppConfig::parse_args(["--width", "tiny"]).is_err());
        assert!(AppConfig::parse_args(["--height"]).is_err());
        assert!(AppConfig::parse_args(["--height", "0"]).is_err());
        assert!(AppConfig::parse_args(["--height", "-4"]).is_err());
    }
}
