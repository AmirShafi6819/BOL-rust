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
use bol_physics::{PlayerController, PlayerState, StepInput};
use bol_protocol::{
    InputFlags65, InventoryTransaction, InventoryTransactionData, ItemStack, ItemStackWrapper,
    MovePlayer, MovePlayerMode, PlayerAction, PlayerAuthInput, UBlockPos, input_flag,
    item_use_action, player_action, predicted_result, trigger_type,
};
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
use winit::event::{
    DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowAttributes, WindowId};

use crate::block_registry::BlockVisuals;
use crate::camera_controller::CameraController;
use crate::demo_scene;
use crate::gameplay::{
    BlockBreakReconciliation, ChatInput, GameplayState, WINDOW_ID_INVENTORY, parse_chat_input,
};
use crate::server_connection::{ServerMessage, ServerWorker, format_server_message};
use crate::server_scene::{SceneMeshJob, SceneMeshLimits, ServerChunkStore, ServerWorldView};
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
/// Offset between the feet position used by local physics and the eye-level
/// position Bedrock puts on the wire for players (`StartGame`, `MovePlayer`,
/// `CorrectPlayerMovePrediction`, `PlayerAuthInput`). It does not change with
/// the pose.
const NETWORK_POSITION_OFFSET: f32 = 1.62;
/// Bedrock server simulation tick rate (`20` TPS).
const SIMULATION_TICKS_PER_SECOND: f32 = 20.0;
/// Maximum player simulation ticks advanced in one rendered frame.
const MAX_TICKS_PER_FRAME: u32 = 4;
/// Maximum block interaction reach distance, in blocks.
const REACH_DISTANCE: f32 = 6.0;
/// Maximum characters accepted by the chat bar.
const MAX_CHAT_INPUT_CHARS: usize = 256;
/// `PlayerAuthInput` input mode for mouse/keyboard (`InputModeMouse`).
const INPUT_MODE_MOUSE: u32 = 1;
/// `PlayerAuthInput` play mode for normal gameplay (`PlayModeNormal`).
const PLAY_MODE_NORMAL: u32 = 0;
/// `PlayerAuthInput` interaction model for desktop keyboard/mouse
/// (`InteractionModelClassic`).
const INTERACTION_MODEL_CLASSIC: u32 = 2;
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
    Controls: WASD/arrows move, Space/Shift jump/sneak, mouse looks, T or Enter opens \
    chat/commands, 1-9 or wheel selects the hotbar slot, left mouse breaks, right mouse \
    or P places, Esc exits (or closes chat while typing).";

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
                        .ok_or_else(|| format!("--frames requires a frame count\n{USAGE}"))?;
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
                        format!("--run-seconds requires a number of seconds\n{USAGE}")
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
                        .ok_or_else(|| format!("--server requires host:port\n{USAGE}"))?;
                    let server = value.as_ref().trim();
                    validate_server_address(server)?;
                    config.server_address = Some(server.to_string());
                }
                "--online" => config.online = true,
                "--username" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| format!("--username requires a name\n{USAGE}"))?;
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
                        .ok_or_else(|| format!("--width requires a pixel count\n{USAGE}"))?;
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
                        .ok_or_else(|| format!("--height requires a pixel count\n{USAGE}"))?;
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
                        .ok_or_else(|| format!("--pack-dir requires a directory\n{USAGE}"))?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-dir requires a non-empty path\n{USAGE}"));
                    }
                    config
                        .pack_sources
                        .push(PackSource::Dir(PathBuf::from(value.as_ref())));
                }
                "--pack-file" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| format!("--pack-file requires an archive path\n{USAGE}"))?;
                    if value.as_ref().is_empty() {
                        return Err(format!("--pack-file requires a non-empty path\n{USAGE}"));
                    }
                    config
                        .pack_sources
                        .push(PackSource::Archive(PathBuf::from(value.as_ref())));
                }
                "--pack-cache-dir" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| format!("--pack-cache-dir requires a directory\n{USAGE}"))?;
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
                        .ok_or_else(|| format!("--game-dir requires a directory\n{USAGE}"))?;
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
    gameplay: GameplayState,
    player: Option<PlayerController>,
    player_runtime_id: u64,
    /// Set after a teleport until it is acknowledged to the server.
    pending_teleport_ack: bool,
    /// Sprint state of the previous tick, for transition flags.
    was_sprinting: bool,
    session_playing: bool,
    server_tick: u64,
    tick_accumulator: f32,
    chat_open: bool,
    chat_input: String,
    chat_request_counter: u32,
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
            gameplay: GameplayState::default(),
            player: None,
            player_runtime_id: 0,
            pending_teleport_ack: false,
            was_sprinting: false,
            session_playing: false,
            server_tick: 0,
            tick_accumulator: 0.0,
            chat_open: false,
            chat_input: String::new(),
            chat_request_counter: 0,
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
        for message in messages {
            println!("{}", format_server_message(&message));
            match message {
                ServerMessage::Connecting { .. }
                | ServerMessage::OnlineConnecting { .. }
                | ServerMessage::AttemptFailed { .. }
                | ServerMessage::ReconnectScheduled { .. } => {
                    self.reset_connection_attempt("server reconnect");
                }
                ServerMessage::DownloadedPacks { packs, .. } => {
                    self.apply_downloaded_packs(&packs, event_loop);
                }
                ServerMessage::Chunks { chunks, .. } => {
                    self.apply_received_chunks(&chunks);
                }
                ServerMessage::Event {
                    event: ConnectionEvent::Game(event),
                    ..
                } => self.handle_game_event(event),
                ServerMessage::Event {
                    event: ConnectionEvent::Disconnected { .. },
                    ..
                } => {
                    self.reset_server_session("disconnected");
                    self.reset_server_packs();
                }
                _ => {}
            }
        }
    }

    /// Routes decoded gameplay events into the bounded server chunk store,
    /// player controller, HUD/inventory state, and logs (`M2`/`M3`/`M4`).
    fn handle_game_event(&mut self, event: GameSessionEvent) {
        match event {
            GameSessionEvent::StartGame(start_game) => self.apply_start_game(&start_game),
            GameSessionEvent::UpdateBlock(packet) => {
                match self.received_chunks.apply_update_block(&packet) {
                    Ok(true) => {
                        self.server_scene_dirty = true;
                        let actionbar = if packet.layer == 0 {
                            let is_air = self.block_visuals.as_ref().is_some_and(|visuals| {
                                ServerWorldView::new(&self.received_chunks, visuals).is_air(
                                    packet.position.x,
                                    packet.position.y,
                                    packet.position.z,
                                )
                            });
                            match self.gameplay.block_break.reconcile(
                                packet.position,
                                packet.new_block_runtime_id,
                                is_air,
                            ) {
                                BlockBreakReconciliation::Broken => "Broke block".to_owned(),
                                BlockBreakReconciliation::Changed => format!(
                                    "Block changed at {}, {}, {}",
                                    packet.position.x, packet.position.y, packet.position.z
                                ),
                                BlockBreakReconciliation::Unchanged
                                | BlockBreakReconciliation::Unrelated => format!(
                                    "Block updated at {}, {}, {}",
                                    packet.position.x, packet.position.y, packet.position.z
                                ),
                            }
                        } else {
                            format!(
                                "Block layer {} updated at {}, {}, {}",
                                packet.layer,
                                packet.position.x,
                                packet.position.y,
                                packet.position.z
                            )
                        };
                        self.gameplay.title.actionbar = Some(actionbar);
                    }
                    Ok(false) => {}
                    Err(error) => eprintln!("bol-client: update block rejected: {error}"),
                }
            }
            GameSessionEvent::SetTime(time) => {
                println!("bol-client: world time {time}");
            }
            GameSessionEvent::CorrectPlayerMovePrediction(prediction) => {
                if let Some(player) = self.player.as_mut() {
                    let applied = player.apply_server_correction(
                        feet_from_network(prediction.position),
                        prediction.delta,
                        prediction.on_ground,
                    );
                    println!(
                        "bol-client: server correction tick={} applied={} pos=({:.2}, {:.2}, {:.2})",
                        prediction.tick,
                        applied,
                        prediction.position[0],
                        prediction.position[1],
                        prediction.position[2]
                    );
                }
            }
            GameSessionEvent::MovePlayer(movement) => self.apply_move_player(&movement),
            GameSessionEvent::Text(packet) => {
                self.gameplay.on_text(&packet);
                if let Some(line) = self.gameplay.chat.lines().last() {
                    if line.is_command || line.source.is_empty() {
                        println!("bol-client: chat: {}", line.message);
                    } else {
                        println!("bol-client: chat: {} {}", line.source, line.message);
                    }
                }
            }
            GameSessionEvent::CommandOutput(packet) => {
                self.gameplay.on_command_output(&packet);
                if let Some(line) = self.gameplay.chat.lines().last() {
                    println!("bol-client: command: {}", line.message);
                }
            }
            GameSessionEvent::SetTitle(packet) => {
                self.gameplay.on_set_title(&packet);
                if let Some(actionbar) = self.gameplay.title.actionbar.as_deref() {
                    println!("bol-client: actionbar: {actionbar}");
                } else if let Some(title) = self.gameplay.title.title.as_deref() {
                    println!("bol-client: title: {title}");
                }
            }
            GameSessionEvent::ToastRequest(packet) => {
                println!("bol-client: toast: {}: {}", packet.title, packet.message);
                self.gameplay.on_toast(&packet);
            }
            GameSessionEvent::ContainerOpen(packet) => {
                self.gameplay.on_container_open(&packet);
                println!(
                    "bol-client: container opened window={} type={}",
                    packet.window_id, packet.container_type
                );
            }
            GameSessionEvent::ContainerClose(packet) => {
                self.gameplay.on_container_close(&packet);
                println!("bol-client: container closed window={}", packet.window_id);
            }
            GameSessionEvent::InventoryContent(packet) => {
                if let Err(error) = self.gameplay.on_inventory_content(&packet) {
                    eprintln!("bol-client: inventory content rejected: {error}");
                }
            }
            GameSessionEvent::InventorySlot(packet) => {
                if let Err(error) = self.gameplay.on_inventory_slot(&packet) {
                    eprintln!("bol-client: inventory slot rejected: {error}");
                }
            }
            GameSessionEvent::ContainerSetData(packet) => {
                if let Err(error) = self.gameplay.on_container_set_data(&packet) {
                    eprintln!("bol-client: container data rejected: {error}");
                }
            }
            GameSessionEvent::CraftingData(packet) => {
                self.gameplay.on_crafting_data(&packet);
                println!(
                    "bol-client: crafting data -> {} recipe(s), clean={}",
                    packet.recipes_with_type_ids.len(),
                    packet.clean_recipes
                );
            }
            GameSessionEvent::ItemStackResponse(packet) => {
                let outcomes = self.gameplay.on_stack_response(&packet);
                for (request_id, accepted) in outcomes {
                    println!(
                        "bol-client: stack request {request_id} -> {}",
                        if accepted { "accepted" } else { "rejected" }
                    );
                }
            }
            GameSessionEvent::ModalFormRequest(packet) => {
                let kind = self.gameplay.on_form_request(&packet);
                println!("bol-client: form {} received: {kind:?}", packet.form_id);
            }
            GameSessionEvent::PlayerSpawn => {
                self.session_playing = true;
                println!("bol-client: player spawned; gameplay input enabled");
            }
            _ => {}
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
            || self.player.is_some()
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
            || self.player.is_some()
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
        self.gameplay = GameplayState::default();
        self.player = None;
        self.player_runtime_id = 0;
        self.session_playing = false;
        self.server_tick = 0;
        self.tick_accumulator = 0.0;
        self.chat_open = false;
        self.chat_input.clear();
        self.chat_request_counter = 0;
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
        let feet = feet_from_network(start_game.player_position);
        self.pending_spawn_view = Some((feet, start_game.yaw, start_game.pitch));
        let mut controller = PlayerController::new(PlayerState::default());
        controller.reset_to_spawn(feet, start_game.yaw, start_game.pitch);
        self.player = Some(controller);
        self.player_runtime_id = start_game.entity_runtime_id;
        println!(
            "bol-client: start game \"{}\" palette={} block states, spawn=({:.1}, {:.1}, {:.1}), runtime_id={}",
            start_game.world_name,
            start_game.block_palette.len(),
            start_game.player_position[0],
            start_game.player_position[1],
            start_game.player_position[2],
            start_game.entity_runtime_id,
        );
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
    /// deterministic camera with gameplay mouse input ignored; interactive
    /// runs grab the cursor for mouse look, breaking, and placing blocks.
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
        if self.chat_open {
            if !pressed {
                return;
            }
            match code {
                KeyCode::Escape => self.close_chat(),
                KeyCode::Enter | KeyCode::NumpadEnter => self.submit_chat(),
                KeyCode::Backspace => {
                    self.chat_input.pop();
                }
                _ => {
                    if let Some(text) = event.text.as_deref() {
                        for ch in text.chars() {
                            if !ch.is_control()
                                && self.chat_input.chars().count() < MAX_CHAT_INPUT_CHARS
                            {
                                self.chat_input.push(ch);
                            }
                        }
                    }
                }
            }
            return;
        }
        if code == KeyCode::Escape {
            if pressed && !event.repeat {
                event_loop.exit();
            }
            return;
        }
        if pressed && !event.repeat {
            match code {
                KeyCode::KeyT | KeyCode::Enter | KeyCode::NumpadEnter => {
                    if self.session_playing {
                        self.open_chat();
                    }
                    return;
                }
                KeyCode::KeyP => {
                    self.send_place_block();
                    return;
                }
                KeyCode::Digit1
                | KeyCode::Digit2
                | KeyCode::Digit3
                | KeyCode::Digit4
                | KeyCode::Digit5
                | KeyCode::Digit6
                | KeyCode::Digit7
                | KeyCode::Digit8
                | KeyCode::Digit9 => {
                    let slot = match code {
                        KeyCode::Digit1 => 0,
                        KeyCode::Digit2 => 1,
                        KeyCode::Digit3 => 2,
                        KeyCode::Digit4 => 3,
                        KeyCode::Digit5 => 4,
                        KeyCode::Digit6 => 5,
                        KeyCode::Digit7 => 6,
                        KeyCode::Digit8 => 7,
                        _ => 8,
                    };
                    self.gameplay.set_inventory_hotbar_slot(slot);
                    return;
                }
                _ => {}
            }
        }
        if self.renderer.is_some() {
            self.controller.set_key(code, pressed);
        }
    }

    fn open_chat(&mut self) {
        self.chat_open = true;
        self.chat_input.clear();
        self.controller.clear_keys();
    }

    fn close_chat(&mut self) {
        self.chat_open = false;
        self.chat_input.clear();
    }

    fn submit_chat(&mut self) {
        let input = std::mem::take(&mut self.chat_input);
        self.chat_open = false;
        if input.trim().is_empty() {
            return;
        }
        if !self.session_playing {
            eprintln!("bol-client: chat input ignored before player spawn");
            return;
        }
        self.chat_request_counter = self.chat_request_counter.wrapping_add(1);
        let request_id = format!("bol-{}", self.chat_request_counter);
        let origin_uuid = command_origin_uuid(&self.config.username, self.chat_request_counter);
        match parse_chat_input(&self.config.username, &input, origin_uuid, &request_id) {
            Ok(ChatInput::Chat(packet)) => match packet.encode() {
                Ok(bytes) => {
                    let _ = self.send_packets(vec![bytes], "chat message");
                }
                Err(error) => eprintln!("bol-client: chat encode failed: {error}"),
            },
            Ok(ChatInput::Command(packet)) => match packet.encode() {
                Ok(bytes) => {
                    let _ = self.send_packets(vec![bytes], "command request");
                }
                Err(error) => eprintln!("bol-client: command encode failed: {error}"),
            },
            Err(error) => eprintln!("bol-client: chat input rejected: {error}"),
        }
    }

    fn handle_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        if !self.accepts_pointer_input()
            || !self.focused
            || self.chat_open
            || !self.session_playing
            || self.player.is_none()
            || self.server_worker.is_none()
        {
            return;
        }
        match (state, button) {
            (ElementState::Pressed, MouseButton::Left) => self.send_break_block(),
            (ElementState::Released, MouseButton::Left) => self.stop_break_block(),
            (ElementState::Pressed, MouseButton::Right) => self.send_place_block(),
            _ => {}
        }
    }

    fn handle_mouse_wheel(&mut self, delta: MouseScrollDelta) {
        if self.chat_open {
            return;
        }
        let steps = match delta {
            MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
            MouseScrollDelta::PixelDelta(position) => (position.y / 40.0).round() as i32,
        };
        if steps == 0 {
            return;
        }
        let current = self.gameplay.inventory_hotbar_slot();
        self.gameplay
            .set_inventory_hotbar_slot(cycle_hotbar_slot(current, steps));
    }

    fn send_packets(&self, packets: Vec<Vec<u8>>, what: &str) -> bool {
        let Some(worker) = &self.server_worker else {
            eprintln!("bol-client: cannot send {what}: no server connection");
            return false;
        };
        if !worker.send_packets(packets) {
            eprintln!("bol-client: failed to queue {what}");
            return false;
        }
        true
    }

    /// Applies an authoritative `MovePlayer` for the local player and, for
    /// teleports, arms the acknowledgement sent with the next input tick.
    /// Without it a server keeps discarding movement after a teleport.
    fn apply_move_player(&mut self, movement: &MovePlayer) {
        if movement.entity_runtime_id != self.player_runtime_id
            || movement.mode == MovePlayerMode::Rotation
        {
            return;
        }
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let feet = feet_from_network(movement.position);
        if !player.apply_server_correction(feet, [0.0; 3], movement.on_ground) {
            eprintln!("bol-client: ignoring out-of-range MovePlayer position");
            return;
        }
        self.pending_spawn_view = Some((feet, movement.yaw, movement.pitch));
        if matches!(
            movement.mode,
            MovePlayerMode::Teleport | MovePlayerMode::Reset
        ) {
            self.pending_teleport_ack = true;
        }
    }

    fn raycast_target(&self) -> Option<(UBlockPos, i32, u32)> {
        let player = self.player.as_ref()?;
        let visuals = self.block_visuals.as_ref()?;
        let camera = self.renderer.as_ref().map(|renderer| *renderer.camera())?;
        let state = player.state();
        let origin = [
            state.pos.x,
            state.pos.y + state.pose.eye_height(),
            state.pos.z,
        ];
        let (yaw_deg, pitch_deg) = bedrock_look_from_camera(camera.yaw, camera.pitch);
        ServerWorldView::new(&self.received_chunks, visuals).raycast_block(
            origin,
            yaw_deg,
            pitch_deg,
            REACH_DISTANCE,
        )
    }

    fn block_name_at(&self, position: UBlockPos) -> Option<String> {
        let entry = self
            .received_chunks
            .block_entry(position.x, position.y, position.z)?;
        self.block_visuals
            .as_ref()?
            .block_name(entry)
            .map(str::to_owned)
    }

    fn send_place_block(&mut self) {
        if !self.session_playing || self.player.is_none() || self.server_worker.is_none() {
            return;
        }
        let Some((hit, face, runtime_id)) = self.raycast_target() else {
            self.gameplay.title.actionbar = Some("No block in range".to_owned());
            return;
        };
        let Some(state) = self.player.as_ref().map(PlayerController::state) else {
            return;
        };
        let place_at = adjacent_position(hit, face);
        let hotbar_slot = self.gameplay.inventory_hotbar_slot();
        let item = self
            .gameplay
            .inventory
            .slot(WINDOW_ID_INVENTORY, usize::from(hotbar_slot))
            .cloned()
            .unwrap_or_else(ItemStack::null);
        let packet = InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: Vec::new(),
            actions: Vec::new(),
            transaction_data: InventoryTransactionData::UseItem {
                action_type: item_use_action::CLICK_BLOCK,
                trigger_type: trigger_type::PLAYER_INPUT,
                block_position: hit,
                block_face: face,
                hotbar_slot: i32::from(hotbar_slot),
                item_in_hand: ItemStackWrapper::new(0, item),
                player_position: network_from_feet([state.pos.x, state.pos.y, state.pos.z]),
                clicked_position: [0.5, 0.5, 0.5],
                block_runtime_id: runtime_id,
                client_prediction: predicted_result::SUCCESS,
            },
        };
        let bytes = match packet.encode() {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("bol-client: place block encode failed: {error}");
                self.gameplay.title.actionbar = Some("Place failed".to_owned());
                return;
            }
        };
        if self.send_packets(vec![bytes], "place block") {
            self.gameplay.title.actionbar = Some(format!(
                "Placing at {}, {}, {}",
                place_at.x, place_at.y, place_at.z
            ));
        } else {
            self.gameplay.title.actionbar = Some("Place failed".to_owned());
        }
    }

    fn send_player_action(&self, action_type: i32, position: UBlockPos, face: i32) {
        let action = PlayerAction {
            entity_runtime_id: self.player_runtime_id,
            action_type,
            block_position: position,
            result_position: position,
            block_face: face,
        };
        let _ = self.send_packets(vec![action.encode()], "player action");
    }

    fn send_break_block(&mut self) {
        if !self.session_playing || self.player.is_none() || self.server_worker.is_none() {
            return;
        }
        let Some((hit, face, runtime_id)) = self.raycast_target() else {
            self.gameplay.title.actionbar = Some("No block in range".to_owned());
            return;
        };
        let name = self
            .block_name_at(hit)
            .unwrap_or_else(|| "block".to_owned());
        if let Some((previous, previous_face)) =
            self.gameplay.block_break.start(hit, face, runtime_id)
        {
            self.send_player_action(player_action::ABORT_BREAK, previous, previous_face);
        }
        self.send_player_action(player_action::START_BREAK, hit, face);
        self.send_player_action(player_action::PREDICT_DESTROY_BLOCK, hit, face);
        if let Some(air_id) = self
            .block_visuals
            .as_ref()
            .and_then(BlockVisuals::air_runtime_id)
        {
            match self
                .received_chunks
                .set_block(hit.x, hit.y, hit.z, 0, air_id)
            {
                Ok(true) => self.server_scene_dirty = true,
                Ok(false) => {}
                Err(error) => eprintln!("bol-client: break prediction rejected: {error}"),
            }
        }
        self.gameplay.title.actionbar = Some(format!("Breaking {name} (id {runtime_id})"));
    }

    fn stop_break_block(&mut self) {
        let Some((position, face)) = self.gameplay.block_break.stop() else {
            return;
        };
        if self.server_worker.is_some() {
            self.send_player_action(player_action::STOP_BREAK, position, face);
        }
        self.gameplay.title.actionbar = Some("Stopped breaking".to_owned());
    }

    fn advance_player_ticks(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.tick_accumulator += dt * SIMULATION_TICKS_PER_SECOND;
        let mut ticks = self.tick_accumulator.floor().max(0.0) as u32;
        if ticks > MAX_TICKS_PER_FRAME {
            ticks = MAX_TICKS_PER_FRAME;
            self.tick_accumulator = 0.0;
        } else {
            self.tick_accumulator -= ticks as f32;
        }
        if ticks == 0 {
            return;
        }
        let Some(camera) = self.renderer.as_ref().map(|renderer| *renderer.camera()) else {
            return;
        };
        let (yaw_deg, pitch_deg) = bedrock_look_from_camera(camera.yaw, camera.pitch);
        if let Some(player) = self.player.as_mut() {
            player.set_pitch_deg(pitch_deg);
        }
        let (strafe, forward, jump, sneak) = self.controller.movement_axes();
        let input = StepInput {
            strafe,
            forward,
            jump,
            sneak,
            yaw_deg,
            sprint: self.controller.sprint_held() && forward > 0.0 && !sneak,
            ..StepInput::default()
        };
        let mut outgoing = Vec::with_capacity(ticks as usize * 2);
        for _ in 0..ticks {
            let Some(visuals) = self.block_visuals.as_ref() else {
                break;
            };
            // Unloaded terrain has no collision; simulating there would make
            // the player fall through the world and fight server corrections.
            let Some(feet) = self.player.as_ref().map(|player| player.state().pos) else {
                break;
            };
            if !self
                .received_chunks
                .has_column_at(feet.x.floor() as i32, feet.z.floor() as i32)
            {
                break;
            }
            let view = ServerWorldView::new(&self.received_chunks, visuals);
            let started_jump;
            let (previous, state) = {
                let Some(player) = self.player.as_mut() else {
                    break;
                };
                let previous = player.state().pos;
                started_jump = input.jump && player.state().on_ground;
                player.step(input, &view);
                (previous, player.state())
            };
            self.server_tick = self.server_tick.wrapping_add(1);
            if let Some((position, face)) = self
                .gameplay
                .block_break
                .continue_if_due(self.server_tick as u32)
            {
                let action = PlayerAction {
                    entity_runtime_id: self.player_runtime_id,
                    action_type: player_action::CONTINUE_DESTROY_BLOCK,
                    block_position: position,
                    result_position: position,
                    block_face: face,
                };
                outgoing.push(action.encode());
            }
            let was_sprinting = std::mem::replace(&mut self.was_sprinting, input.sprint);
            let frame = AuthInputFrame {
                sprinting: input.sprint,
                was_sprinting,
                started_jump,
                yaw_deg,
                pitch_deg,
                position: network_from_feet([state.pos.x, state.pos.y, state.pos.z]),
                delta: [
                    state.pos.x - previous.x,
                    state.pos.y - previous.y,
                    state.pos.z - previous.z,
                ],
                strafe,
                forward,
                jump,
                sneak,
                horizontal_collision: state.horizontal_collision,
                vertical_collision: state.vertical_collision,
                handled_teleport: std::mem::take(&mut self.pending_teleport_ack),
                tick: self.server_tick,
            };
            match build_player_auth_input(&frame).encode() {
                Ok(bytes) => outgoing.push(bytes),
                Err(error) => eprintln!("bol-client: PlayerAuthInput encode failed: {error}"),
            }
        }
        if !outgoing.is_empty() {
            let _ = self.send_packets(outgoing, "player simulation");
        }
    }

    fn render_frame(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .min(Duration::from_secs_f32(MAX_FRAME_DELTA_SECONDS))
            .as_secs_f32();
        self.last_frame = now;

        if let Some((position, yaw, pitch)) = self.pending_spawn_view.take()
            && let Some(renderer) = self.renderer.as_mut()
        {
            let (position, yaw, pitch) = camera_pose_from_spawn(position, yaw, pitch);
            let mut camera = *renderer.camera();
            camera.position = position;
            camera.yaw = yaw;
            camera.pitch = pitch;
            renderer.update_camera(&camera);
        }
        if self.player.is_some() && self.session_playing && !self.received_chunks.is_empty() {
            self.advance_player_ticks(dt);
        }

        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let mut camera = *renderer.camera();
        if let Some(player) = self.player.as_ref() {
            let (_, pitch_deg) = bedrock_look_from_camera(camera.yaw, camera.pitch);
            let state = player.state();
            camera.position = Vec3::new(
                state.pos.x,
                state.pos.y + state.pose.eye_height(),
                state.pos.z,
            );
            if let Some(player) = self.player.as_mut() {
                player.set_pitch_deg(pitch_deg);
            }
        } else {
            self.controller.apply_movement(&mut camera, dt);
        }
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
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_button(state, button);
            }
            WindowEvent::MouseWheel { delta, .. } => self.handle_mouse_wheel(delta),
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if focused {
                    self.grab_cursor();
                } else {
                    self.release_cursor();
                    self.controller.clear_keys();
                    if self.gameplay.block_break.held {
                        self.stop_break_block();
                    }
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
        if !(self.focused && self.cursor_grabbed) || self.chat_open {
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

/// Converts a player position from the wire (eye level) to feet level.
fn feet_from_network(position: [f32; 3]) -> [f32; 3] {
    [
        position[0],
        position[1] - NETWORK_POSITION_OFFSET,
        position[2],
    ]
}

/// Converts a feet-level position to the eye-level position sent on the wire.
fn network_from_feet(position: [f32; 3]) -> [f32; 3] {
    [
        position[0],
        position[1] + NETWORK_POSITION_OFFSET,
        position[2],
    ]
}

/// One client simulation tick's data for an outgoing `PlayerAuthInput`.
struct AuthInputFrame {
    sprinting: bool,
    was_sprinting: bool,
    started_jump: bool,
    yaw_deg: f32,
    pitch_deg: f32,
    position: [f32; 3],
    delta: [f32; 3],
    strafe: f32,
    forward: f32,
    jump: bool,
    sneak: bool,
    horizontal_collision: bool,
    vertical_collision: bool,
    handled_teleport: bool,
    tick: u64,
}

/// Builds a `PlayerAuthInput` (`0x90`) packet from one simulated tick.
///
/// Bedrock angles are degrees with yaw `0` facing `+Z`, yaw `90` facing `-X`,
/// and positive pitch looking down. `MoveVector` is `[strafe, forward]` where
/// positive strafe is left; `CameraOrientation` is a unit forward vector.
fn build_player_auth_input(frame: &AuthInputFrame) -> PlayerAuthInput {
    let mut flags = InputFlags65::default();
    if frame.forward > 0.0 {
        flags.set(input_flag::UP);
    }
    if frame.forward < 0.0 {
        flags.set(input_flag::DOWN);
    }
    if frame.strafe > 0.0 {
        flags.set(input_flag::LEFT);
    }
    if frame.strafe < 0.0 {
        flags.set(input_flag::RIGHT);
    }
    if frame.jump {
        flags.set(input_flag::JUMPING);
    }
    if frame.sneak {
        flags.set(input_flag::SNEAKING);
    }
    if frame.horizontal_collision {
        flags.set(input_flag::HORIZONTAL_COLLISION);
    }
    if frame.vertical_collision {
        flags.set(input_flag::VERTICAL_COLLISION);
    }
    if frame.sprinting {
        flags.set(input_flag::SPRINTING);
    }
    // Servers such as PocketMine-MP act on the transitions, not the held state.
    if frame.sprinting && !frame.was_sprinting {
        flags.set(input_flag::START_SPRINTING);
    }
    if !frame.sprinting && frame.was_sprinting {
        flags.set(input_flag::STOP_SPRINTING);
    }
    if frame.started_jump {
        flags.set(input_flag::START_JUMPING);
    }
    if frame.handled_teleport {
        flags.set(input_flag::HANDLED_TELEPORT);
    }
    let yaw = frame.yaw_deg.to_radians();
    let pitch = frame.pitch_deg.to_radians();
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let (sin_pitch, cos_pitch) = pitch.sin_cos();
    PlayerAuthInput {
        pitch: frame.pitch_deg,
        yaw: frame.yaw_deg,
        position: frame.position,
        move_vector: [frame.strafe, frame.forward],
        head_yaw: frame.yaw_deg,
        input_data: flags,
        input_mode: INPUT_MODE_MOUSE,
        play_mode: PLAY_MODE_NORMAL,
        interaction_model: INTERACTION_MODEL_CLASSIC,
        interact_rotation: [frame.pitch_deg, frame.yaw_deg],
        tick: frame.tick,
        delta: frame.delta,
        analogue_move_vector: [frame.strafe, frame.forward],
        camera_orientation: [-sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch],
        raw_move_vector: [frame.strafe, frame.forward],
    }
}

/// Converts the render camera's yaw/pitch (radians; yaw `0` faces `-Z`,
/// positive pitch looks up) into Bedrock degrees (yaw `0` faces `+Z`, positive
/// pitch looks down).
fn bedrock_look_from_camera(yaw_radians: f32, pitch_radians: f32) -> (f32, f32) {
    let yaw_degrees = (yaw_radians.to_degrees() - 180.0).rem_euclid(360.0);
    let pitch_degrees = -pitch_radians.to_degrees();
    (yaw_degrees, pitch_degrees)
}

/// Returns the block position adjacent to `block` on `face`.
///
/// Face codes follow [`ServerWorldView::raycast_block`]: `0` down, `1` up,
/// `2` north (`-Z`), `3` south (`+Z`), `4` west (`-X`), `5` east (`+X`).
fn adjacent_position(block: UBlockPos, face: i32) -> UBlockPos {
    match face {
        0 => UBlockPos::new(block.x, block.y.saturating_sub(1), block.z),
        1 => UBlockPos::new(block.x, block.y.saturating_add(1), block.z),
        2 => UBlockPos::new(block.x, block.y, block.z.saturating_sub(1)),
        3 => UBlockPos::new(block.x, block.y, block.z.saturating_add(1)),
        4 => UBlockPos::new(block.x.saturating_sub(1), block.y, block.z),
        5 => UBlockPos::new(block.x.saturating_add(1), block.y, block.z),
        _ => block,
    }
}

/// Cycles the hotbar selection in `0..=8`; positive wheel steps move the
/// selection down (the common scroll convention), wrapping around.
fn cycle_hotbar_slot(current: u8, steps: i32) -> u8 {
    (i64::from(current) - i64::from(steps)).rem_euclid(9) as u8
}

/// Derives a stable per-username command-origin UUID for offline sessions.
///
/// The standard offline UUID (`Uuid::new_v3` over `OfflinePlayer:<name>`) is
/// MD5-based; this keeps the same deterministic property without adding a
/// dependency to the client crate. `CommandOrigin.uuid` identifies a command
/// invocation, so determinism (not matching a specific UUID v3 vector) is what
/// matters here.
fn command_origin_uuid(username: &str, request: u32) -> [u8; 16] {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut low = FNV_OFFSET;
    let mut high = FNV_OFFSET;
    for byte in b"OfflinePlayer:".iter().chain(username.as_bytes()) {
        low ^= u64::from(*byte);
        low = low.wrapping_mul(FNV_PRIME);
        high ^= u64::from(*byte);
        high = high.rotate_left(5).wrapping_mul(FNV_PRIME);
    }
    low ^= u64::from(request);
    high = high.wrapping_mul(FNV_PRIME) ^ low.rotate_left(17);
    let mut uuid = [0u8; 16];
    uuid[..8].copy_from_slice(&low.to_be_bytes());
    uuid[8..].copy_from_slice(&high.to_be_bytes());
    uuid[6] = (uuid[6] & 0x0F) | 0x40;
    uuid[8] = (uuid[8] & 0x3F) | 0x80;
    uuid
}

/// Converts a `StartGame` spawn pose (Bedrock degrees for yaw/pitch) to camera
/// eye position and radians.
fn camera_pose_from_spawn(
    position: [f32; 3],
    yaw_degrees: f32,
    pitch_degrees: f32,
) -> (Vec3, f32, f32) {
    (
        Vec3::new(
            position[0],
            position[1] + NETWORK_POSITION_OFFSET,
            position[2],
        ),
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
    if cli_layers.is_empty() && server_layers.is_empty() {
        return "0 pack layers".to_string();
    }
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
    fn bedrock_look_converts_render_camera_conventions() {
        let (yaw, pitch) = bedrock_look_from_camera(std::f32::consts::PI, 0.0);
        assert!(
            yaw.abs() < 1e-5,
            "render yaw PI looks -Z -> bedrock 0, got {yaw}"
        );
        assert!(pitch.abs() < 1e-5);
        let (yaw, _pitch) = bedrock_look_from_camera(0.0, 0.0);
        assert!(
            (yaw - 180.0).abs() < 1e-4,
            "render yaw 0 looks -Z -> bedrock 180, got {yaw}"
        );
        let (yaw, pitch) = bedrock_look_from_camera(std::f32::consts::FRAC_PI_2, 0.3);
        assert!(
            (yaw - 270.0).abs() < 1e-4,
            "render yaw +PI/2 looks +X -> bedrock 270, got {yaw}"
        );
        assert!(
            (pitch - (-0.3_f32.to_degrees())).abs() < 1e-4,
            "camera pitch up must become negative bedrock pitch, got {pitch}"
        );
    }

    #[test]
    fn adjacent_position_moves_along_raycast_face() {
        let origin = UBlockPos::new(10, 20, 30);
        assert_eq!(adjacent_position(origin, 0), UBlockPos::new(10, 19, 30));
        assert_eq!(adjacent_position(origin, 1), UBlockPos::new(10, 21, 30));
        assert_eq!(adjacent_position(origin, 2), UBlockPos::new(10, 20, 29));
        assert_eq!(adjacent_position(origin, 3), UBlockPos::new(10, 20, 31));
        assert_eq!(adjacent_position(origin, 4), UBlockPos::new(9, 20, 30));
        assert_eq!(adjacent_position(origin, 5), UBlockPos::new(11, 20, 30));
    }

    #[test]
    fn auth_input_uses_bedrock_degrees_and_unit_camera_orientation() {
        let frame = AuthInputFrame {
            sprinting: false,
            was_sprinting: true,
            started_jump: true,
            yaw_deg: 90.0,
            pitch_deg: 0.0,
            position: [1.0, 2.0, 3.0],
            delta: [0.1, 0.0, -0.1],
            strafe: 1.0,
            forward: -1.0,
            jump: true,
            sneak: true,
            horizontal_collision: true,
            vertical_collision: true,
            handled_teleport: true,
            tick: 7,
        };
        let packet = build_player_auth_input(&frame);
        assert_eq!(packet.pitch, 0.0);
        assert_eq!(packet.yaw, 90.0);
        assert_eq!(packet.head_yaw, 90.0);
        assert_eq!(packet.interact_rotation, [0.0, 90.0]);
        assert_eq!(packet.input_mode, 1);
        assert_eq!(packet.play_mode, 0);
        assert_eq!(packet.interaction_model, 2);
        assert_eq!(packet.position, [1.0, 2.0, 3.0]);
        assert_eq!(packet.move_vector, [1.0, -1.0]);
        assert!(packet.input_data.has(input_flag::LEFT));
        assert!(packet.input_data.has(input_flag::DOWN));
        assert!(packet.input_data.has(input_flag::JUMPING));
        assert!(packet.input_data.has(input_flag::SNEAKING));
        assert!(packet.input_data.has(input_flag::HORIZONTAL_COLLISION));
        assert!(packet.input_data.has(input_flag::VERTICAL_COLLISION));
        assert!(!packet.input_data.has(input_flag::UP));
        // Bedrock yaw 90 faces -X and pitch 0 looks horizontally.
        let orientation = packet.camera_orientation;
        assert!((orientation[0] + 1.0).abs() < 1e-5);
        assert!(orientation[1].abs() < 1e-5);
        assert!(orientation[2].abs() < 1e-5);
        let len = (orientation[0] * orientation[0]
            + orientation[1] * orientation[1]
            + orientation[2] * orientation[2])
            .sqrt();
        assert!((len - 1.0).abs() < 1e-5);
        let encoded = packet.encode().expect("pure auth input encodes");
        let decoded = PlayerAuthInput::decode(&encoded).expect("roundtrip");
        for flag in [input_flag::STOP_SPRINTING, input_flag::START_JUMPING] {
            assert_ne!(decoded.input_data.low & (1 << flag), 0, "flag {flag}");
        }
        assert_eq!(
            decoded.input_data.low & (1 << input_flag::START_SPRINTING),
            0
        );
        assert_ne!(
            decoded.input_data.low & (1 << input_flag::HANDLED_TELEPORT),
            0
        );
        assert_eq!(decoded, packet);
    }

    #[test]
    fn hotbar_cycle_wraps_across_nine_slots() {
        assert_eq!(cycle_hotbar_slot(0, 1), 8);
        assert_eq!(cycle_hotbar_slot(8, 1), 7);
        assert_eq!(cycle_hotbar_slot(0, -1), 1);
        assert_eq!(cycle_hotbar_slot(8, -1), 0);
        assert_eq!(cycle_hotbar_slot(4, 9), 4);
        assert_eq!(cycle_hotbar_slot(4, 0), 4);
        assert!(cycle_hotbar_slot(0, i32::MIN) < 9);
        assert!(cycle_hotbar_slot(0, i32::MAX) < 9);
    }

    #[test]
    fn command_origin_uuid_is_stable_and_well_formed() {
        let first = command_origin_uuid("BolPlayer", 1);
        assert_eq!(first, command_origin_uuid("BolPlayer", 1));
        assert_ne!(first, command_origin_uuid("BolPlayer", 2));
        assert_ne!(first, command_origin_uuid("OtherPlayer", 1));
        assert_eq!(first[6] & 0xF0, 0x40);
        assert_eq!(first[8] & 0xC0, 0x80);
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
    fn parse_args_missing_values_expand_usage_text() {
        for flag in [
            "--frames",
            "--run-seconds",
            "--server",
            "--username",
            "--width",
            "--height",
            "--pack-dir",
            "--pack-file",
            "--pack-cache-dir",
            "--game-dir",
        ] {
            let error = AppConfig::parse_args([flag]).expect_err(flag);
            assert!(error.contains(USAGE), "{flag}: {error}");
            assert!(!error.contains("{USAGE}"), "{flag}: {error}");
        }
    }

    #[test]
    fn format_pack_origin_handles_empty_layers() {
        assert_eq!(format_pack_origin(&[], &[]), "0 pack layers");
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

    #[test]
    fn network_positions_are_eye_level() {
        let feet = feet_from_network([4.0, 65.62, -2.0]);
        assert!((feet[1] - 64.0).abs() < 1e-4);
        assert!((network_from_feet(feet)[1] - 65.62).abs() < 1e-4);
    }
}
