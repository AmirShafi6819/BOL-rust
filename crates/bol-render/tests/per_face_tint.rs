//! Real-window per-face block mapping + biome tint integration test
//! (`IMPL-022`).
//!
//! Builds a synthetic user resource pack (clean-room generated PNG bytes, no
//! bundled proprietary assets) whose `grass_top` tile is pure white and whose
//! `grass_side` tile is pure red, composes the atlas with
//! `bol_assets::build_pack_atlas_from_dir`, then renders one grass-like block
//! mesh whose vertices carry the `IMPL-022` per-face mapping (tinted grass
//! top tile, untinted grass-side band tile on the sides, plain dirt below).
//! A camera looking straight down must sample the white top tile multiplied
//! by the green biome tint (so the screen pixel is green, not white), and a
//! camera looking at the side face must sample the red side tile untinted
//! (so the screen pixel stays red). Lives in its own integration-test binary
//! because winit 0.30 allows only one `EventLoop` per process.

use std::path::PathBuf;
use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex, FLAG_TINTED};
use bol_render::atlas::{TILE_GRASS_BLOCK, TILE_GRASS_SIDE};
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;
/// Clean-room grass-top biome tint (mirrors `demo_scene::GRASS_TINT_RGB`).
const GRASS_TINT_RGB: [u8; 3] = [124, 189, 107];
const PACK_WHITE: [u8; 4] = [255, 255, 255, 255];
const PACK_RED: [u8; 4] = [255, 0, 0, 255];

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, slot) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = table[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Wraps `data` in a valid zlib stream using uncompressed stored deflate
/// blocks (sufficient for tiny synthetic test textures; no flate2 dev-dep).
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks: Vec<&[u8]> = data.chunks(65_535).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    let last_index = chunks.len() - 1;
    for (i, chunk) in chunks.into_iter().enumerate() {
        out.push(u8::from(i == last_index));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn encode_solid_rgba_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let row_len = (width * 4 + 1) as usize;
    let mut raw = vec![0u8; row_len * height as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let offset = y * row_len + 1 + x * 4;
            raw[offset..offset + 4].copy_from_slice(&color);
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

struct TempPack {
    root: PathBuf,
}

impl TempPack {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-render-per-face-tint-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("textures/blocks")).expect("create temp pack");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(path, bytes).expect("write pack file");
    }
}

impl Drop for TempPack {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Packs the four vertices of one axis-aligned face quad spanning `(4..=12)`
/// on the block's local axes, mirroring the mesher's corner order, UV
/// corners, AO, and light flags exactly.
fn face_quad_vertices(
    face: Face,
    tile: u16,
    tint_rgb: [u8; 3],
    tinted: bool,
) -> Vec<PackedChunkVertex> {
    let corners: [[u8; 3]; 4] = match face {
        Face::Up => [[4, 12, 4], [4, 12, 12], [12, 12, 12], [12, 12, 4]],
        Face::South => [[4, 4, 12], [12, 4, 12], [12, 12, 12], [4, 12, 12]],
        _ => unreachable!("test only emits top and south faces"),
    };
    let mut flags = 0u16;
    if tinted {
        flags |= FLAG_TINTED;
    }
    corners
        .into_iter()
        .enumerate()
        .map(|(corner, [x, y, z])| {
            PackedChunkVertex::pack(
                x,
                y,
                z,
                face,
                3,
                corner as u8,
                15,
                15,
                tile,
                flags,
                tint_rgb,
            )
        })
        .collect()
}

/// One grass-like block carrying the `IMPL-022` per-face mapping: tinted
/// grass top, untinted red grass-side band tile on the south face, plain dirt
/// below (the dirt bottom face is not rendered by these scenarios; the
/// top-down camera sees only the top face and the horizon camera sees only
/// the south face).
fn grass_block_mesh() -> SubChunkMesh {
    SubChunkMesh {
        opaque: MeshBuffer {
            vertices: face_quad_vertices(Face::Up, TILE_GRASS_BLOCK, GRASS_TINT_RGB, true)
                .into_iter()
                .chain(face_quad_vertices(
                    Face::South,
                    TILE_GRASS_SIDE,
                    [255, 255, 255],
                    false,
                ))
                .collect(),
            indices: vec![
                0, 1, 2, 2, 3, 0, // top face
                4, 5, 6, 6, 7, 4, // south face
            ],
        },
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

/// The white top tile multiplied by the green tint: green dominates red,
/// red dominates blue, and the pixel is neither white (untinted) nor red.
fn is_tinted_grass_green(px: [u8; 4]) -> bool {
    px[1] > px[0] + 20 && px[0] > px[2] + 10 && px[1] > 90 && px[3] == 255
}

fn is_pure_red(px: [u8; 4]) -> bool {
    px[0] >= 180 && px[1] <= 80 && px[2] <= 80 && px[3] == 255
}

struct Harness {
    pack: Option<TempPack>,
    window: Option<Arc<Window>>,
    result: Option<Result<(), String>>,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render per-face tint test window")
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
        let pack = self.pack.as_ref().expect("pack initialized before run");
        self.result = Some(drive_scenarios(&mut renderer, &pack.root));
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn drive_scenarios(renderer: &mut Renderer, pack_root: &std::path::Path) -> Result<(), String> {
    let atlas = bol_assets::build_pack_atlas_from_dir(pack_root)
        .map_err(|e| format!("pack atlas build failed: {e}"))?;
    assert_eq!(atlas.width, 64);
    assert_eq!(atlas.height, 64);
    // Both per-face catalog entries resolve through the pack.
    assert_eq!(
        atlas.pack_blocks,
        vec!["minecraft:grass_block", "minecraft:grass_side"]
    );
    assert_eq!(atlas.fallback_tile_count(), 9);
    assert_eq!(atlas.tile_pixel(TILE_GRASS_BLOCK, 0, 0), Some(PACK_WHITE));
    assert_eq!(atlas.tile_pixel(TILE_GRASS_SIDE, 0, 0), Some(PACK_RED));

    renderer
        .upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba)
        .map_err(|e| format!("atlas upload failed: {e}"))?;
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &grass_block_mesh());

    // Straight down: the +Y face samples the white tile x green biome tint.
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 24.0, 8.0);
    camera.yaw = 0.0;
    camera.pitch = -std::f32::consts::FRAC_PI_2;
    renderer.update_camera(&camera);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("top capture failed: {e}"))?;
    let top_px = center_pixel(&frame);
    assert!(
        is_tinted_grass_green(top_px),
        "top face must render the white tile multiplied by the green biome \
         tint, got {top_px:?}"
    );
    assert!(
        !is_pure_red(top_px),
        "top face must not sample the grass-side tile, got {top_px:?}"
    );

    // Horizon view: the south face samples the red side tile untinted.
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("side capture failed: {e}"))?;
    let side_px = center_pixel(&frame);
    assert!(
        is_pure_red(side_px),
        "side face must render the untinted red grass-side tile, got {side_px:?}"
    );
    assert!(
        !is_tinted_grass_green(side_px),
        "side face must not carry the grass top tint, got {side_px:?}"
    );

    Ok(())
}

#[test]
fn per_face_tiles_and_biome_tint_render_on_real_window() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let pack = TempPack::new();
    let json = r#"{"texture_name":"atlas.terrain","texture_data":{
        "grass_top":{"textures":"textures/blocks/grass_top"},
        "grass_side":{"textures":"textures/blocks/grass_side"}}}"#;
    pack.write("textures/terrain_texture.json", json.as_bytes());
    pack.write(
        "textures/blocks/grass_top.png",
        &encode_solid_rgba_png(16, 16, PACK_WHITE),
    );
    pack.write(
        "textures/blocks/grass_side.png",
        &encode_solid_rgba_png(16, 16, PACK_RED),
    );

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
        pack: Some(pack),
        window: None,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("per-face tint event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("per-face tint scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
