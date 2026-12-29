//! Real-window resource-pack PNG atlas integration test (`IMPL-017`, extended
//! for per-face grass tiles in `IMPL-022`).
//!
//! Builds a synthetic user resource pack in a temp directory (clean-room
//! generated PNG bytes, no bundled proprietary assets), loads it through
//! `bol_assets::build_pack_atlas_from_dir`, uploads the `64x64` atlas with
//! `Renderer::upload_terrain_atlas`, renders a `minecraft:stone` quad and
//! asserts the pack PNG's color appears on screen while non-pack slots keep
//! their clean-room fallback colors. A second scenario maps `grass_top`,
//! `dirt`, and `grass_side` PNGs to slots 4/3/11 and renders the per-face tile
//! resolved through `BlockRenderInfo::texture_layer_for_face` for the Up and
//! South faces. Lives in its own integration-test binary because winit 0.30
//! allows only one `EventLoop` per process.

use std::path::PathBuf;
use std::sync::Arc;

use bol_mesh::mesher::{BlockRenderInfo, BlockRenderLayer, MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{FLAG_TINTED, Face, PackedChunkVertex};
use bol_render::atlas::{TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, TILE_SAND, TILE_STONE};
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;
const PACK_CYAN: [u8; 4] = [0, 220, 220, 255];
const PACK_OVERRIDE_MAGENTA: [u8; 4] = [230, 20, 200, 255];
const GRASS_TOP_GREEN: [u8; 4] = [40, 200, 40, 255];
const DIRT_BROWN: [u8; 4] = [160, 90, 40, 255];
const GRASS_SIDE_TOP: [u8; 4] = [40, 200, 40, 255];
const GRASS_SIDE_BOTTOM: [u8; 4] = [160, 90, 40, 255];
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
    encode_rgba_png(width, height, |_x, _y| color)
}

fn encode_rgba_png(width: u32, height: u32, color_at: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let row_len = (width * 4 + 1) as usize;
    let mut raw = vec![0u8; row_len * height as usize];
    for y in 0..height {
        for x in 0..width {
            let offset = y as usize * row_len + 1 + x as usize * 4;
            raw[offset..offset + 4].copy_from_slice(&color_at(x, y));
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
        let root =
            std::env::temp_dir().join(format!("bol-render-pack-atlas-{}-{id}", std::process::id()));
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

/// Packs one `4..=12` axis-aligned face quad, mirroring the mesher's corner
/// order, AO, and light flags for the tint proof.
fn face_quad(face: Face, tile: u16, tint_rgb: [u8; 3], tinted: bool) -> Vec<PackedChunkVertex> {
    let corners: [[u8; 3]; 4] = match face {
        Face::Up => [[4, 12, 4], [4, 12, 12], [12, 12, 12], [12, 12, 4]],
        Face::South => [[4, 4, 12], [12, 4, 12], [12, 12, 12], [4, 12, 12]],
        _ => unreachable!("tint proof renders only top and south faces"),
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

fn pixel_at(frame: &CapturedFrame, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * frame.width + x) * 4) as usize;
    [
        frame.pixels[idx],
        frame.pixels[idx + 1],
        frame.pixels[idx + 2],
        frame.pixels[idx + 3],
    ]
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    pixel_at(frame, frame.width / 2, frame.height / 2)
}

fn is_cyan(px: [u8; 4]) -> bool {
    px[0] < 60 && px[1] > 160 && px[2] > 160
}

fn is_magenta(px: [u8; 4]) -> bool {
    px[0] > 180 && px[1] < 90 && px[2] > 150
}

fn is_sand_fallback(px: [u8; 4]) -> bool {
    // Clean-room sand tile is warm pale yellow (R >= G >= B, both high),
    // unlike the cyan pack stone texture.
    px[0] > 150 && px[1] > 130 && px[0] >= px[1] && px[1] >= px[2] && px[2] < 230
}

fn is_grass_top_green(px: [u8; 4]) -> bool {
    // sRGB output brightens the linear 8-bit pack color [40, 200, 40] to
    // roughly [110, 229, 110]; green must stay strongly dominant.
    px[1] > 170 && px[1] > px[0] + 60 && px[1] > px[2] + 60
}

fn is_dirt_brown(px: [u8; 4]) -> bool {
    // Warm brown [160, 90, 40] stays red > green > blue after sRGB output.
    px[0] > px[1] + 15 && px[1] > px[2] + 15 && px[0] > 130
}

fn is_grass_side_top_green(px: [u8; 4]) -> bool {
    is_grass_top_green(px)
}

fn is_grass_side_bottom_brown(px: [u8; 4]) -> bool {
    is_dirt_brown(px)
}

/// White tile multiplied by the green grass tint: green dominates red, red
/// dominates blue, and the pixel is neither white (untinted) nor red.
fn is_tinted_grass_green(px: [u8; 4]) -> bool {
    let r = i32::from(px[0]);
    let g = i32::from(px[1]);
    let b = i32::from(px[2]);
    g > r + 20 && r > b + 10 && g > 90 && px[3] == 255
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
            .with_title("bol-render pack atlas test window")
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
    assert_eq!(atlas.pack_blocks, vec!["minecraft:stone"]);
    assert_eq!(atlas.fallback_tile_count(), 10);
    // The atlas builder places the pack PNG at bol-render's stone slot.
    assert_eq!(atlas.tile_pixel(TILE_STONE, 0, 0), Some(PACK_CYAN));

    renderer
        .upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba)
        .map_err(|e| format!("atlas upload failed: {e}"))?;
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));

    // Stone tile at world origin (0,0,0): pack PNG cyan must render.
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &solid_chunk(TILE_STONE));
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("stone capture failed: {e}"))?;
    let stone_px = center_pixel(&frame);
    assert!(
        is_cyan(stone_px),
        "pack stone PNG cyan must appear on screen, got {stone_px:?}"
    );

    // Sand tile (no pack entry): clean-room fallback tile must render.
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &solid_chunk(TILE_SAND));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("sand capture failed: {e}"))?;
    let sand_px = center_pixel(&frame);
    assert!(
        is_sand_fallback(sand_px),
        "non-pack sand slot must keep clean-room fallback tile, got {sand_px:?}"
    );
    assert!(
        !is_cyan(sand_px),
        "sand fallback must not pick up the pack stone cyan"
    );

    // Layered stack: an override pack (stone magenta, no JSON) over the base
    // pack (stone cyan + terrain_texture.json) must win for stone. This is the
    // real-window proof that multi-pack priority resolution reaches the GPU.
    let override_dir = pack_root.join("override-pack");
    std::fs::create_dir_all(override_dir.join("textures/blocks")).expect("create override dir");
    std::fs::write(
        override_dir.join("textures/blocks/stone.png"),
        encode_solid_rgba_png(16, 16, PACK_OVERRIDE_MAGENTA),
    )
    .expect("write override stone");
    let stack = bol_assets::PackStack::new(vec![
        bol_assets::PackLayer::from_dir("override", &override_dir)
            .map_err(|e| format!("override layer failed: {e}"))?,
        bol_assets::PackLayer::from_dir("base", pack_root)
            .map_err(|e| format!("base layer failed: {e}"))?,
    ]);
    let layered = bol_assets::build_pack_atlas_from_stack(&stack)
        .map_err(|e| format!("layered atlas build failed: {e}"))?;
    assert_eq!(
        layered.tile_pixel(TILE_STONE, 0, 0),
        Some(PACK_OVERRIDE_MAGENTA)
    );
    renderer
        .upload_terrain_atlas(layered.width, layered.height, &layered.rgba)
        .map_err(|e| format!("layered atlas upload failed: {e}"))?;
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &solid_chunk(TILE_STONE));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("layered stone capture failed: {e}"))?;
    let override_px = center_pixel(&frame);
    assert!(
        is_magenta(override_px),
        "override pack stone PNG magenta must win on screen, got {override_px:?}"
    );

    // Per-face grass tiles (`IMPL-022`): one resource pack provides distinct
    // textures for grass top (slot 4), dirt (slot 3, grass bottom), and grass
    // side (slot 11). Resolve the tile for a `Face` through the same
    // `BlockRenderInfo` API the mesher uses, render it, and verify each face
    // samples its own pack PNG on screen.
    let grass_pack = TempPack::new();
    grass_pack.write(
        "textures/terrain_texture.json",
        br#"{"texture_data":{
            "grass_top":{"textures":"textures/blocks/grass_top"},
            "dirt":{"textures":"textures/blocks/dirt"},
            "grass_side":{"textures":"textures/blocks/grass_side"}
        }}"#,
    );
    grass_pack.write(
        "textures/blocks/grass_top.png",
        &encode_solid_rgba_png(16, 16, GRASS_TOP_GREEN),
    );
    grass_pack.write(
        "textures/blocks/dirt.png",
        &encode_solid_rgba_png(16, 16, DIRT_BROWN),
    );
    grass_pack.write(
        "textures/blocks/grass_side.png",
        &encode_rgba_png(16, 16, |_x, y| {
            if y < 8 {
                GRASS_SIDE_TOP
            } else {
                GRASS_SIDE_BOTTOM
            }
        }),
    );
    let grass_atlas = bol_assets::build_pack_atlas_from_dir(&grass_pack.root)
        .map_err(|e| format!("grass pack atlas build failed: {e}"))?;
    assert_eq!(
        grass_atlas.pack_blocks,
        vec![
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:grass_block_side",
        ]
    );
    assert_eq!(grass_atlas.tile_pixel(TILE_DIRT, 0, 0), Some(DIRT_BROWN));
    assert_eq!(
        grass_atlas.tile_pixel(TILE_GRASS_BLOCK, 0, 0),
        Some(GRASS_TOP_GREEN)
    );
    assert_eq!(
        grass_atlas.tile_pixel(TILE_GRASS_SIDE, 0, 0),
        Some(GRASS_SIDE_TOP)
    );
    assert_eq!(
        grass_atlas.tile_pixel(TILE_GRASS_SIDE, 15, 15),
        Some(GRASS_SIDE_BOTTOM)
    );
    renderer
        .upload_terrain_atlas(grass_atlas.width, grass_atlas.height, &grass_atlas.rgba)
        .map_err(|e| format!("grass atlas upload failed: {e}"))?;

    let grass = BlockRenderInfo {
        layer: BlockRenderLayer::Opaque,
        face_texture_layers: [
            TILE_DIRT,
            TILE_GRASS_BLOCK,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
            TILE_GRASS_SIDE,
        ],
        tint_rgb: [255, 255, 255],
        tinted: false,
        emissive_light: 0,
        tint_face_mask: BlockRenderInfo::ALL_FACES_TINT_MASK,
    };
    // Side face uses slot 11; its PNG's top rows are green and bottom rows
    // brown, and the rendered quad must be upright (green above brown).
    renderer.upload_subchunk_mesh_at(
        [0.0, 0.0, 0.0],
        &solid_chunk(grass.texture_layer_for_face(Face::South)),
    );
    let side_frame = renderer
        .render_and_capture()
        .map_err(|e| format!("grass side face capture failed: {e}"))?;
    let cx = side_frame.width / 2;
    let cy = side_frame.height / 2;
    let side_top_px = pixel_at(&side_frame, cx, cy - 10);
    let side_bottom_px = pixel_at(&side_frame, cx, cy + 10);
    assert!(
        is_grass_side_top_green(side_top_px),
        "grass side face upper half must sample the pack PNG's top rows (green), got {side_top_px:?}"
    );
    assert!(
        is_grass_side_bottom_brown(side_bottom_px),
        "grass side face lower half must sample the pack PNG's bottom rows (brown), got {side_bottom_px:?}"
    );

    for (face, label, ok) in [
        (Face::Up, "top", is_grass_top_green as fn([u8; 4]) -> bool),
        (Face::Down, "bottom", is_dirt_brown),
    ] {
        renderer.upload_subchunk_mesh_at(
            [0.0, 0.0, 0.0],
            &solid_chunk(grass.texture_layer_for_face(face)),
        );
        let frame = renderer
            .render_and_capture()
            .map_err(|e| format!("grass {label} face capture failed: {e}"))?;
        let px = center_pixel(&frame);
        assert!(
            ok(px),
            "grass {label} face must sample its per-face pack PNG, got {px:?}"
        );
    }

    // Per-face biome tint (adapted from PR #35): a synthetic pack supplies a
    // white grass-top tile (slot 4) and a solid red side tile (slot 11). A
    // mesh with a tinted top quad and an untinted south quad must render the
    // white top multiplied by the green biome tint from above, and the red
    // side tile untinted from the horizon, without re-uploading between views.
    let tint_pack = TempPack::new();
    tint_pack.write(
        "textures/terrain_texture.json",
        br#"{"texture_data":{
            "grass_top":{"textures":"textures/blocks/grass_top"},
            "grass_side":{"textures":"textures/blocks/grass_side"}
        }}"#,
    );
    tint_pack.write(
        "textures/blocks/grass_top.png",
        &encode_solid_rgba_png(16, 16, PACK_WHITE),
    );
    tint_pack.write(
        "textures/blocks/grass_side.png",
        &encode_solid_rgba_png(16, 16, PACK_RED),
    );
    let tint_atlas = bol_assets::build_pack_atlas_from_dir(&tint_pack.root)
        .map_err(|e| format!("tint pack atlas build failed: {e}"))?;
    assert_eq!(
        tint_atlas.pack_blocks,
        vec!["minecraft:grass_block", "minecraft:grass_block_side"]
    );
    assert_eq!(tint_atlas.fallback_tile_count(), 9);
    assert_eq!(
        tint_atlas.tile_pixel(TILE_GRASS_BLOCK, 0, 0),
        Some(PACK_WHITE)
    );
    assert_eq!(tint_atlas.tile_pixel(TILE_GRASS_SIDE, 0, 0), Some(PACK_RED));
    renderer
        .upload_terrain_atlas(tint_atlas.width, tint_atlas.height, &tint_atlas.rgba)
        .map_err(|e| format!("tint atlas upload failed: {e}"))?;

    let tint_mesh = SubChunkMesh {
        opaque: MeshBuffer {
            vertices: face_quad(Face::Up, TILE_GRASS_BLOCK, GRASS_TINT_RGB, true)
                .into_iter()
                .chain(face_quad(
                    Face::South,
                    TILE_GRASS_SIDE,
                    [255, 255, 255],
                    false,
                ))
                .collect(),
            indices: vec![0, 1, 2, 2, 3, 0, 4, 5, 6, 6, 7, 4],
        },
        ..SubChunkMesh::default()
    };
    renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &tint_mesh);

    // Straight down: the +Y face samples the white tile x green biome tint.
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 24.0, 8.0);
    camera.yaw = 0.0;
    camera.pitch = -std::f32::consts::FRAC_PI_2;
    renderer.update_camera(&camera);
    let top_frame = renderer
        .render_and_capture()
        .map_err(|e| format!("tint top capture failed: {e}"))?;
    let top_px = center_pixel(&top_frame);
    assert!(
        is_tinted_grass_green(top_px),
        "top face must render the white tile multiplied by the green biome tint, got {top_px:?}"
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
    let side_frame = renderer
        .render_and_capture()
        .map_err(|e| format!("tint side capture failed: {e}"))?;
    let side_px = center_pixel(&side_frame);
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
fn pack_png_atlas_renders_on_real_window() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let pack = TempPack::new();
    let json = r#"{"texture_name":"atlas.terrain","texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#;
    pack.write("textures/terrain_texture.json", json.as_bytes());
    pack.write(
        "textures/blocks/stone.png",
        &encode_solid_rgba_png(16, 16, PACK_CYAN),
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
        .expect("pack atlas event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("pack atlas scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
