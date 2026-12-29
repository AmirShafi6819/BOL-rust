//! Real-window resource-pack atlas integration test (`IMPL-017`).
//!
//! Builds a `4x4` terrain atlas from an in-memory "resource pack" whose
//! `terrain_texture.json` maps the `minecraft:stone` alias to a synthetic
//! solid cyan-blue `16x16` PNG (`bol_assets::png::encode_rgba_png` output —
//! no bundled assets), uploads it through `Renderer::upload_terrain_atlas`,
//! and proves on a real window that a stone-tiled quad renders in the pack's
//! color. Re-uploading the clean-room fallback atlas must change that same
//! quad away from the pack color. Lives in its own integration-test binary
//! because winit 0.30 allows only one `EventLoop` per process.

use std::collections::BTreeMap;
use std::sync::Arc;

use bol_assets::png::encode_rgba_png;
use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::atlas::{TILE_STONE, fallback_atlas_rgba, terrain_tile_requests};
use bol_render::renderer::{CapturedFrame, PlacedSubChunk, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;

/// The synthetic pack texture color for `minecraft:stone` (tile slot 1).
const PACK_STONE: [u8; 4] = [0, 128, 255, 255];

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

/// In-memory pack: terrain mapping plus one solid-color PNG tile.
fn pack_files() -> BTreeMap<String, Vec<u8>> {
    let json = concat!(
        r#"{"texture_name":"atlas.terrain","texture_data":{"#,
        r#""minecraft:stone":{"textures":"textures/blocks/pack_stone"}}}"#,
    );
    let png =
        encode_rgba_png(16, 16, &PACK_STONE.repeat(16 * 16)).expect("solid tile encodes");
    let mut files = BTreeMap::new();
    files.insert("textures/terrain_texture.json".to_owned(), json.as_bytes().to_vec());
    files.insert("textures/blocks/pack_stone.png".to_owned(), png);
    files
}

/// Camera-facing stone quad at local `z = 8`; placed at `[-8, 0, -8]` it
/// renders centered on the view axis from `(0, 8, 24)` looking down `-Z`.
fn stone_quad() -> MeshBuffer {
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
                TILE_STONE,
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

fn is_pack_stone(px: [u8; 4]) -> bool {
    px[0] < 60 && px[1] > 90 && px[1] < 170 && px[2] > 200
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    let idx = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
    [
        frame.pixels[idx],
        frame.pixels[idx + 1],
        frame.pixels[idx + 2],
        frame.pixels[idx + 3],
    ]
}

struct Harness {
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
        self.result = Some(drive_scenarios(&mut renderer));
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn drive_scenarios(renderer: &mut Renderer) -> Result<(), String> {
    let pack = bol_assets::atlas::build_terrain_atlas_from_map(
        &pack_files(),
        &terrain_tile_requests(),
    )
    .map_err(|e| format!("pack atlas build failed: {e}"))?;
    assert_eq!(pack.width, 64);
    assert_eq!(pack.height, 64);
    assert_eq!(pack.tiles_from_pack(), 1, "exactly the stone tile comes from the pack");
    assert_eq!(pack.fallback_tiles(), 9, "the other catalog tiles fall back");
    assert!(pack.warnings.is_empty(), "no tile warnings expected, got {:?}", pack.warnings);

    renderer
        .upload_terrain_atlas(pack.width, pack.height, &pack.rgba)
        .map_err(|e| format!("pack atlas upload failed: {e}"))?;
    let scene = [PlacedSubChunk {
        origin: [-8.0, 0.0, -8.0],
        mesh: SubChunkMesh {
            opaque: stone_quad(),
            ..SubChunkMesh::default()
        },
    }];
    let uploaded = renderer.upload_subchunk_meshes_placed(&scene);
    assert_eq!(uploaded, 1, "one opaque mesh uploaded");

    // 1. With the pack atlas uploaded, the stone quad must render in the
    //    pack tile's color.
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(0.0, 8.0, 24.0);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("pack capture failed: {e}"))?;
    let px = center_pixel(&frame);
    assert!(
        is_pack_stone(px),
        "center pixel must be the pack stone color {PACK_STONE:?}, got {px:?}"
    );

    // 2. Re-uploading the clean-room fallback atlas must visibly change the
    //    same quad away from the pack color (proves the pack path actually
    //    replaced the atlas, and the baseline stays intact).
    renderer
        .upload_terrain_atlas(64, 64, &fallback_atlas_rgba())
        .map_err(|e| format!("fallback atlas upload failed: {e}"))?;
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("fallback capture failed: {e}"))?;
    let px = center_pixel(&frame);
    assert!(
        !is_pack_stone(px),
        "fallback stone tile must not render in the pack color, got {px:?}"
    );

    Ok(())
}

#[test]
fn pack_atlas_tiles_render_on_real_window() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // The Rust test harness runs each test on a worker thread, so the
    // per-process integration-test loop opts into `with_any_thread` (test
    // code only; `bol-client` production code always uses the main thread).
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
