//! Real-window material-pass integration test (`IMPL-015`).
//!
//! Exercises the three `MaterialPass` pipelines through the public
//! `Renderer::upload_subchunk_mesh`/`render_and_capture` API on a real window:
//! cutout alpha discard (`fs_cutout`), translucent alpha blending over opaque
//! geometry with depth writes disabled, and unchanged opaque depth testing
//! and back-face culling. Lives in its own integration-test binary because
//! winit 0.30 allows only one `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::pipeline::MaterialPass;
use bol_render::renderer::{CapturedFrame, Renderer, RendererError};
use bol_render::translucent::TranslucentSortError;
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;

// Custom atlas tiles (64x64 atlas = 4x4 tiles of 16x16).
const TILE_CUTOUT_RED_LEFT_CLEAR: u16 = 0;
const TILE_TRANSLUCENT_GREEN: u16 = 1;
const TILE_TRANSLUCENT_BLUE: u16 = 2;
const TILE_OPAQUE_RED: u16 = 3;
const TILE_OPAQUE_GREEN: u16 = 4;
const TILE_ALPHA_127: u16 = 6;
const TILE_ALPHA_200: u16 = 7;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn solid_tile(rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat(16 * 16)
}

fn cutout_tile() -> Vec<u8> {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for _y in 0..16 {
        for x in 0..16 {
            if x < 8 {
                pixels.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                pixels.extend_from_slice(&[255, 0, 0, 255]);
            }
        }
    }
    pixels
}

/// Builds a 64x64 RGBA atlas from `(tile_index, 16*16*4 pixel bytes)` entries.
fn build_atlas(tiles: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut atlas = vec![0u8; 64 * 64 * 4];
    for (index, tile) in tiles {
        assert_eq!(tile.len(), 16 * 16 * 4);
        let col = usize::from(*index) % 4;
        let row = usize::from(*index) / 4;
        for y in 0..16usize {
            let src = y * 16 * 4;
            let dst = ((row * 16 + y) * 64 + col * 16) * 4;
            atlas[dst..dst + 16 * 4].copy_from_slice(&tile[src..src + 16 * 4]);
        }
    }
    atlas
}

fn test_atlas() -> Vec<u8> {
    build_atlas(&[
        (TILE_CUTOUT_RED_LEFT_CLEAR, cutout_tile()),
        (TILE_TRANSLUCENT_GREEN, solid_tile([0, 255, 0, 128])),
        (TILE_TRANSLUCENT_BLUE, solid_tile([0, 0, 255, 128])),
        (TILE_OPAQUE_RED, solid_tile([255, 0, 0, 255])),
        (TILE_OPAQUE_GREEN, solid_tile([0, 255, 0, 255])),
        (TILE_ALPHA_127, solid_tile([255, 0, 0, 127])),
        (TILE_ALPHA_200, solid_tile([255, 0, 0, 200])),
    ])
}

/// Camera-facing quad at `z` using a constant `uv_corner` so every fragment
/// samples the same atlas texel.
fn quad(tile: u16, z: u8, uv_corner: u8) -> MeshBuffer {
    let coords = [(4u8, 4u8), (12, 4), (12, 12), (4, 12)];
    let vertices = coords
        .into_iter()
        .map(|(x, y)| {
            PackedChunkVertex::pack(
                x,
                y,
                z,
                Face::South,
                3,
                uv_corner,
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

/// Same quad with reversed triangle winding (back-facing to the camera).
fn back_facing_quad(tile: u16, z: u8, uv_corner: u8) -> MeshBuffer {
    let mut mesh = quad(tile, z, uv_corner);
    mesh.indices = vec![0, 2, 1, 0, 3, 2];
    mesh
}

fn concat_meshes(meshes: &[MeshBuffer]) -> MeshBuffer {
    let mut out = MeshBuffer::default();
    for mesh in meshes {
        let base = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&mesh.vertices);
        out.indices
            .extend(mesh.indices.iter().map(|index| index + base));
    }
    out
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    let idx = (((frame.height / 2) * frame.width + frame.width / 2) * 4) as usize;
    [
        frame.pixels[idx],
        frame.pixels[idx + 1],
        frame.pixels[idx + 2],
        frame.pixels[idx + 3],
    ]
}

fn assert_clear_black(px: [u8; 4], label: &str) {
    assert!(
        px[0] < 12 && px[1] < 12 && px[2] < 12,
        "{label}: expected clear black, got {px:?}"
    );
}

fn assert_red(px: [u8; 4], label: &str) {
    assert!(
        px[0] > 150 && px[1] < 80 && px[2] < 80,
        "{label}: expected red, got {px:?}"
    );
}

fn assert_green(px: [u8; 4], label: &str) {
    assert!(
        px[1] > 150 && px[0] < 80 && px[2] < 80,
        "{label}: expected green, got {px:?}"
    );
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
            .with_title("bol-render material passes test window")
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

fn capture_center(renderer: &mut Renderer, label: &str) -> Result<[u8; 4], String> {
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("{label} capture failed: {e}"))?;
    Ok(center_pixel(&frame))
}

fn drive_scenarios(renderer: &mut Renderer) -> Result<(), String> {
    renderer
        .upload_terrain_atlas(64, 64, &test_atlas())
        .map_err(|e| format!("custom atlas upload failed: {e}"))?;
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    renderer.update_camera(&camera);

    // --- Cutout pass ---

    // Alpha-0 texel is discarded: the clear color shows through.
    let count = renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            cutout: quad(TILE_CUTOUT_RED_LEFT_CLEAR, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("cutout alpha 0 upload must succeed");
    assert_eq!(count, 1);
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Cutout), 1);
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Opaque), 0);
    let px = capture_center(renderer, "cutout alpha 0")?;
    assert_clear_black(px, "cutout alpha 0");

    // Opaque texel in the same tile survives the alpha test.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            cutout: quad(TILE_CUTOUT_RED_LEFT_CLEAR, 8, 2),
            ..SubChunkMesh::default()
        })
        .expect("cutout opaque texel upload must succeed");
    let px = capture_center(renderer, "cutout opaque texel")?;
    assert_red(px, "cutout opaque texel");

    // Alpha below the 0.5 cutoff is discarded; alpha above it passes.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            cutout: quad(TILE_ALPHA_127, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("cutout alpha 127 upload must succeed");
    let px = capture_center(renderer, "cutout alpha 127")?;
    assert_clear_black(px, "cutout alpha 127");

    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            cutout: quad(TILE_ALPHA_200, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("cutout alpha 200 upload must succeed");
    let px = capture_center(renderer, "cutout alpha 200")?;
    assert_red(px, "cutout alpha 200");

    // Discarded cutout fragments must not write depth: an opaque quad behind
    // a discarded cutout quad must still render.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: quad(TILE_OPAQUE_RED, 8, 0),
            cutout: quad(TILE_CUTOUT_RED_LEFT_CLEAR, 12, 0),
            translucent: MeshBuffer::default(),
        })
        .expect("discarded cutout depth-test upload must succeed");
    let px = capture_center(renderer, "discarded cutout leaves depth untouched")?;
    assert_red(px, "discarded cutout leaves depth untouched");

    // The opaque pipeline has no alpha test: an alpha-127 texel (discarded
    // by the cutout pass) is written as opaque red by REPLACE blending.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: quad(TILE_ALPHA_127, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("opaque ignores alpha upload must succeed");
    let px = capture_center(renderer, "opaque ignores alpha")?;
    assert_red(px, "opaque ignores alpha");

    // --- Translucent pass ---

    // Front green translucent quad (z=12, drawn first) then back blue
    // translucent quad (z=8, drawn second) over an opaque red quad (z=4).
    // With depth writes disabled on translucent, the second quad still passes
    // the depth test against the opaque surface and blends in, producing a
    // red+green+blue mix rather than only green.
    let count = renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: quad(TILE_OPAQUE_RED, 4, 0),
            cutout: MeshBuffer::default(),
            translucent: concat_meshes(&[
                quad(TILE_TRANSLUCENT_GREEN, 12, 0),
                quad(TILE_TRANSLUCENT_BLUE, 8, 0),
            ]),
        })
        .expect("translucent blend upload must succeed");
    assert_eq!(count, 2, "one opaque mesh + one merged translucent mesh");
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Opaque), 1);
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Cutout), 0);
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Translucent), 1);
    let px = capture_center(renderer, "translucent blend")?;
    assert!(
        px[0] > 10 && px[1] > 20 && px[2] > 20,
        "expected blended red+green+blue over opaque red, got {px:?}"
    );
    assert!(
        px[2] > 40,
        "back blue translucent quad was occluded (depth write leaked?): {px:?}"
    );

    // Translucent still depth-tests: an opaque quad in front (z=16) hides a
    // translucent quad behind it (z=8).
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: quad(TILE_OPAQUE_RED, 16, 0),
            cutout: MeshBuffer::default(),
            translucent: quad(TILE_TRANSLUCENT_GREEN, 8, 0),
        })
        .expect("translucent behind opaque upload must succeed");
    let px = capture_center(renderer, "translucent behind opaque")?;
    assert_red(px, "translucent behind opaque");

    // Malformed translucent indices are rejected before any GPU state changes:
    // the previously uploaded scene remains intact and renderable.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: quad(TILE_OPAQUE_RED, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("baseline scene upload must succeed");
    let mut bad_count = quad(TILE_TRANSLUCENT_GREEN, 8, 0);
    bad_count.indices.truncate(5);
    let error = renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            translucent: bad_count,
            ..SubChunkMesh::default()
        })
        .expect_err("non-six-multiple translucent indices must be rejected");
    assert!(
        matches!(
            error,
            RendererError::InvalidTranslucentMesh(
                TranslucentSortError::IndexCountNotMultipleOfSix { count: 5 }
            )
        ),
        "expected IndexCountNotMultipleOfSix(5), got {error:?}"
    );
    assert_eq!(
        renderer.mesh_count(),
        1,
        "failed upload must leave previous meshes bound"
    );
    let px = capture_center(renderer, "malformed translucent rejected")?;
    assert_red(px, "malformed translucent rejected, previous scene intact");

    let mut bad_index = quad(TILE_TRANSLUCENT_GREEN, 8, 0);
    bad_index.indices[0] = 4; // one past the four uploaded vertices
    let error = renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            translucent: bad_index,
            ..SubChunkMesh::default()
        })
        .expect_err("out-of-bounds translucent index must be rejected");
    assert!(
        matches!(
            error,
            RendererError::InvalidTranslucentMesh(TranslucentSortError::IndexOutOfBounds {
                index: 4,
                vertex_count: 4
            })
        ),
        "expected IndexOutOfBounds(4, 4), got {error:?}"
    );
    assert_eq!(
        renderer.mesh_count(),
        1,
        "out-of-bounds upload must leave previous meshes bound"
    );

    // --- Opaque pass depth test + back-face culling ---

    // Both quads in the opaque bucket, front green (z=12) drawn before far
    // red (z=4): depth test must reject the later, farther red quad.
    renderer
        .upload_subchunk_meshes(&[SubChunkMesh {
            opaque: concat_meshes(&[quad(TILE_OPAQUE_GREEN, 12, 0), quad(TILE_OPAQUE_RED, 4, 0)]),
            ..SubChunkMesh::default()
        }])
        .expect("opaque depth-test upload must succeed");
    assert_eq!(renderer.mesh_count(), 1);
    let px = capture_center(renderer, "opaque depth test")?;
    assert_green(px, "opaque depth test");

    // Reversed winding is culled by the unchanged back-face culling state.
    renderer
        .upload_subchunk_mesh(&SubChunkMesh {
            opaque: back_facing_quad(TILE_OPAQUE_RED, 8, 0),
            ..SubChunkMesh::default()
        })
        .expect("opaque back-face upload must succeed");
    let px = capture_center(renderer, "opaque back-face cull")?;
    assert_clear_black(px, "opaque back-face cull");

    Ok(())
}

#[test]
fn material_passes_render_correctly_on_real_window() {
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
        .expect("material passes event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("material passes scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
