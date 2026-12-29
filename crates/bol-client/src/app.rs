//! Persistent main-thread client run loop (`IMPL-014`).
//!
//! [`run`] builds a winit 0.30 [`EventLoop`] on the calling (main) thread,
//! creates the OS window once in [`ApplicationHandler::resumed`], creates the
//! long-lived [`Renderer`] bound to that window, uploads the world-placed
//! clean-room demo subchunk scene (`3x1x3` grid at `16`-block spacing), and
//! then drives frames from `WindowEvent::RedrawRequested` until
//! `CloseRequested`, Escape, or the optional `--frames N` smoke limit. Each
//! frame the renderer applies view-frustum culling to placed subchunks; the
//! first frame logs drawn vs. culled mesh-bucket counts.
//!
//! Input is wired synchronously: keyboard events feed
//! [`CameraController::set_key`], raw mouse motion (`DeviceEvent::MouseMotion`
//! while focused with a grabbed cursor) feeds
//! [`CameraController::apply_mouse_delta`], and held movement keys advance the
//! camera each frame with the measured frame delta. No async runtime, no
//! `unsafe`, and no `with_any_thread` (production event loops must stay on
//! the real main thread).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bol_render::AdapterSummary;
use bol_render::pipeline::MaterialPass;
use bol_render::renderer::{Renderer, RendererError};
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
pub const USAGE: &str = "usage: bol-client [--frames N] [--pack-dir DIR]...\n                      \
    [--pack-file FILE]...\n\n\
    Options:\n  \
      --frames N      render N frames, print a summary, and exit (smoke check)\n  \
      --pack-dir DIR  load terrain PNG tiles from a user-supplied Bedrock\n                      \
                      resource pack directory (repeatable)\n  \
      --pack-file F   load terrain PNG tiles from a .mcpack/.zip archive\n                      \
                      in memory, never writing to disk (repeatable)\n  \
      -h, --help      show this help\n\n\
    Packs are layered in flag order: the first pack flag has the highest\n    \
    priority and overrides tiles of later packs; missing/invalid tiles fall\n    \
    back per block to the clean-room tiles. Default (no pack flags) uses the\n    \
    clean-room fallback atlas.\n\n\
    Controls: WASD/arrows move, Space/Shift move up/down, mouse looks, Esc exits.";

/// Configuration for one client run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppConfig {
    /// When set, exit the event loop after rendering this many frames.
    pub max_frames: Option<u32>,
    /// User-supplied Bedrock resource packs in flag order (first flag has
    /// the highest priority) whose PNG terrain tiles replace the clean-room
    /// fallback atlas.
    pub packs: Vec<PackSource>,
}

/// One user-supplied pack input from the command line, in flag order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackSource {
    /// A resource-pack directory on disk (`--pack-dir`).
    Dir(PathBuf),
    /// A `.mcpack`/`.zip` archive loaded fully in memory (`--pack-file`).
    Archive(PathBuf),
}

impl AppConfig {
    /// Parses command-line arguments (excluding `argv[0]`).
    ///
    /// `--help` is handled by the binary before calling this; here
    /// `--frames N` (with `N >= 1`), repeatable `--pack-dir DIR`, and
    /// repeatable `--pack-file ARCHIVE` are accepted.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message for unknown arguments, a missing
    /// `--frames`/`--pack-dir`/`--pack-file` value, an empty pack path, or a non-numeric/zero
    /// frame count.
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
                "--pack-dir" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--pack-dir requires a directory\n{USAGE}".to_string())?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-dir requires a non-empty path\n{USAGE}"));
                    }
                    config.packs.push(PackSource::Dir(PathBuf::from(value.as_ref())));
                }
                "--pack-file" => {
                    let value = iter.next().ok_or_else(|| {
                        "--pack-file requires an archive path\n{USAGE}".to_string()
                    })?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-file requires a non-empty path\n{USAGE}"));
                    }
                    config.packs.push(PackSource::Archive(PathBuf::from(value.as_ref())));
                }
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
    /// The user-supplied resource-pack terrain atlas failed to load.
    Assets(String),
    /// The event loop exited before the window/renderer was ever created.
    NeverResumed,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "event loop failed: {e}"),
            Self::Window(e) => write!(f, "window creation failed: {e}"),
            Self::Renderer(e) => write!(f, "renderer failed: {e}"),
            Self::Assets(msg) => write!(f, "asset pack error: {msg}"),
            Self::NeverResumed => f.write_str("event loop exited before the window was created"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Summary of a completed client run, returned by [`run`].
#[derive(Debug, Clone)]
pub struct RunSummary {
    /// Number of frames rendered and presented.
    pub frames_rendered: u32,
    /// Number of GPU chunk mesh buckets uploaded for the demo scene (all
    /// material passes across all placed subchunks).
    pub mesh_count: usize,
    /// Number of world-placed subchunks in the demo scene.
    pub subchunk_count: usize,
    /// Renderer adapter name selected under ADR-0004.
    pub adapter_name: String,
    /// Backend + device-type classification of the selected adapter.
    pub adapter_summary: AdapterSummary,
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
        mesh_count: app.mesh_count,
        subchunk_count: app.subchunk_count,
        adapter_name,
        adapter_summary,
    })
}

struct ClientApp {
    config: AppConfig,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    controller: CameraController,
    last_frame: Instant,
    frames_rendered: u32,
    mesh_count: usize,
    subchunk_count: usize,
    adapter_name: Option<String>,
    adapter_summary: Option<AdapterSummary>,
    focused: bool,
    cursor_grabbed: bool,
    cursor_grab_error: Option<String>,
    cursor_grab_warned: bool,
    fatal_error: Option<ClientError>,
}

impl ClientApp {
    fn new(config: AppConfig) -> Self {
        Self {
            config,
            window: None,
            renderer: None,
            controller: CameraController::new(),
            last_frame: Instant::now(),
            frames_rendered: 0,
            mesh_count: 0,
            subchunk_count: 0,
            adapter_name: None,
            adapter_summary: None,
            focused: false,
            cursor_grabbed: false,
            cursor_grab_error: None,
            cursor_grab_warned: false,
            fatal_error: None,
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
        let result = renderer.render();
        if let Err(error) = result {
            self.fatal_error = Some(ClientError::Renderer(error));
            event_loop.exit();
            return;
        }

        self.frames_rendered += 1;
        if self.frames_rendered == 1 {
            println!(
                "bol-client: frame 1 frustum culling: drew {} of {} mesh bucket(s) ({} culled)",
                renderer.drawn_mesh_count(),
                renderer.mesh_count(),
                renderer.culled_mesh_count(),
            );
        }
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
            .with_inner_size(PhysicalSize::new(
                DEFAULT_WINDOW_WIDTH,
                DEFAULT_WINDOW_HEIGHT,
            ))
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

        // IMPL-020: packs are layered in flag order (first flag = highest
        // priority); directories and .mcpack/.zip archives both feed one
        // PackStack and the atlas composes across layers per tile.
        if !self.config.packs.is_empty() {
            let mut layers = Vec::with_capacity(self.config.packs.len());
            for (index, pack) in self.config.packs.iter().enumerate() {
                let layer = match pack {
                    PackSource::Dir(path) => {
                        bol_assets::PackLayer::from_directory(
                            format!("dir:{}: {}", index, path.display()),
                            path,
                        )
                    }
                    PackSource::Archive(path) => bol_assets::PackLayer::from_archive_file(
                        format!("zip:{}: {}", index, path.display()),
                        path,
                    ),
                };
                let layer = match layer {
                    Ok(layer) => layer,
                    Err(error) => {
                        self.fail(ClientError::Assets(error.to_string()));
                        event_loop.exit();
                        return;
                    }
                };
                layers.push(layer);
            }
            let stack = bol_assets::PackStack::new(layers);
            let atlas = match bol_assets::build_pack_atlas_from_stack(&stack) {
                Ok(atlas) => atlas,
                Err(error) => {
                    self.fail(ClientError::Assets(error.to_string()));
                    event_loop.exit();
                    return;
                }
            };
            if let Err(error) =
                renderer.upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba)
            {
                self.fail(ClientError::Renderer(error));
                event_loop.exit();
                return;
            }
            println!(
                "bol-client: pack atlas: {} layer(s) [{}]: {} tile(s) from pack, \
                 {} fallback tile(s)",
                stack.layer_count(),
                stack.layer_names().join(", "),
                atlas.pack_tile_count(),
                atlas.fallback_tile_count(),
            );
            for fallback in &atlas.fallbacks {
                println!(
                    "bol-client: pack atlas fallback {}: {}",
                    fallback.block_id, fallback.reason
                );
            }
        }

        let scene = demo_scene::build_demo_scene();
        let subchunk_count = scene.len();
        let mesh_count = renderer.upload_subchunk_meshes_placed(&scene);
        let opaque_meshes = renderer.mesh_count_for_pass(MaterialPass::Opaque);
        let cutout_meshes = renderer.mesh_count_for_pass(MaterialPass::Cutout);
        let translucent_meshes = renderer.mesh_count_for_pass(MaterialPass::Translucent);
        let adapter_name = renderer.adapter_name().to_string();
        let adapter_summary = renderer.adapter_summary();
        println!(
            "bol-client: adapter=\"{adapter_name}\" summary={adapter_summary:?} \
             atlas={:?} meshes={mesh_count} ({subchunk_count} placed subchunks 3x1x3: \
             opaque={opaque_meshes} cutout={cutout_meshes} translucent={translucent_meshes})",
            renderer.terrain_atlas_dimensions(),
        );

        self.window = Some(window.clone());
        self.renderer = Some(renderer);
        self.mesh_count = mesh_count;
        self.subchunk_count = subchunk_count;
        self.adapter_name = Some(adapter_name);
        self.adapter_summary = Some(adapter_summary);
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
    fn parse_args_accepts_frames_limit_and_packs() {
        let config = AppConfig::parse_args(["--frames", "3"]).expect("valid --frames");
        assert_eq!(config.max_frames, Some(3));
        assert_eq!(config.packs, Vec::new());

        let config = AppConfig::parse_args(["--pack-dir", "/tmp/my-pack", "--frames", "2"])
            .expect("valid --pack-dir");
        assert_eq!(config.max_frames, Some(2));
        assert_eq!(
            config.packs,
            vec![PackSource::Dir(PathBuf::from("/tmp/my-pack"))]
        );
    }

    #[test]
    fn parse_args_layers_packs_in_flag_order() {
        let config = AppConfig::parse_args([
            "--pack-file",
            "/tmp/override.mcpack",
            "--pack-dir",
            "/tmp/base-pack",
            "--pack-dir",
            "/tmp/other-pack",
        ])
        .expect("pack flags parse");
        assert_eq!(
            config.packs,
            vec![
                PackSource::Archive(PathBuf::from("/tmp/override.mcpack")),
                PackSource::Dir(PathBuf::from("/tmp/base-pack")),
                PackSource::Dir(PathBuf::from("/tmp/other-pack")),
            ],
            "packs keep flag order; the first flag has the highest priority"
        );
    }

    #[test]
    fn parse_args_rejects_bad_frames_and_unknown_flags() {
        assert!(AppConfig::parse_args(["--frames"]).is_err());
        assert!(AppConfig::parse_args(["--frames", "0"]).is_err());
        assert!(AppConfig::parse_args(["--frames", "abc"]).is_err());
        assert!(AppConfig::parse_args(["--nope"]).is_err());
        assert!(AppConfig::parse_args(["--pack-dir"]).is_err());
        assert!(AppConfig::parse_args(["--pack-dir", ""]).is_err());
        assert!(AppConfig::parse_args(["--pack-file"]).is_err());
        assert!(AppConfig::parse_args(["--pack-file", ""]).is_err());
    }
}
