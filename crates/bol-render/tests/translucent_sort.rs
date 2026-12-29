//! Real-window per-frame translucent back-to-front sorting test (`IMPL-018`
//! bucket ordering + `IMPL-026` per-quad ordering inside one bucket).
//!
//! Scenarios 1-2 upload two overlapping half-alpha translucent quads in
//! separate subchunk buckets with deliberately near-first order, then check
//! that `Renderer` draws them farthest-first from the camera each frame: the
//! near quad must blend on top of the far one (green over red from the `-Z`
//! side, red over green after moving to the `+Z` side) and
//! `translucent_draw_order()` must flip accordingly. A third off-screen
//! translucent quad verifies culled meshes are omitted from the reported draw
//! order.
//!
//! Scenarios 3-4 put both overlapping quads in the SAME subchunk bucket (so
//! bucket distance is identical and cannot order them) and prove the real
//! GPU pixel composite still flips with the camera side, which is only
//! possible because `Renderer` re-sorts the bucket's six-index quads
//! back-to-front and writes the sorted indices into its dynamic index buffer
//! every frame. Lives in its own integration-test binary because winit 0.30
//! allows only one `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::pipeline::MaterialPass;
use bol_render::renderer::{CapturedFrame, PlacedSubChunk, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;

const TILE_RED_HALF: u16 = 0;
const TILE_GREEN_HALF: u16 = 1;
const TILE_BLUE_HALF: u16 = 2;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn solid_tile(rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat(16 * 16)
}

fn build_atlas() -> Vec<u8> {
    let mut atlas = vec![0u8; 64 * 64 * 4];
    for (tile_index, tile) in [
        (TILE_RED_HALF, solid_tile([255, 0, 0, 128])),
        (TILE_GREEN_HALF, solid_tile([0, 255, 0, 128])),
        (TILE_BLUE_HALF, solid_tile([0, 0, 255, 128])),
    ] {
        let col = usize::from(tile_index) % 4;
        let row = usize::from(tile_index) / 4;
        for y in 0..16usize {
            let src = y * 16 * 4;
            let dst = ((row * 16 + y) * 64 + col * 16) * 4;
            atlas[dst..dst + 16 * 4].copy_from_slice(&tile[src..src + 16 * 4]);
        }
    }
    atlas
}

/// Camera-facing quad at local `z = 8` spanning local x `x0..=x1` and y
/// `4..=12`. The default `4..=12` span centers a subchunk at `O + (8, 8, 8)`.
fn quad_span(tile: u16, x0: u8, x1: u8) -> MeshBuffer {
    let coords = [(x0, 4u8), (x1, 4), (x1, 12), (x0, 12)];
    let vertices = coords
        .into_iter()
        .map(|(x, y)| {
            PackedChunkVertex::pack(x, y, 8, Face::South, 3, 0, 15, 15, tile, 0, [255, 255, 255])
        })
        .collect();
    MeshBuffer {
        vertices,
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

/// Camera-facing quad at local `z = 8`, covering local x/y `4..12` so a
/// subchunk at origin `O` renders it centered at `O + (8, 8, 8)`.
fn quad(tile: u16) -> MeshBuffer {
    quad_span(tile, 4, 12)
}

/// Concatenates quads into one mesh bucket, rebasing each quad's indices.
fn concat_quads(quads: &[MeshBuffer]) -> MeshBuffer {
    let mut out = MeshBuffer::default();
    for quad in quads {
        let base = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&quad.vertices);
        out.indices
            .extend(quad.indices.iter().map(|index| index + base));
    }
    out
}

fn placed_translucent(origin: [f32; 3], tile: u16) -> PlacedSubChunk {
    PlacedSubChunk {
        origin,
        mesh: SubChunkMesh {
            translucent: quad(tile),
            ..SubChunkMesh::default()
        },
    }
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
            .with_title("bol-render translucent sort test window")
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

fn set_camera(renderer: &mut Renderer, position: Vec3, yaw: f32) {
    let mut camera = *renderer.camera();
    camera.position = position;
    camera.yaw = yaw;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
}

fn drive_scenarios(renderer: &mut Renderer) -> Result<(), String> {
    renderer
        .upload_terrain_atlas(64, 64, &build_atlas())
        .map_err(|e| format!("custom atlas upload failed: {e}"))?;

    // Two overlapping front-facing quads in the same world plane z = 8 so
    // both stay visible from either camera position:
    //   index 0: origin x = -8 -> quad world x -4..4, AABB center (0, 8, 8), green
    //   index 1: origin x = -4 -> quad world x  0..8, AABB center (4, 8, 8), red
    //   index 2: z = 160, behind both cameras, always culled
    // They overlap on world x 0..4; the camera aims at (2, 8, 8).
    let scene = [
        placed_translucent([-8.0, 0.0, 0.0], TILE_GREEN_HALF),
        placed_translucent([-4.0, 0.0, 0.0], TILE_RED_HALF),
        placed_translucent([0.0, 0.0, 160.0], TILE_BLUE_HALF),
    ];
    let uploaded = renderer
        .upload_subchunk_meshes_placed(&scene)
        .expect("translucent bucket scene upload must succeed");
    assert_eq!(uploaded, 3, "three translucent buckets uploaded");
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Translucent), 3);
    assert!(
        renderer.translucent_draw_order().is_empty(),
        "draw order resets on upload"
    );

    // Scenario 1: camera at (-6, 8, 24) aiming at (2, 8, 8). Green (index 0,
    // AABB center (0, 8, 8), d^2 = 292) is nearer than red (index 1, center
    // (4, 8, 8), d^2 = 356). Far red must blend first, then near green on
    // top -> green channel dominant.
    set_camera(renderer, Vec3::new(-6.0, 8.0, 24.0), (8.0f32).atan2(16.0));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("+Z capture failed: {e}"))?;
    assert_eq!(
        renderer.translucent_draw_order(),
        &[1, 0],
        "far red (index 1) first, near green (index 0) second; culled blue omitted"
    );
    assert_eq!(renderer.drawn_mesh_count(), 2);
    assert_eq!(renderer.culled_mesh_count(), 1);
    let px = center_pixel(&frame);
    assert!(
        px[1] > px[0] + 30 && px[1] > 90 && px[0] > 20 && px[2] < 40,
        "far red then near green must blend green-dominant (expected ~[64,128,0]), got {px:?}"
    );

    // Scenario 2: same uploaded scene, camera moved to (14, 8, 24) aiming at
    // the same target (2, 8, 8). Now red (index 1, d^2 = 356) is nearer than
    // green (index 0, d^2 = 452), so the per-frame order must flip to [0, 1]
    // and the blended pixel must become red-dominant without re-uploading.
    set_camera(renderer, Vec3::new(14.0, 8.0, 24.0), (-12.0f32).atan2(16.0));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("-Z capture failed: {e}"))?;
    assert_eq!(
        renderer.translucent_draw_order(),
        &[0, 1],
        "far green (index 0) first, near red (index 1) second"
    );
    assert_eq!(renderer.drawn_mesh_count(), 2);
    assert_eq!(renderer.culled_mesh_count(), 1);
    let px = center_pixel(&frame);
    assert!(
        px[0] > px[1] + 30 && px[0] > 90 && px[1] > 20 && px[2] < 40,
        "far green then near red must blend red-dominant (expected ~[128,64,0]), got {px:?}"
    );

    // Scenarios 3-4: two overlapping translucent quads inside the SAME
    // subchunk bucket, so bucket-distance sorting cannot order them at all.
    // With origin (-8, 0, 0):
    //   quad A (green) local x 0..8  -> world x -8..0, centroid (-4, 6, 8)
    //   quad B (red)   local x 4..12 -> world x -4..4, centroid ( 0, 6, 8)
    // They overlap on world x -4..0; the camera aims at the overlap center
    // (-2, 8, 8). Only per-quad sorting can flip the composite when the
    // camera moves to the other side.
    let same_subchunk = PlacedSubChunk {
        origin: [-8.0, 0.0, 0.0],
        mesh: SubChunkMesh {
            translucent: concat_quads(&[
                quad_span(TILE_GREEN_HALF, 0, 8),
                quad_span(TILE_RED_HALF, 4, 12),
            ]),
            ..SubChunkMesh::default()
        },
    };
    let uploaded = renderer
        .upload_subchunk_meshes_placed(std::slice::from_ref(&same_subchunk))
        .expect("same-subchunk translucent scene upload must succeed");
    assert_eq!(uploaded, 1, "one translucent subchunk bucket uploaded");
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Translucent), 1);

    // From (-6, 8, 24), green (centroid x = -4) is nearer (d^2 = 260) than
    // red (x = 0, d^2 = 292), so the inner sort must emit red's quad first.
    // Before IMPL-026 the bucket's stored order emitted green first, which
    // would leave red dominant here.
    set_camera(renderer, Vec3::new(-6.0, 8.0, 24.0), 4.0f32.atan2(16.0));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("same-subchunk left capture failed: {e}"))?;
    assert_eq!(
        renderer.translucent_draw_order(),
        &[0],
        "the single bucket is drawn; inner quad order is handled on the GPU"
    );
    assert_eq!(renderer.drawn_mesh_count(), 1);
    assert_eq!(renderer.culled_mesh_count(), 0);
    let px = center_pixel(&frame);
    assert!(
        px[1] > px[0] + 30 && px[1] > 90 && px[0] > 20 && px[2] < 40,
        "same-subchunk far red then near green must blend green-dominant (expected ~[64,128,0]), got {px:?}"
    );

    // From (6, 8, 24), green is farther (d^2 = 356) than red (d^2 = 292),
    // so the inner sort flips to red last and the pixel turns red-dominant
    // without re-uploading geometry.
    set_camera(renderer, Vec3::new(6.0, 8.0, 24.0), (-8.0f32).atan2(16.0));
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("same-subchunk right capture failed: {e}"))?;
    assert_eq!(renderer.translucent_draw_order(), &[0]);
    let px = center_pixel(&frame);
    assert!(
        px[0] > px[1] + 30 && px[0] > 90 && px[1] > 20 && px[2] < 40,
        "same-subchunk far green then near red must blend red-dominant (expected ~[128,64,0]), got {px:?}"
    );

    Ok(())
}

#[test]
fn translucent_meshes_sort_back_to_front_per_frame_on_real_window() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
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
        .expect("translucent sort event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("translucent sort scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
