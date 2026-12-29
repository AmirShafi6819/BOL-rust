//! Real-window multi-pack layering integration test (`IMPL-020`).
//!
//! Builds two synthetic clean-room resource packs (no bundled proprietary
//! assets): a base directory pack whose `stone` tile is blue, and an override
//! `.mcpack`-style ZIP archive whose `stone` tile is red. Composes a
//! `bol_assets::PackStack` (override first = highest priority), builds the
//! terrain atlas with `build_pack_atlas_from_stack`, uploads it, and proves
//! on a real window that the override pack's red tile renders. Flipping the
//! layer order (base first) must flip the on-screen color to blue, proving
//! per-frame atlas output follows stack priority. Lives in its own
//! integration-test binary because winit 0.30 allows only one `EventLoop`
//! per process.

use std::path::PathBuf;
use std::sync::Arc;

use bol_assets::pack_atlas::build_pack_atlas_from_stack;
use bol_assets::pack_stack::{PackLayer, PackStack};
use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::atlas::TILE_STONE;
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;
const BASE_BLUE: [u8; 4] = [0, 0, 220, 255];
const OVERRIDE_RED: [u8; 4] = [220, 0, 0, 255];

const TERRAIN_JSON: &str = concat!(
    r#"{"texture_name":"atlas.terrain","texture_data":{"#,
    r#""stone":{"textures":"textures/blocks/stone"}}}"#,
);

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

// --- synthetic PNG builder (clean-room, valid CRCs; mirrors pack_atlas.rs) ---

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// zlib stream in stored (uncompressed) mode — valid and dependency-free.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    assert!(
        data.len() <= 65_535,
        "test helper only emits one stored block"
    );
    let mut out = vec![0x78, 0x01];
    out.push(0x01); // final stored block
    let length = data.len() as u16;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&(!length).to_le_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    chunk
}

fn encode_solid_rgba_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((width * 4 + 1) * height) as usize);
    for _ in 0..height {
        raw.push(0);
        for _ in 0..width {
            raw.extend_from_slice(&color);
        }
    }
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&png_chunk(b"IDAT", &zlib_stored(&raw)));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    png
}

// --- synthetic STORE-only ZIP builder (valid CRCs) ---

/// Appends one local file header + STORE payload to `out`.
fn zip_chunk(entry: &mut Vec<u8>, name: &str, data: &[u8]) {
    let crc = crc32(data);
    entry.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    entry.extend_from_slice(&20u16.to_le_bytes()); // version needed
    entry.extend_from_slice(&0u16.to_le_bytes()); // flags
    entry.extend_from_slice(&0u16.to_le_bytes()); // method STORE
    entry.extend_from_slice(&0u16.to_le_bytes()); // mod time
    entry.extend_from_slice(&0u16.to_le_bytes()); // mod date
    entry.extend_from_slice(&crc.to_le_bytes());
    entry.extend_from_slice(&(data.len() as u32).to_le_bytes()); // compressed
    entry.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncompressed
    entry.extend_from_slice(&(name.len() as u16).to_le_bytes());
    entry.extend_from_slice(&0u16.to_le_bytes()); // extra len
    entry.extend_from_slice(name.as_bytes());
    entry.extend_from_slice(data);
}

fn build_store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let local_offset = out.len() as u32;
        zip_chunk(&mut out, name, data);
        let crc = crc32(data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

// --- pack + harness ---

/// Base directory pack: stone tile blue.
struct TempPack {
    root: PathBuf,
}

impl TempPack {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir()
            .join(format!("bol-render-layering-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("textures/blocks")).expect("create temp pack dirs");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, bytes).expect("write temp pack file");
    }
}

impl Drop for TempPack {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn quad(tile: u16) -> MeshBuffer {
    let coords = [(4u8, 4u8), (12, 4), (12, 12), (4, 12)];
    let vertices = coords
        .into_iter()
        .enumerate()
        .map(|(corner, (x, y))| {
            PackedChunkVertex::pack(
                x,
                y,
                8,
                Face::South,
                3,
                corner as u8,
                15,
                15,
                tile,
                0,
                [255, 255, 255],
            )
        })
        .collect();
    MeshBuffer {
        vertices,
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn solid_chunk(tile: u16) -> SubChunkMesh {
    SubChunkMesh {
        opaque: quad(tile),
        ..SubChunkMesh::default()
    }
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    let x = frame.width / 2;
    let y = frame.height / 2;
    let idx = ((y * frame.width + x) * 4) as usize;
    [
        frame.pixels[idx],
        frame.pixels[idx + 1],
        frame.pixels[idx + 2],
        frame.pixels[idx + 3],
    ]
}

fn is_override_red(px: [u8; 4]) -> bool {
    px[0] > 160 && px[1] < 60 && px[2] < 60
}

fn is_base_blue(px: [u8; 4]) -> bool {
    px[2] > 160 && px[0] < 60 && px[1] < 60
}

fn capture_center(renderer: &mut Renderer, what: &str) -> Result<[u8; 4], String> {
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("{what} capture failed: {e}"))?;
    Ok(center_pixel(&frame))
}

fn set_camera(renderer: &mut Renderer) {
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
}

struct Harness {
    base_root: PathBuf,
    override_zip: Vec<u8>,
    window: Option<Arc<Window>>,
    result: Option<Result<(), String>>,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render pack layering test window")
            .with_inner_size(PhysicalSize::new(WINDOW_WIDTH, WINDOW_HEIGHT))
            .with_visible(true);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.result = Some(Err(format!("window creation: {e}")));
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window.clone());
        let mut renderer = match Renderer::new(window, event_loop.owned_display_handle()) {
            Ok(r) => r,
            Err(e) => {
                self.result = Some(Err(format!("renderer init: {e}")));
                event_loop.exit();
                return;
            }
        };
        let base_root = self.base_root.clone();
        let override_zip = self.override_zip.clone();
        self.result = Some(drive_scenarios(&mut renderer, &base_root, &override_zip));
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn drive_scenarios(
    renderer: &mut Renderer,
    base_root: &std::path::Path,
    override_zip: &[u8],
) -> Result<(), String> {
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &solid_chunk(TILE_STONE));
    set_camera(renderer);

    // 1. Override archive first (highest priority): red wins on screen.
    let override_first = PackStack::new(vec![
        PackLayer::from_archive("override", override_zip.to_vec())
            .map_err(|e| format!("override layer: {e}"))?,
        PackLayer::from_directory("base", base_root).map_err(|e| format!("base layer: {e}"))?,
    ]);
    let atlas =
        build_pack_atlas_from_stack(&override_first).map_err(|e| format!("stack atlas: {e}"))?;
    assert_eq!(atlas.pack_blocks, vec!["minecraft:stone"]);
    assert_eq!(atlas.fallback_tile_count(), 9);
    assert_eq!(
        atlas.tile_pixel(TILE_STONE, 0, 0),
        Some(OVERRIDE_RED),
        "override layer must win the stone tile"
    );
    renderer
        .upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba)
        .map_err(|e| format!("atlas upload failed: {e}"))?;
    let px = capture_center(renderer, "override-first")?;
    assert!(
        is_override_red(px),
        "override pack's red stone tile must render, got {px:?}"
    );

    // 2. Flipping the layer order flips the winner: base blue on screen.
    let base_first = PackStack::new(vec![
        PackLayer::from_directory("base", base_root).map_err(|e| format!("base layer: {e}"))?,
        PackLayer::from_archive("override", override_zip.to_vec())
            .map_err(|e| format!("override layer: {e}"))?,
    ]);
    let flipped =
        build_pack_atlas_from_stack(&base_first).map_err(|e| format!("flipped atlas: {e}"))?;
    assert_eq!(
        flipped.tile_pixel(TILE_STONE, 0, 0),
        Some(BASE_BLUE),
        "flipping layer order must hand the stone tile to the base pack"
    );
    renderer
        .upload_terrain_atlas(flipped.width, flipped.height, &flipped.rgba)
        .map_err(|e| format!("flipped atlas upload failed: {e}"))?;
    let px = capture_center(renderer, "base-first")?;
    assert!(
        is_base_blue(px),
        "base pack's blue stone tile must render after the flip, got {px:?}"
    );

    Ok(())
}

#[test]
fn layered_pack_atlas_respects_stack_priority_on_real_window() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let base = TempPack::new("base");
    base.write("textures/terrain_texture.json", TERRAIN_JSON.as_bytes());
    base.write(
        "textures/blocks/stone.png",
        &encode_solid_rgba_png(16, 16, BASE_BLUE),
    );
    let override_zip =
        build_store_zip(&[
            ("textures/terrain_texture.json", TERRAIN_JSON.as_bytes()),
            (
                "textures/blocks/stone.png",
                &encode_solid_rgba_png(16, 16, OVERRIDE_RED),
            ),
        ]);

    let mut builder = EventLoop::builder();
    {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
        EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
    }
    let event_loop = match builder.build() {
        Ok(event_loop) => event_loop,
        Err(e) => {
            eprintln!("event loop unavailable ({e}); skipping");
            return;
        }
    };
    let mut harness = Harness {
        base_root: base.root.clone(),
        override_zip,
        window: None,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("pack layering event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("pack layering scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
