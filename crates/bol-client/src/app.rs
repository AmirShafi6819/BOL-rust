//! Persistent main-thread client run loop (`IMPL-014`).
//!
//! [`run`] builds a winit 0.30 [`EventLoop`] on the calling (main) thread,
//! creates the OS window once in [`ApplicationHandler::resumed`], creates the
//! long-lived [`Renderer`] bound to that window, uploads the world-placed
//! clean-room demo subchunk scene (`3x1x3` grid at `16`-block spacing) through
//! [`crate::streaming::ChunkStreamer`], and then drives frames from
//! `WindowEvent::RedrawRequested` until `CloseRequested`, Escape, or the
//! optional `--frames N` smoke limit. When camera movement crosses a subchunk
//! boundary the streamer rebuilds the loaded window (load/unload + neighbor
//! remesh) and the renderer replaces the uploaded mesh set. Each frame the
//! renderer applies view-frustum culling to placed subchunks; the first frame
//! logs drawn vs. culled mesh-bucket counts.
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

use bol_core::{ChunkPos, DimensionId};
use bol_render::AdapterSummary;
use bol_render::pipeline::MaterialPass;
use bol_render::renderer::{CapturedFrame, Renderer, RendererError, SKY_CLEAR_COLOR, SkySettings};
use bol_session::{
    AuthTitle, ConnectionConfig, ConnectionEvent, DownloadedResourcePack, GameSessionEvent,
    LevelChunk, SUBCHUNK_REQUEST_MODE_LIMITED, SUBCHUNK_REQUEST_MODE_LIMITLESS, StartGame,
};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::block_registry::BlockVisuals;
use crate::camera_controller::CameraController;
use crate::demo_scene;
use crate::server_connection::{ServerMessage, ServerWorker, format_server_message};
use crate::server_scene::{SceneMeshJob, SceneMeshLimits, ServerChunkStore};
use crate::streaming::{ChunkStreamer, DEFAULT_STREAM_RADIUS, StreamUpdate};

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
/// Per-frame time budget for incremental server scene meshing.
const SCENE_MESH_STEP_TIME_BUDGET: Duration = Duration::from_millis(4);
/// Distance where linear distance fog starts, in blocks.
const SKY_FOG_START: f32 = 48.0;
/// Distance where linear distance fog reaches full sky color, in blocks.
const SKY_FOG_END: f32 = 160.0;
/// Maximum candidate subchunks meshed per frame during scene rebuilding.
const SCENE_MESH_STEP_CANDIDATES: usize = 8;
/// Default offline-mode username used with `--server` when `--username` is absent.
pub const DEFAULT_OFFLINE_USERNAME: &str = "BolPlayer";
/// `resource_pack_type::RESOURCES` from protocol 766 (`ResourcePackDataInfo`).
const RESOURCE_PACK_TYPE_RESOURCES: u8 = 6;
/// Command-line usage text (also printed by `--help`).
pub const USAGE: &str = "usage: bol-client [--frames N] [--run-seconds S] [--width W] [--height H] \
    [--capture] [--server HOST:PORT] [--online] [--username NAME] [--pack-dir DIR]... \
    [--pack-file FILE]... [--pack-cache-dir DIR] [--game-dir DIR]\n\n\
    Options:\n  \
      --frames N       render N frames, print a summary, and exit (smoke check)\n  \
      --run-seconds S  stop after S seconds of rendering (smoke check)\n  \
      --width W        initial window width in physical pixels (default 960)\n  \
      --height H       initial window height in physical pixels (default 600)\n  \
      --capture        with --frames: read back the final frame and print a\n                       \
                       brightness diagnostic (visible-geometry verification)\n  \
      --server ADDR    connect to a Bedrock server (host:port)\n  \
      --online         authenticate with Microsoft/Xbox Live device-code sign-in\n                       \
                       for --server (no silent offline fallback; refresh token\n                       \
                       cached in Linux Secret Service)\n  \
      --username NAME  offline username for --server (default BolPlayer);\n                       \
                       requires online-mode=false on the server and cannot\n                       \
                       be combined with --online\n  \
      --pack-dir DIR   load terrain PNG tiles from a resource-pack directory;\n                       \
                       repeatable, earlier flags have higher priority\n  \
      --pack-file FILE load terrain PNG tiles from an in-memory .mcpack/.zip\n                       \
                       archive; repeatable, earlier flags have higher priority\n  \
      --pack-cache-dir DIR  cache verified server resource packs on disk at DIR\n                       \
                       (SHA-256 verified, reused when unchanged)\n  \
      --game-dir DIR   load the user's own Bedrock game data (resource_packs/vanilla\n                       \
                       + versioned vanilla_* overlays) from DIR for rendering\n  \
      -h, --help       show this help\n\n\
    Pack layers are resolved in command-line order (first = highest priority);\n\
    user-supplied pack layers take priority over packs downloaded from a server.\n\
    Without pack flags and server packs the clean-room fallback atlas is used.\n\
    With --server and no --game-dir, an installed Bedrock data directory is\n\
    auto-detected (BOL_GAME_DATA_DIR or XDG/HOME bedrock-on-linux/games/uwp).\n\
    When game data is loaded its dynamic terrain atlas is layered with user\n\
    pack layers and downloaded server packs (user layers first, then server).\n\
    Authentication mode is explicit: without --online, --server uses offline\n\
    username login (online-mode=false servers only); with --online, sign-in\n\
    uses your legitimate Microsoft account and never silently falls back to\n\
    offline mode.\n\n\
    Controls: WASD/arrows move, Space/Shift move up/down, mouse looks, Esc exits.";

/// One user-supplied resource-pack layer source from the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackSource {
    /// Resource-pack directory (`--pack-dir DIR`).
    Dir(PathBuf),
    /// `.mcpack` / `.zip` archive read fully into memory (`--pack-file FILE`).
    Archive(PathBuf),
}

impl PackSource {
    /// Filesystem path of this pack layer.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        match self {
            Self::Dir(path) | Self::Archive(path) => path,
        }
    }

    /// Human-readable source kind for logs and errors.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Dir(_) => "dir",
            Self::Archive(_) => "archive",
        }
    }
}

/// Configuration for one client run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    /// When set, exit the event loop after rendering this many frames.
    pub max_frames: Option<u32>,
    /// When set, exit the event loop after rendering for this many seconds.
    pub run_seconds: Option<u32>,
    /// Bedrock server (`host:port`) to connect to on startup.
    pub server_address: Option<String>,
    /// When `false` (default), `--server` uses explicit offline username login.
    /// When `true`, `--online` enables Microsoft/Xbox Live device-code sign-in.
    pub online: bool,
    /// Offline-mode username used for `--server` logins when `online` is `false`.
    pub username: String,
    /// Initial window width in physical pixels.
    pub width: u32,
    /// Initial window height in physical pixels.
    pub height: u32,
    /// With `max_frames` set, read the final rendered frame back to host
    /// memory and return it in [`RunSummary::last_frame`] (smoke-test and
    /// diagnostic path; steady-state frames never pay readback cost).
    pub capture_last_frame: bool,
    /// Ordered user-supplied resource-pack layers; index `0` (the first pack
    /// flag on the command line) has highest priority. Empty means the
    /// clean-room fallback atlas.
    pub pack_sources: Vec<PackSource>,
    /// Optional directory for the bounded on-disk cache of verified server
    /// resource packs (`--pack-cache-dir DIR`).
    pub pack_cache_dir: Option<PathBuf>,
    /// Optional Bedrock game `data` directory (`--game-dir DIR`) providing the
    /// user's own resource packs for dynamic terrain rendering.
    pub game_dir: Option<PathBuf>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            max_frames: None,
            run_seconds: None,
            server_address: None,
            online: false,
            username: DEFAULT_OFFLINE_USERNAME.to_string(),
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            capture_last_frame: false,
            pack_sources: Vec::new(),
            pack_cache_dir: None,
            game_dir: None,
        }
    }
}

impl AppConfig {
    /// Parses command-line arguments (excluding `argv[0]`).
    ///
    /// `--help` is handled by the binary before calling this; here
    /// `--frames N` (with `N >= 1`), `--run-seconds S` (with `S >= 1`),
    /// `--width W`/`--height H` (with `W/H >= 1`), `--capture`,
    /// `--server HOST:PORT`, `--online`, `--username NAME`, repeatable
    /// `--pack-dir DIR`, repeatable `--pack-file FILE`,
    /// `--pack-cache-dir DIR`, and `--game-dir DIR` are accepted. Pack layers are stored in
    /// command-line order (first flag = highest priority). `--username`
    /// requires `--server`, `--online` requires `--server` and cannot be
    /// combined with `--username`, and `--server` requires a `host:port`
    /// endpoint.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message for unknown arguments, a missing
    /// value, an empty pack path, invalid server endpoint or username,
    /// `--username` without `--server`, or a non-numeric/zero frame count,
    /// duration, or window dimension.
    pub fn parse_args<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut config = Self::default();
        let mut username_set = false;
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
                "--run-seconds" => {
                    let value = iter.next().ok_or_else(|| {
                        "--run-seconds requires a number of seconds\n{USAGE}".to_string()
                    })?;
                    let seconds: u32 = value.as_ref().parse().map_err(|_| {
                        format!("invalid --run-seconds value '{}'\n{USAGE}", value.as_ref())
                    })?;
                    if seconds == 0 {
                        return Err(format!("--run-seconds must be at least 1\n{USAGE}"));
                    }
                    config.run_seconds = Some(seconds);
                }
                "--server" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--server requires host:port\n{USAGE}".to_string())?;
                    let server = value.as_ref().trim();
                    validate_server_address(server)?;
                    config.server_address = Some(server.to_string());
                }
                "--online" => config.online = true,
                "--username" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--username requires a name\n{USAGE}".to_string())?;
                    let username = value.as_ref().trim();
                    if username.is_empty() {
                        return Err(format!("--username requires a non-empty name\n{USAGE}"));
                    }
                    config.username = username.to_string();
                    username_set = true;
                }
                "--width" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--width requires a pixel count\n{USAGE}".to_string())?;
                    config.width = value.as_ref().parse().map_err(|_| {
                        format!("invalid --width value '{}'\n{USAGE}", value.as_ref())
                    })?;
                    if config.width == 0 {
                        return Err(format!("--width must be at least 1\n{USAGE}"));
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
                        return Err(format!("--height must be at least 1\n{USAGE}"));
                    }
                }
                "--capture" => config.capture_last_frame = true,
                "--pack-dir" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--pack-dir requires a directory\n{USAGE}".to_string())?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-dir requires a non-empty path\n{USAGE}"));
                    }
                    config
                        .pack_sources
                        .push(PackSource::Dir(PathBuf::from(value.as_ref())));
                }
                "--pack-file" => {
                    let value = iter.next().ok_or_else(|| {
                        "--pack-file requires an archive path\n{USAGE}".to_string()
                    })?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-file requires a non-empty path\n{USAGE}"));
                    }
                    config
                        .pack_sources
                        .push(PackSource::Archive(PathBuf::from(value.as_ref())));
                }
                "--pack-cache-dir" => {
                    let value = iter.next().ok_or_else(|| {
                        "--pack-cache-dir requires a directory\n{USAGE}".to_string()
                    })?;
                    if value.as_ref().is_empty() {
                        return Err(format!(
                            "--pack-cache-dir requires a non-empty path\n{USAGE}"
                        ));
                    }
                    config.pack_cache_dir = Some(PathBuf::from(value.as_ref()));
                }
                "--game-dir" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--game-dir requires a directory\n{USAGE}".to_string())?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--game-dir requires a non-empty path\n{USAGE}"));
                    }
                    config.game_dir = Some(PathBuf::from(value.as_ref()));
                }
                other => return Err(format!("unknown argument '{other}'\n{USAGE}")),
            }
        }
        if username_set && config.server_address.is_none() {
            return Err(format!("--username requires --server\n{USAGE}"));
        }
        if config.online && config.server_address.is_none() {
            return Err(format!("--online requires --server\n{USAGE}"));
        }
        if config.online && username_set {
            return Err(format!("--username cannot be used with --online\n{USAGE}"));
        }
        Ok(config)
    }
}

fn validate_server_address(server: &str) -> Result<(), String> {
    if server.is_empty() {
        return Err(format!("--server requires a non-empty host:port\n{USAGE}"));
    }
    if server.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid --server value '{server}': expected host:port\n{USAGE}"
        ));
    }
    let Some((host, port)) = server.rsplit_once(':') else {
        return Err(format!(
            "invalid --server value '{server}': expected host:port\n{USAGE}"
        ));
    };
    if host.is_empty() || host == "[]" {
        return Err(format!(
            "invalid --server value '{server}': expected host:port\n{USAGE}"
        ));
    }
    match port.parse::<u16>() {
        Ok(0) | Err(_) => Err(format!(
            "invalid --server port in '{server}': expected 1-65535\n{USAGE}"
        )),
        Ok(_) => Ok(()),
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
    /// A resource-pack layer, cache, or terrain atlas failed to load.
    Assets(String),
    /// The event loop exited before the window/renderer was ever created.
    NeverResumed,
    /// The background server-connection worker could not be spawned.
    ConnectionWorker(std::io::Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "event loop failed: {e}"),
            Self::Window(e) => write!(f, "window creation failed: {e}"),
            Self::Renderer(e) => write!(f, "renderer failed: {e}"),
            Self::Assets(msg) => write!(f, "asset pack error: {msg}"),
            Self::NeverResumed => f.write_str("event loop exited before the window was created"),
            Self::ConnectionWorker(e) => {
                write!(f, "server connection worker failed to start: {e}")
            }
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
    /// Number of GPU chunk mesh buckets uploaded for the demo scene (all
    /// material passes across all placed subchunks).
    pub mesh_count: usize,
    /// Number of world-placed subchunks in the demo scene.
    pub subchunk_count: usize,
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
    let event_loop = EventLoop::with_user_event()
        .build()
        .map_err(ClientError::EventLoop)?;
    let wake_proxy = event_loop.create_proxy();
    let mut app = ClientApp::new(config, wake_proxy);
    let loop_result = event_loop.run_app(&mut app).map_err(ClientError::EventLoop);
    app.shutdown_server();
    loop_result?;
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
        subchunk_count: app.subchunk_count,
        adapter_name,
        adapter_summary,
        last_frame: app.last_capture,
    })
}

struct ClientApp {
    config: AppConfig,
    wake_proxy: EventLoopProxy<()>,
    server_worker: Option<ServerWorker>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    streamer: Option<ChunkStreamer>,
    controller: CameraController,
    started_at: Option<Instant>,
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
    last_capture: Option<CapturedFrame>,
    pack_cache: Option<bol_assets::PackCache>,
    cli_pack_layers: Vec<bol_assets::PackLayer>,
    received_chunks: ServerChunkStore,
    base_game_assets: Option<bol_assets::GameTerrainAssets>,
    game_assets: Option<bol_assets::GameTerrainAssets>,
    game_assets_layered: bool,
    server_pack_layers: Vec<bol_assets::PackLayer>,
    last_start_game: Option<StartGame>,
    block_visuals: Option<BlockVisuals>,
    server_scene_dirty: bool,
    server_scene_center: Option<[i32; 3]>,
    server_scene_job: Option<(SceneMeshJob, [i32; 3])>,
    pending_spawn_view: Option<([f32; 3], f32, f32)>,
}

impl ClientApp {
    fn new(config: AppConfig, wake_proxy: EventLoopProxy<()>) -> Self {
        Self {
            config,
            wake_proxy,
            server_worker: None,
            window: None,
            renderer: None,
            streamer: None,
            controller: CameraController::new(),
            started_at: None,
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
            last_capture: None,
            pack_cache: None,
            cli_pack_layers: Vec::new(),
            received_chunks: ServerChunkStore::new(),
            base_game_assets: None,
            game_assets: None,
            game_assets_layered: false,
            server_pack_layers: Vec::new(),
            last_start_game: None,
            block_visuals: None,
            server_scene_dirty: false,
            server_scene_center: None,
            server_scene_job: None,
            pending_spawn_view: None,
        }
    }

    fn fail(&mut self, error: ClientError) {
        if self.fatal_error.is_none() {
            self.fatal_error = Some(error);
        }
    }

    fn start_server(&mut self, event_loop: &ActiveEventLoop) {
        let Some(server_address) = self.config.server_address.clone() else {
            return;
        };
        if self.server_worker.is_some() {
            return;
        }
        self.reset_server_packs();
        if self.block_visuals.is_some()
            || !self.received_chunks.is_empty()
            || self.server_scene_center.is_some()
        {
            self.reset_server_session("new connection");
        }
        let proxy = self.wake_proxy.clone();
        let wake = Box::new(move || {
            let _ = proxy.send_event(());
        });
        let spawned = if self.config.online {
            ServerWorker::spawn_online(server_address, AuthTitle::default(), wake)
        } else {
            let config = ConnectionConfig::offline(server_address, self.config.username.clone());
            ServerWorker::spawn(config, wake)
        };
        match spawned {
            Ok(worker) => self.server_worker = Some(worker),
            Err(error) => {
                self.fail(ClientError::ConnectionWorker(error));
                event_loop.exit();
            }
        }
    }

    fn process_server_messages(&mut self, event_loop: &ActiveEventLoop) {
        let mut messages = Vec::new();
        if let Some(worker) = &self.server_worker {
            while let Some(message) = worker.try_recv() {
                messages.push(message);
            }
        }
        for message in &messages {
            println!("{}", format_server_message(message));
            if matches!(
                message,
                ServerMessage::Connecting { .. }
                    | ServerMessage::OnlineConnecting { .. }
                    | ServerMessage::AttemptFailed { .. }
                    | ServerMessage::ReconnectScheduled { .. }
            ) {
                self.reset_connection_attempt("server reconnect");
            }
            if let ServerMessage::DownloadedPacks { packs, .. } = message {
                self.apply_downloaded_packs(packs, event_loop);
            }
            if let ServerMessage::Chunks { chunks, .. } = message {
                self.apply_received_chunks(chunks);
            }
            if let ServerMessage::Event {
                event: ConnectionEvent::Game(GameSessionEvent::StartGame(start_game)),
                ..
            } = message
            {
                self.apply_start_game(start_game);
            }
            if let ServerMessage::Event {
                event: ConnectionEvent::Disconnected { .. },
                ..
            } = message
            {
                self.reset_server_session("disconnected");
                self.reset_server_packs();
            }
        }
    }

    /// Clears per-session server pack layers and restores the base atlas
    /// (dynamic vanilla+CLI atlas when game data is active, otherwise the CLI
    /// legacy pack atlas or the default clean-room fallback atlas).
    fn reset_server_packs(&mut self) {
        let had_server_layers = !self.server_pack_layers.is_empty();
        self.server_pack_layers.clear();
        if self.game_assets_layered {
            let Some(base) = self.base_game_assets.clone() else {
                self.game_assets_layered = false;
                return;
            };
            if let Some(renderer) = self.renderer.as_mut()
                && let Err(error) = renderer.upload_terrain_atlas(
                    base.atlas.width,
                    base.atlas.height,
                    &base.atlas.rgba,
                )
            {
                self.fail(ClientError::Renderer(error));
                return;
            }
            self.game_assets = Some(base);
            self.game_assets_layered = false;
            return;
        }
        if !had_server_layers || self.base_game_assets.is_some() {
            return;
        }
        let atlas = if self.cli_pack_layers.is_empty() {
            None
        } else {
            match bol_assets::build_pack_atlas_from_stack(&bol_assets::PackStack::new(
                self.cli_pack_layers.clone(),
            )) {
                Ok(atlas) => Some(atlas),
                Err(error) => {
                    eprintln!(
                        "bol-client: base pack atlas restore error: {error}; using fallback atlas"
                    );
                    None
                }
            }
        };
        let (width, height, rgba) = match atlas {
            Some(atlas) => (atlas.width, atlas.height, atlas.rgba),
            None => (
                bol_render::atlas::ATLAS_WIDTH,
                bol_render::atlas::ATLAS_HEIGHT,
                bol_render::atlas::fallback_atlas_rgba(),
            ),
        };
        if let Some(renderer) = self.renderer.as_mut()
            && let Err(error) = renderer.upload_terrain_atlas(width, height, &rgba)
        {
            self.fail(ClientError::Renderer(error));
        }
    }

    /// Resets session state and server pack layers at reconnect/failure
    /// boundaries, including error-driven worker retries that do not emit a
    /// `ConnectionEvent::Disconnected`.
    fn reset_connection_attempt(&mut self, reason: &str) {
        let had_session = self.block_visuals.is_some()
            || !self.received_chunks.is_empty()
            || self.server_scene_center.is_some()
            || self.last_start_game.is_some();
        let had_packs = self.game_assets_layered || !self.server_pack_layers.is_empty();
        if !had_session && !had_packs {
            return;
        }
        if had_session {
            self.reset_server_session(reason);
        }
        self.reset_server_packs();
    }

    /// Clears per-session chunk/scene state so a disconnect, reconnect, or new
    /// `StartGame` never renders columns uploaded for the previous session.
    fn reset_server_session(&mut self, reason: &str) {
        let had_session = self.block_visuals.is_some()
            || !self.received_chunks.is_empty()
            || self.server_scene_center.is_some();
        self.received_chunks.clear();
        self.last_start_game = None;
        self.block_visuals = None;
        self.server_scene_center = None;
        self.server_scene_job = None;
        self.pending_spawn_view = None;
        self.server_scene_dirty = false;
        self.mesh_count = 0;
        self.subchunk_count = 0;
        if let Some(renderer) = self.renderer.as_mut()
            && let Err(error) = renderer.upload_subchunk_meshes_placed(&[])
        {
            self.fail(ClientError::Renderer(error));
        }
        if had_session {
            println!("bol-client: server session reset ({reason})");
        }
    }

    fn apply_start_game(&mut self, start_game: &StartGame) {
        self.reset_server_session("StartGame");
        self.last_start_game = Some(start_game.clone());
        let visuals = BlockVisuals::from_start_game(start_game, self.game_assets.as_ref());
        println!("bol-client: block registry: {}", visuals.summary());
        self.block_visuals = Some(visuals);
        self.server_scene_dirty = false;
        self.server_scene_center = None;
        self.server_scene_job = None;
        self.pending_spawn_view =
            Some((start_game.player_position, start_game.yaw, start_game.pitch));
    }

    /// Decodes streamed server `LevelChunk` packets into world columns and
    /// keeps them in a bounded position-keyed map for rendering. Malformed or
    /// unsupported chunks are reported without aborting the connection.
    fn apply_received_chunks(&mut self, chunks: &[LevelChunk]) {
        let mut decoded = 0usize;
        let mut failed = 0usize;
        let mut skipped_sentinel = 0usize;
        let mut subchunks = 0usize;
        let mut block_entities = 0usize;
        let mut payload_bytes = 0usize;
        for chunk in chunks {
            payload_bytes += chunk.raw_payload.len();
            let Some(dimension) = DimensionId::from_i32(chunk.dimension) else {
                eprintln!(
                    "bol-client: chunk [{}, {}] decode failed: unknown dimension {}",
                    chunk.position[0], chunk.position[1], chunk.dimension
                );
                failed += 1;
                continue;
            };
            if chunk.sub_chunk_count == SUBCHUNK_REQUEST_MODE_LIMITLESS
                || chunk.sub_chunk_count == SUBCHUNK_REQUEST_MODE_LIMITED
            {
                eprintln!(
                    "bol-client: chunk [{}, {}] skipped: subchunk request mode sentinel 0x{:08X} is not supported yet",
                    chunk.position[0], chunk.position[1], chunk.sub_chunk_count
                );
                skipped_sentinel += 1;
                continue;
            }
            let Ok(sub_chunk_count) = usize::try_from(chunk.sub_chunk_count) else {
                failed += 1;
                continue;
            };
            let pos = ChunkPos::new(chunk.position[0], chunk.position[1]);
            match bol_world::chunk_from_network_payload(
                sub_chunk_count,
                pos,
                dimension,
                &chunk.raw_payload,
            ) {
                Ok(column) => {
                    subchunks += column.subchunks.len();
                    block_entities += column.block_entities.len();
                    self.received_chunks.insert(chunk.position, column);
                    decoded += 1;
                }
                Err(error) => {
                    eprintln!(
                        "bol-client: chunk [{}, {}] decode failed: {error}",
                        chunk.position[0], chunk.position[1]
                    );
                    failed += 1;
                }
            }
        }
        if decoded > 0 {
            self.server_scene_dirty = true;
        }
        println!(
            "bol-client: chunks: decoded {decoded} of {} received ({skipped_sentinel} skipped sentinel, {failed} failed; {subchunks} subchunk(s), {block_entities} block entity(ies), {payload_bytes} payload bytes; {} stored) [{} decoded bytes retained]",
            chunks.len(),
            self.received_chunks.len(),
            self.received_chunks.bytes()
        );
    }

    /// Caches verified server resource packs and rebuilds the layered pack
    /// stack + terrain atlas (user CLI layers first, then server packs in
    /// download order). Encrypted or non-resource packs are reported and
    /// skipped; malformed server archives are reported without aborting the
    /// connection.
    fn apply_downloaded_packs(
        &mut self,
        packs: &[DownloadedResourcePack],
        event_loop: &ActiveEventLoop,
    ) {
        let mut new_layers = Vec::new();
        for (index, pack) in packs.iter().enumerate() {
            let ordinal = self.server_pack_layers.len() + index + 1;
            if let Some(reason) = server_pack_skip_reason(pack) {
                eprintln!(
                    "bol-client: server pack {ordinal}: {} version={} skipped: {reason}",
                    pack.pack_id, pack.version
                );
                continue;
            }
            let label = format!("{}@{}", pack.pack_id, pack.version);
            let layer = match bol_assets::PackLayer::from_archive_bytes(label, &pack.data) {
                Ok(layer) => layer,
                Err(error) => {
                    eprintln!(
                        "bol-client: server pack {ordinal}: {} version={} rejected: {error}",
                        pack.pack_id, pack.version
                    );
                    continue;
                }
            };
            println!(
                "bol-client: server pack {ordinal}: {} version={} type={} ({} bytes, {} file(s))",
                pack.pack_id,
                pack.version,
                pack.pack_type,
                pack.data.len(),
                layer.entry_count()
            );
            if let Some(manifest) = layer.manifest() {
                println!(
                    "bol-client: server pack {ordinal} manifest: {}",
                    format_layer_manifest(manifest)
                );
            }
            if let Some(cache) = &self.pack_cache {
                match cache.store(&pack.data) {
                    Ok(info) => {
                        println!(
                            "bol-client: server pack {ordinal} cache: {} verified entry {} (sha256={}, {} bytes)",
                            if info.reused { "reused" } else { "stored" },
                            info.path.display(),
                            info.sha256,
                            info.size
                        );
                    }
                    Err(error) => {
                        eprintln!(
                            "bol-client: server pack {ordinal} cache error: {error} (using in-memory pack)"
                        );
                    }
                }
            }
            new_layers.push(layer);
        }
        if new_layers.is_empty() {
            return;
        }
        let mut candidate_server_layers = self.server_pack_layers.clone();
        candidate_server_layers.extend(new_layers);
        let mut layers = self.cli_pack_layers.clone();
        layers.extend(candidate_server_layers.iter().cloned());
        let origin = format_pack_origin(&self.cli_pack_layers, &candidate_server_layers);
        if let Some(base_assets) = self.base_game_assets.as_ref() {
            let layered = match base_assets.with_higher_priority_layers(&layers) {
                Ok(layered) => layered,
                Err(error) => {
                    eprintln!(
                        "bol-client: game atlas pack layering error: {error}; keeping the existing atlas"
                    );
                    return;
                }
            };
            let upload = match self.renderer.as_mut() {
                Some(renderer) => renderer.upload_terrain_atlas(
                    layered.atlas.width,
                    layered.atlas.height,
                    &layered.atlas.rgba,
                ),
                None => return,
            };
            if let Err(error) = upload {
                self.fail(ClientError::Renderer(error));
                event_loop.exit();
                return;
            }
            println!(
                "bol-client: game atlas layered from {origin}: {} layer(s), {} terrain alias(es), {} block mapping(s), {} atlas tile(s) {}x{} ({} fallback(s))",
                layered.stack.len(),
                layered.terrain.entries.len(),
                layered.blocks.blocks.len(),
                layered.atlas.tile_count,
                layered.atlas.width,
                layered.atlas.height,
                layered.atlas.missing_tile_fallbacks(),
            );
            self.server_pack_layers = candidate_server_layers;
            self.game_assets = Some(layered);
            self.game_assets_layered = true;
            self.refresh_visuals_and_scenes_after_atlas_change();
            return;
        }
        let stack = bol_assets::PackStack::new(layers);
        let atlas = match bol_assets::build_pack_atlas_from_stack(&stack) {
            Ok(atlas) => atlas,
            Err(error) => {
                eprintln!(
                    "bol-client: server pack atlas error: {error}; keeping the existing atlas"
                );
                return;
            }
        };
        let upload = match self.renderer.as_mut() {
            Some(renderer) => renderer.upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba),
            None => return,
        };
        if let Err(error) = upload {
            self.fail(ClientError::Renderer(error));
            event_loop.exit();
            return;
        }
        self.server_pack_layers = candidate_server_layers;
        println!(
            "bol-client: pack atlas from {origin}: {} tile(s) from pack, {} fallback tile(s)",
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

    /// Rebuilds the active block registry and schedules a fresh scene mesh
    /// after the dynamic terrain atlas was rebuilt with layered pack content.
    fn refresh_visuals_and_scenes_after_atlas_change(&mut self) {
        if let Some(start_game) = self.last_start_game.as_ref() {
            let visuals = BlockVisuals::from_start_game(start_game, self.game_assets.as_ref());
            println!(
                "bol-client: block registry refreshed after atlas update: {}",
                visuals.summary()
            );
            self.block_visuals = Some(visuals);
        }
        if self.config.server_address.is_some() {
            self.server_scene_job = None;
            self.server_scene_center = None;
            if !self.received_chunks.is_empty() {
                self.server_scene_dirty = true;
            }
        } else if let Some(streamer) = self.streamer.as_mut() {
            streamer.invalidate();
        }
    }

    fn shutdown_server(&mut self) {
        let Some(mut worker) = self.server_worker.take() else {
            return;
        };
        worker.shutdown();
        while let Some(message) = worker.try_recv() {
            println!("{}", format_server_message(&message));
        }
    }

    /// Bounded runs (`--frames`/`--run-seconds`) are smoke checks and keep a
    /// deterministic camera; interactive runs grab the cursor for mouse look.
    fn accepts_pointer_input(&self) -> bool {
        self.config.max_frames.is_none() && self.config.run_seconds.is_none()
    }

    fn grab_cursor(&mut self) {
        if self.cursor_grabbed || !self.accepts_pointer_input() {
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
        if let Some((position, yaw, pitch)) = self.pending_spawn_view.take() {
            let (position, yaw, pitch) = camera_pose_from_spawn(position, yaw, pitch);
            camera.position = position;
            camera.yaw = yaw;
            camera.pitch = pitch;
        }
        self.controller.apply_movement(&mut camera, dt);
        renderer.update_camera(&camera);

        if self.config.server_address.is_some() {
            let camera_section = [
                (camera.position.x / 16.0).floor() as i32,
                (camera.position.y / 16.0).floor() as i32,
                (camera.position.z / 16.0).floor() as i32,
            ];
            let camera_position = [camera.position.x, camera.position.y, camera.position.z];
            let scene_center_changed = self.server_scene_center != Some(camera_section);
            let job_active = self.server_scene_job.is_some();
            let job_matches_center = self
                .server_scene_job
                .as_ref()
                .is_some_and(|(_, center)| *center == camera_section);
            let restart_for_center = job_active && !job_matches_center;
            let start_job = !job_active && (self.server_scene_dirty || scene_center_changed);
            if !self.received_chunks.is_empty()
                && (restart_for_center || start_job)
                && let Some(_visuals) = &self.block_visuals
            {
                self.server_scene_job = Some((
                    self.received_chunks
                        .start_scene_mesh(camera_position, SceneMeshLimits::default()),
                    camera_section,
                ));
                self.server_scene_dirty = false;
            }
            let mut completed_center = None;
            if let Some((job, job_center)) = self.server_scene_job.as_mut()
                && let Some(visuals) = &self.block_visuals
            {
                let done = self.received_chunks.step_scene_mesh(
                    visuals,
                    job,
                    SCENE_MESH_STEP_CANDIDATES,
                    SCENE_MESH_STEP_TIME_BUDGET,
                );
                if done {
                    completed_center = Some(*job_center);
                }
            }
            if let Some(center) = completed_center
                && let Some((job, _)) = self.server_scene_job.take()
            {
                let scene = job.into_result();
                let subchunk_count = scene.entries.len();
                let mesh_count = match renderer.upload_subchunk_meshes_placed(&scene.entries) {
                    Ok(count) => count,
                    Err(error) => {
                        self.fatal_error = Some(ClientError::Renderer(error));
                        event_loop.exit();
                        return;
                    }
                };
                println!(
                    "bol-client: server scene: {} subchunk(s), {} mesh bucket(s) (opaque={} cutout={} translucent={}) [{} mesh bytes, {}/{} candidate(s) processed/in window{}]",
                    subchunk_count,
                    mesh_count,
                    renderer.mesh_count_for_pass(MaterialPass::Opaque),
                    renderer.mesh_count_for_pass(MaterialPass::Cutout),
                    renderer.mesh_count_for_pass(MaterialPass::Translucent),
                    scene.mesh_bytes,
                    scene.processed_candidates,
                    scene.candidate_subchunks,
                    if scene.truncated {
                        ", budget truncated"
                    } else {
                        ""
                    },
                );
                self.mesh_count = mesh_count;
                self.subchunk_count = subchunk_count;
                self.server_scene_center = Some(center);
            }
        } else if let Some(streamer) = self.streamer.as_mut()
            && let Some(update) =
                update_demo_streamer(streamer, camera.position, self.game_assets.as_ref())
        {
            let scene = streamer.scene();
            let subchunk_count = scene.len();
            let mesh_count = match renderer.upload_subchunk_meshes_placed(scene) {
                Ok(count) => count,
                Err(error) => {
                    self.fatal_error = Some(ClientError::Renderer(error));
                    event_loop.exit();
                    return;
                }
            };
            println!(
                "bol-client: stream window -> chunk ({}, {}): {} subchunk(s), {} mesh bucket(s) \
                 (opaque={} cutout={} translucent={}; +{} loaded, -{} unloaded, generation {})",
                update.center.x,
                update.center.z,
                subchunk_count,
                mesh_count,
                renderer.mesh_count_for_pass(MaterialPass::Opaque),
                renderer.mesh_count_for_pass(MaterialPass::Cutout),
                renderer.mesh_count_for_pass(MaterialPass::Translucent),
                update.added,
                update.removed,
                update.generation,
            );
            self.mesh_count = mesh_count;
            self.subchunk_count = subchunk_count;
        }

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
            if self.accepts_pointer_input()
                && !self.cursor_grabbed
                && self.frames_rendered >= 3
                && !self.cursor_grab_warned
            {
                self.cursor_grab_warned = true;
                let reason = self.cursor_grab_error.as_deref().unwrap_or("unknown error");
                eprintln!("bol-client: cursor grab unavailable ({reason}); mouse look disabled");
            }
        }
        let run_seconds_elapsed =
            self.config
                .run_seconds
                .zip(self.started_at)
                .is_some_and(|(seconds, started)| {
                    started.elapsed() >= Duration::from_secs(u64::from(seconds))
                });
        if self
            .config
            .max_frames
            .is_some_and(|max| self.frames_rendered >= max)
            || run_seconds_elapsed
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
        let sky = SkySettings::new(SKY_CLEAR_COLOR, SKY_CLEAR_COLOR, SKY_FOG_START, SKY_FOG_END);
        renderer.set_sky_settings(sky);
        println!(
            "bol-client: sky: clear=({:.2}, {:.2}, {:.2}) fog={}..{} blocks",
            sky.clear_color.r, sky.clear_color.g, sky.clear_color.b, sky.fog_start, sky.fog_end,
        );

        let mut camera = *renderer.camera();
        camera.position = INITIAL_CAMERA_POSITION;
        camera.yaw = INITIAL_CAMERA_YAW;
        camera.pitch = INITIAL_CAMERA_PITCH;
        renderer.update_camera(&camera);

        if let Some(cache_dir) = &self.config.pack_cache_dir {
            match bol_assets::PackCache::new(cache_dir) {
                Ok(cache) => {
                    println!(
                        "bol-client: pack cache: {} (max {} entries, {} bytes/entry, {} bytes total)",
                        cache.root().display(),
                        cache.max_entries(),
                        cache.max_entry_bytes(),
                        cache.max_total_bytes(),
                    );
                    self.pack_cache = Some(cache);
                }
                Err(error) => {
                    self.fail(ClientError::Assets(error.to_string()));
                    event_loop.exit();
                    return;
                }
            }
        }

        if !self.config.pack_sources.is_empty() {
            let sources = self.config.pack_sources.clone();
            let mut layers = Vec::with_capacity(sources.len());
            for (index, source) in sources.iter().enumerate() {
                let label = format!("{}:{}", source.kind(), source.path().display());
                let layer = match source {
                    PackSource::Dir(path) => bol_assets::PackLayer::from_dir(label, path),
                    PackSource::Archive(path) => {
                        bol_assets::PackLayer::from_archive_file(label, path)
                    }
                };
                match layer {
                    Ok(layer) => {
                        println!(
                            "bol-client: pack layer {}: {} \"{}\" ({} file(s))",
                            index + 1,
                            source.kind(),
                            source.path().display(),
                            layer.entry_count()
                        );
                        if let Some(manifest) = layer.manifest() {
                            println!(
                                "bol-client: pack layer {} manifest: {}",
                                index + 1,
                                format_layer_manifest(manifest)
                            );
                        }
                        layers.push(layer);
                    }
                    Err(error) => {
                        self.fail(ClientError::Assets(error.to_string()));
                        event_loop.exit();
                        return;
                    }
                }
            }
            self.cli_pack_layers = layers;
        }

        let game_data_dir = if let Some(dir) = &self.config.game_dir {
            Some(dir.clone())
        } else if self.config.server_address.is_some() {
            bol_assets::discover_game_data_dir()
        } else {
            None
        };
        let mut dynamic_game_atlas = false;
        if let Some(dir) = game_data_dir {
            match bol_assets::GameTerrainAssets::load(&dir) {
                Ok(mut assets) => {
                    if !self.cli_pack_layers.is_empty() {
                        let layered =
                            match assets.with_higher_priority_layers(&self.cli_pack_layers) {
                                Ok(layered) => layered,
                                Err(error) => {
                                    self.fail(ClientError::Assets(error.to_string()));
                                    event_loop.exit();
                                    return;
                                }
                            };
                        println!(
                            "bol-client: game atlas layered from {}: {} layer(s), {} terrain alias(es), {} block mapping(s), {} atlas tile(s) {}x{} ({} fallback(s))",
                            format_pack_origin(&self.cli_pack_layers, &[]),
                            layered.stack.len(),
                            layered.terrain.entries.len(),
                            layered.blocks.blocks.len(),
                            layered.atlas.tile_count,
                            layered.atlas.width,
                            layered.atlas.height,
                            layered.atlas.missing_tile_fallbacks(),
                        );
                        assets = layered;
                    }
                    if let Err(error) = renderer.upload_terrain_atlas(
                        assets.atlas.width,
                        assets.atlas.height,
                        &assets.atlas.rgba,
                    ) {
                        self.fail(ClientError::Renderer(error));
                        event_loop.exit();
                        return;
                    }
                    println!(
                        "bol-client: game assets: {} layer(s), {} terrain alias(es), {} block mapping(s), {} atlas tile(s) {}x{} ({} fallback(s)) from {}",
                        assets.stack.len(),
                        assets.terrain.entries.len(),
                        assets.blocks.blocks.len(),
                        assets.atlas.tile_count,
                        assets.atlas.width,
                        assets.atlas.height,
                        assets.atlas.missing_tile_fallbacks(),
                        dir.display()
                    );
                    self.base_game_assets = Some(assets.clone());
                    self.game_assets = Some(assets);
                    self.game_assets_layered = false;
                    dynamic_game_atlas = true;
                }
                Err(error) => {
                    if self.config.game_dir.is_some() {
                        self.fail(ClientError::Assets(error.to_string()));
                        event_loop.exit();
                        return;
                    }
                    eprintln!(
                        "bol-client: game assets auto-detect failed at {}: {error}; using fallback atlas",
                        dir.display()
                    );
                }
            }
        }

        if !dynamic_game_atlas && !self.cli_pack_layers.is_empty() {
            let stack = bol_assets::PackStack::new(self.cli_pack_layers.clone());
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
            let sources = &self.config.pack_sources;
            let origin = if sources.len() == 1 {
                format!("\"{}\"", sources[0].path().display())
            } else {
                format!(
                    "{} layer(s) (highest priority \"{}\")",
                    sources.len(),
                    sources[0].path().display()
                )
            };
            println!(
                "bol-client: pack atlas from {origin}: {} tile(s) from pack, {} fallback tile(s)",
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

        let mut streamer = ChunkStreamer::new(DEFAULT_STREAM_RADIUS);
        let initial_stream =
            update_demo_streamer(&mut streamer, camera.position, self.game_assets.as_ref())
                .expect("first stream update always establishes the center chunk");
        let scene = streamer.scene();
        let subchunk_count = scene.len();
        debug_assert_eq!(initial_stream.loaded, subchunk_count);
        let mesh_count = match renderer.upload_subchunk_meshes_placed(scene) {
            Ok(count) => count,
            Err(error) => {
                self.fail(ClientError::Renderer(error));
                event_loop.exit();
                return;
            }
        };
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
        self.streamer = Some(streamer);
        self.mesh_count = mesh_count;
        self.subchunk_count = subchunk_count;
        self.adapter_name = Some(adapter_name);
        self.adapter_summary = Some(adapter_summary);
        self.started_at = Some(Instant::now());
        self.last_frame = Instant::now();
        self.start_server(event_loop);
        if self.fatal_error.is_some() {
            return;
        }
        window.request_redraw();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: ()) {
        self.process_server_messages(event_loop);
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

/// Converts a `StartGame` spawn pose (Bedrock degrees for yaw/pitch) to camera
/// eye position and radians.
fn camera_pose_from_spawn(
    position: [f32; 3],
    yaw_degrees: f32,
    pitch_degrees: f32,
) -> (Vec3, f32, f32) {
    (
        Vec3::new(position[0], position[1] + 1.62, position[2]),
        yaw_degrees.to_radians() + std::f32::consts::PI,
        -pitch_degrees.to_radians(),
    )
}

/// Updates the demo streamer, resolving demo blocks against the active atlas.
fn update_demo_streamer(
    streamer: &mut ChunkStreamer,
    position: Vec3,
    assets: Option<&bol_assets::GameTerrainAssets>,
) -> Option<StreamUpdate> {
    match assets {
        Some(assets) => streamer.update_with_resolver(
            position,
            |_| Some(demo_scene::build_demo_storage()),
            |entry| demo_scene::resolve_block_with_assets(entry, Some(assets)),
        ),
        None => streamer.update(position, |_| Some(demo_scene::build_demo_storage())),
    }
}

/// Formats the layered pack origin for dynamic-atlas diagnostics.
fn format_pack_origin(
    cli_layers: &[bol_assets::PackLayer],
    server_layers: &[bol_assets::PackLayer],
) -> String {
    if cli_layers.is_empty() {
        format!(
            "{} server pack(s) (highest priority \"{}\")",
            server_layers.len(),
            server_layers[0].name
        )
    } else if server_layers.is_empty() {
        format!(
            "{} user layer(s) (highest priority \"{}\")",
            cli_layers.len(),
            cli_layers[0].name
        )
    } else {
        format!(
            "{} user layer(s) (highest priority \"{}\") + {} server pack(s) (highest priority \"{}\")",
            cli_layers.len(),
            cli_layers[0].name,
            server_layers.len(),
            server_layers[0].name
        )
    }
}

/// Returns a human-readable skip reason when a downloaded server pack cannot
/// participate in the terrain `PackStack`/atlas.
fn server_pack_skip_reason(pack: &DownloadedResourcePack) -> Option<String> {
    if !pack.content_key.is_empty() {
        return Some(
            "encrypted pack (content_key set); decryption is not implemented yet".to_owned(),
        );
    }
    if pack.pack_type != RESOURCE_PACK_TYPE_RESOURCES {
        return Some(format!(
            "unsupported pack_type {} (only resources type {RESOURCE_PACK_TYPE_RESOURCES} is used for terrain)",
            pack.pack_type
        ));
    }
    None
}

/// Formats parsed `manifest.json` metadata for the per-layer client log.
fn format_layer_manifest(manifest: &bol_assets::PackManifest) -> String {
    let header = &manifest.header;
    format!(
        "\"{}\" version={}.{}.{} (format_version={}, uuid={}, resources={})",
        header.name,
        header.version[0],
        header.version[1],
        header.version[2],
        manifest.format_version,
        header.uuid,
        manifest.is_resource_pack(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_view_converts_bedrock_degrees_to_radians() {
        let (position, yaw, pitch) = camera_pose_from_spawn([1.0, 64.0, -2.0], 90.0, -30.0);
        assert_eq!(position, Vec3::new(1.0, 65.62, -2.0));
        assert!((yaw - (std::f32::consts::FRAC_PI_2 + std::f32::consts::PI)).abs() < 1e-6);
        assert!((pitch - 30.0_f32.to_radians()).abs() < 1e-6);
        let (_, yaw, pitch) = camera_pose_from_spawn([0.0; 3], 0.0, 0.0);
        assert!((yaw - std::f32::consts::PI).abs() < 1e-6);
        assert_eq!(pitch, 0.0);
    }

    #[test]
    fn parse_args_defaults_to_unbounded_run() {
        let config = AppConfig::parse_args(Vec::<&str>::new()).expect("empty args are valid");
        assert_eq!(config, AppConfig::default());
        assert_eq!(config.max_frames, None);
    }

    #[test]
    fn parse_args_accepts_frames_limit_and_pack_dir() {
        let config = AppConfig::parse_args(["--frames", "3"]).expect("valid --frames");
        assert_eq!(config.max_frames, Some(3));
        assert!(config.pack_sources.is_empty());

        let config = AppConfig::parse_args(["--pack-dir", "/tmp/my-pack", "--frames", "2"])
            .expect("valid --pack-dir");
        assert_eq!(config.max_frames, Some(2));
        assert_eq!(
            config.pack_sources,
            vec![PackSource::Dir(PathBuf::from("/tmp/my-pack"))]
        );
    }

    #[test]
    fn parse_args_preserves_repeated_pack_layer_order() {
        let config = AppConfig::parse_args([
            "--pack-dir",
            "/packs/override",
            "--pack-file",
            "/packs/base.mcpack",
            "--pack-dir",
            "/packs/base",
        ])
        .expect("mixed repeatable packs are valid");
        assert_eq!(
            config.pack_sources,
            vec![
                PackSource::Dir(PathBuf::from("/packs/override")),
                PackSource::Archive(PathBuf::from("/packs/base.mcpack")),
                PackSource::Dir(PathBuf::from("/packs/base")),
            ]
        );
        assert_eq!(config.pack_sources[0].kind(), "dir");
        assert_eq!(config.pack_sources[1].kind(), "archive");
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

    #[test]
    fn formats_manifest_metadata_for_layer_log() {
        let manifest = bol_assets::PackManifest::parse_json(
            r#"{
                "format_version": 2,
                "header": {
                    "name": "BOL Log Test",
                    "uuid": "11111111-1111-1111-1111-111111111111",
                    "version": [1, 2, 3]
                },
                "modules": [{
                    "type": "resources",
                    "uuid": "22222222-2222-2222-2222-222222222222",
                    "version": [1, 2, 3]
                }]
            }"#,
        )
        .expect("valid resource manifest");
        assert_eq!(
            format_layer_manifest(&manifest),
            "\"BOL Log Test\" version=1.2.3 (format_version=2, uuid=11111111-1111-1111-1111-111111111111, resources=true)"
        );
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

    #[test]
    fn parse_args_accepts_server_username_and_run_seconds() {
        let config =
            AppConfig::parse_args(["--server", "127.0.0.1:19132"]).expect("valid --server");
        assert_eq!(config.server_address.as_deref(), Some("127.0.0.1:19132"));
        assert_eq!(config.username, DEFAULT_OFFLINE_USERNAME);
        assert_eq!(config.run_seconds, None);

        let config = AppConfig::parse_args([
            "--username",
            "BolSmoke",
            "--server",
            "[::1]:19133",
            "--run-seconds",
            "2",
        ])
        .expect("valid server options in any order");
        assert_eq!(config.server_address.as_deref(), Some("[::1]:19133"));
        assert_eq!(config.username, "BolSmoke");
        assert_eq!(config.run_seconds, Some(2));
    }

    #[test]
    fn parse_args_online_requires_server_and_forbids_username() {
        let config = AppConfig::parse_args(["--online", "--server", "127.0.0.1:19132"])
            .expect("--online with --server is valid");
        assert!(config.online);
        assert_eq!(config.server_address.as_deref(), Some("127.0.0.1:19132"));
        assert_eq!(config.username, DEFAULT_OFFLINE_USERNAME);

        let offline = AppConfig::parse_args(["--server", "127.0.0.1:19132"])
            .expect("--server without --online remains explicit offline mode");
        assert!(!offline.online);

        let missing_server =
            AppConfig::parse_args(["--online"]).expect_err("--online needs --server");
        assert!(missing_server.contains("--online requires --server"));

        for args in [
            vec![
                "--online",
                "--username",
                "Alice",
                "--server",
                "127.0.0.1:19132",
            ],
            vec![
                "--username",
                "Alice",
                "--online",
                "--server",
                "127.0.0.1:19132",
            ],
        ] {
            let conflict = AppConfig::parse_args(&args).expect_err("username + online must fail");
            assert!(
                conflict.contains("--username cannot be used with --online"),
                "unexpected error: {conflict}"
            );
        }
    }

    #[test]
    fn parse_args_rejects_bad_server_username_and_run_seconds() {
        for args in [
            vec!["--server"],
            vec!["--server", ""],
            vec!["--server", "   "],
            vec!["--server", "localhost"],
            vec!["--server", "localhost:0"],
            vec!["--server", "localhost:notaport"],
            vec!["--server", "localhost:70000"],
            vec!["--server", ":19132"],
            vec!["--server", "bad host:19132"],
            vec!["--username"],
            vec!["--username", ""],
            vec!["--username", "   "],
            vec!["--username", "Alice"],
            vec!["--run-seconds"],
            vec!["--run-seconds", "0"],
            vec!["--run-seconds", "abc"],
        ] {
            assert!(
                AppConfig::parse_args(&args).is_err(),
                "args {args:?} must be rejected"
            );
        }
    }
    #[test]
    fn parse_args_accepts_pack_cache_dir_and_rejects_empty() {
        let config = AppConfig::parse_args(["--pack-cache-dir", "/tmp/bol-pack-cache"])
            .expect("valid --pack-cache-dir");
        assert_eq!(
            config.pack_cache_dir,
            Some(PathBuf::from("/tmp/bol-pack-cache"))
        );
        let error = AppConfig::parse_args(["--pack-cache-dir", ""])
            .expect_err("empty cache dir must be rejected");
        assert!(error.contains("--pack-cache-dir requires a non-empty path"));
    }

    #[test]
    fn server_pack_skip_reason_flags_encrypted_and_non_resource_packs() {
        let base = DownloadedResourcePack {
            pack_id: "pack-a".to_string(),
            version: "1.0.0".to_string(),
            content_key: String::new(),
            pack_type: RESOURCE_PACK_TYPE_RESOURCES,
            data: vec![1, 2, 3],
        };
        assert!(server_pack_skip_reason(&base).is_none());
        let mut encrypted = base.clone();
        encrypted.content_key = "c2VjcmV0".to_string();
        assert!(
            server_pack_skip_reason(&encrypted)
                .expect("encrypted skipped")
                .contains("encrypted pack")
        );
        let mut behavior = base;
        behavior.pack_type = 4;
        assert!(
            server_pack_skip_reason(&behavior)
                .expect("non-resource skipped")
                .contains("unsupported pack_type 4")
        );
    }

    #[test]
    fn parse_args_accepts_game_dir_and_rejects_missing_or_empty_path() {
        let config =
            AppConfig::parse_args(["--game-dir", "/tmp/bedrock-data"]).expect("valid --game-dir");
        assert_eq!(config.game_dir, Some(PathBuf::from("/tmp/bedrock-data")));
        let err = AppConfig::parse_args(["--game-dir", ""]).unwrap_err();
        assert!(err.contains("--game-dir requires a non-empty path"));
        let err = AppConfig::parse_args(["--game-dir"]).unwrap_err();
        assert!(err.contains("--game-dir requires a directory"));
    }
}
