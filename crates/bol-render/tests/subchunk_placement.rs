//! World placement + view-frustum culling integration test (`IMPL-016`).
//!
//! Drives the public `Renderer` placement API (`upload_subchunk_meshes_at`,
//! `upload_chunk_meshes`) through the real window/chunk pipeline on a real
//! GPU: two subchunks placed at distinct world origins render at their
//! translated screen positions, meshes behind the camera are frustum-culled
//! with correct `last_frame_draw_stats()`/`drawn_mesh_count()`/
//! `culled_mesh_count()` reporting, and default-origin uploads stay visible.
//! Lives in its own integration-test binary because winit 0.30 allows only
//! one `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::pipeline::MaterialPass;
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;

// Custom 32x16 atlas: tile 0 solid red (layer 0), tile 1 solid blue (layer 1).
const TILE_RED: u16 = 0;
const TILE_BLUE: u16 = 1;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn solid_tile(rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat(16 * 16)
}

fn two_tile_atlas() -> Vec<u8> {
    let mut atlas = Vec::with_capacity(32 * 16 * 4);
    atlas.extend_from_slice(&solid_tile([255, 0, 0, 255]));
    atlas.extend_from_slice(&solid_tile([0, 0, 255, 255]));
    atlas
}

/// Camera-facing full-tile quad on the subchunk's local `z = 0` plane
/// (`Face::South`, +Z toward the camera) sampling `tile` everywhere.
fn full_face_quad(tile: u16) -> MeshBuffer {
    let coords = [(0u8, 0u8), (16, 0), (16, 16), (0, 16)];
    let uv_corners = [0u8, 1, 2, 3];
    let vertices = coords
        .into_iter()
        .zip(uv_corners)
        .map(|((x, y), uv_corner)| {
            PackedChunkVertex::pack(x, y, 0, Face::South, 3, uv_corner, 15, 15, tile, 0, [
                255, 255, 255,
            ])
        })
        .collect();
    MeshBuffer {
        vertices,
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn placed(tile: u16) -> SubChunkMesh {
    SubChunkMesh {
        opaque: full_face_quad(tile),
        ..SubChunkMesh::default()
    }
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

fn assert_red(px: [u8; 4], label: &str) {
    assert!(
        px[0] > 150 && px[1] < 80 && px[2] < 80,
        "{label}: expected red, got {px:?}"
    );
}

fn assert_blue(px: [u8; 4], label: &str) {
    assert!(
        px[2] > 150 && px[0] < 80 && px[1] < 80,
        "{label}: expected blue, got {px:?}"
    );
}

fn assert_clear_black(px: [u8; 4], label: &str) {
    assert!(
        px[0] < 12 && px[1] < 12 && px[2] < 12,
        "{label}: expected clear black, got {px:?}"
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
            .with_title("bol-render subchunk placement test window")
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

fn capture_frame(renderer: &mut Renderer, label: &str) -> Result<CapturedFrame, String> {
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("{label} capture failed: {e}"))?;
    Ok(frame)
}

/// Moves the renderer camera to `position`/`yaw` (level pitch).
fn set_camera(renderer: &mut Renderer, position: [f32; 3], yaw: f32) {
    let mut camera = *renderer.camera();
    camera.position = Vec3::from(position);
    camera.yaw = yaw;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
}

fn drive_scenarios(renderer: &mut Renderer) -> Result<(), String> {
    renderer
        .upload_terrain_atlas(32, 16, &two_tile_atlas())
        .map_err(|e| format!("custom atlas upload failed: {e}"))?;

    // --- 1. Placed subchunks render at their translated world positions ---

    // Two one-quad subchunks at world origins (0,0,0) and (24,0,0), viewed by
    // a camera at (20, 8, 28) looking down -Z: the red chunk sits left of the
    // screen center, the blue chunk right of it, clear color in between.
    let count = renderer.upload_subchunk_meshes_at(&[
        ([0.0, 0.0, 0.0], &placed(TILE_RED)),
        ([24.0, 0.0, 0.0], &placed(TILE_BLUE)),
    ]);
    assert_eq!(count, 2, "one opaque mesh per placed subchunk");
    assert_eq!(renderer.mesh_count_for_pass(MaterialPass::Opaque), 2);
    set_camera(renderer, [20.0, 8.0, 28.0], 0.0);

    let frame = capture_frame(renderer, "placed pairs")?;
    assert_red(pixel_at(&frame, 24, 64), "left chunk at world origin 0");
    assert_blue(pixel_at(&frame, 104, 64), "right chunk at world origin 24");
    assert_clear_black(pixel_at(&frame, 64, 64), "gap between placed chunks");
    let stats = renderer.last_frame_draw_stats();
    assert_eq!(
        stats.drawn_meshes, 2,
        "both placed chunks intersect the frustum"
    );
    assert_eq!(stats.culled_meshes, 0);
    assert_eq!(stats.drawn_per_pass, [2, 0, 0]);

    // --- 2. Frustum culling: chunks behind the camera are skipped ---

    // Three stacked one-quad subchunks at z origins 0/16/32, camera at
    // (8, 8, 48) looking down -Z: all three are in front and drawn (the
    // nearest one's color wins at the shared center pixel).
    let count = renderer.upload_subchunk_meshes_at(&[
        ([0.0, 0.0, 0.0], &placed(TILE_RED)),
        ([0.0, 0.0, 16.0], &placed(TILE_RED)),
        ([0.0, 0.0, 32.0], &placed(TILE_RED)),
    ]);
    assert_eq!(count, 3);
    set_camera(renderer, [8.0, 8.0, 48.0], 0.0);
    let frame = capture_frame(renderer, "stacked chunks looking forward")?;
    assert_red(
        pixel_at(&frame, 64, 64),
        "nearest stacked chunk visible looking forward",
    );
    let stats = renderer.last_frame_draw_stats();
    assert_eq!(
        stats.drawn_meshes, 3,
        "all stacked chunks are in front of the camera"
    );
    assert_eq!(stats.culled_meshes, 0);
    assert_eq!(stats.drawn_per_pass, [3, 0, 0]);

    // Turn 180 degrees: every stacked chunk is behind the camera, so all are
    // culled and the frame shows only the clear color.
    set_camera(renderer, [8.0, 8.0, 48.0], std::f32::consts::PI);
    let frame = capture_frame(renderer, "stacked chunks looking away")?;
    assert_clear_black(pixel_at(&frame, 64, 64), "everything culled looking away");
    let stats = renderer.last_frame_draw_stats();
    assert_eq!(
        stats.drawn_meshes, 0,
        "all chunks behind the camera must be culled"
    );
    assert_eq!(stats.culled_meshes, 3);
    assert_eq!(stats.culled_per_pass, [3, 0, 0]);
    assert_eq!(renderer.drawn_mesh_count(), 0);
    assert_eq!(renderer.culled_mesh_count(), 3);

    // --- 3. Default-origin uploads stay visible (compatibility path) ---

    // `upload_chunk_meshes` places geometry at (0,0,0); with the camera back
    // looking down -Z, that mesh is drawn and nothing is culled.
    let count = renderer.upload_chunk_meshes(&[full_face_quad(TILE_RED)]);
    assert_eq!(count, 1);
    set_camera(renderer, [8.0, 8.0, 48.0], 0.0);
    let frame = capture_frame(renderer, "default origin quad")?;
    assert_red(
        pixel_at(&frame, 64, 64),
        "default-origin mesh visible from default-style camera",
    );
    let stats = renderer.last_frame_draw_stats();
    assert_eq!(stats.drawn_meshes, 1);
    assert_eq!(stats.culled_meshes, 0);

    // --- 4. Single placed upload replaces everything (API parity) ---

    // `upload_subchunk_mesh_at` must replace prior meshes like
    // `upload_subchunk_mesh` does.
    let count = renderer.upload_subchunk_mesh_at([0.0, 0.0, 0.0], &placed(TILE_BLUE));
    assert_eq!(count, 1);
    set_camera(renderer, [8.0, 8.0, 24.0], 0.0);
    let frame = capture_frame(renderer, "single placed chunk")?;
    assert_blue(pixel_at(&frame, 64, 64), "single blue chunk at origin");
    let stats = renderer.last_frame_draw_stats();
    assert_eq!(stats.drawn_meshes, 1);
    assert_eq!(stats.culled_meshes, 0);

    Ok(())
}

#[test]
fn placed_subchunks_render_at_their_origins_and_frustum_culling_reports_stats() {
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
    let event_loop = builder.build().expect("test event loop must build");
    let mut harness = Harness {
        window: None,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("test event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("subchunk placement scenario failed: {e}"),
        None => panic!("harness never ran its scenario"),
    }
}
