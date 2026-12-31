//! Real-window world placement + view-frustum culling integration test
//! (`IMPL-016`).
//!
//! Verifies that `Renderer::upload_subchunk_meshes_placed` translates local
//! `0..=16` subchunk meshes by their world origin (vertex instance attribute)
//! and that `Frustum::from_view_proj` + `Aabb3f::for_subchunk` skip meshes
//! outside the camera frustum, tracking `drawn_mesh_count` / `culled_mesh_count`
//! and actually omitting their pixels. Lives in its own integration-test
//! binary because winit 0.30 allows only one `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::renderer::{CapturedFrame, PlacedSubChunk, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_WIDTH: u32 = 128;
const WINDOW_HEIGHT: u32 = 128;
const TILE_RED: u16 = 0;
const TILE_GREEN: u16 = 1;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn solid_tile(rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat(16 * 16)
}

fn build_atlas() -> Vec<u8> {
    let mut atlas = vec![0u8; 64 * 64 * 4];
    for (tile_index, tile) in [
        (TILE_RED, solid_tile([255, 0, 0, 255])),
        (TILE_GREEN, solid_tile([0, 255, 0, 255])),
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

/// Camera-facing quad at local `z = 8`, centered on local `(8, 8)` so a
/// subchunk placed at origin `O` renders it centered at `O + (8, 8, 8)`.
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

fn placed_chunk(origin: [f32; 3], tile: u16) -> PlacedSubChunk {
    PlacedSubChunk {
        origin,
        mesh: SubChunkMesh {
            opaque: quad(tile),
            ..SubChunkMesh::default()
        },
    }
}

/// Red chunk AABB `[-48, -32] x [0, 16] x [-16, 0]`; visible when the camera
/// moves near it and looks at its center `(-40, 8, -8)`.
const ORIGIN_RED: [f32; 3] = [-48.0, 0.0, -16.0];
/// Green chunk AABB `[-8, 8] x [0, 16] x [-8, 8]`; visible from `(0, 8, 24)`
/// looking down `-Z`, where its quad at world `z = 0` is centered on the view
/// axis.
const ORIGIN_GREEN: [f32; 3] = [-8.0, 0.0, -8.0];

fn is_red(px: [u8; 4]) -> bool {
    px[0] > 150 && px[1] < 80 && px[2] < 80
}

fn is_green(px: [u8; 4]) -> bool {
    px[1] > 150 && px[0] < 80 && px[2] < 80
}

fn count_pixels(
    frame: &CapturedFrame,
    x_min: u32,
    x_max: u32,
    pred: impl Fn([u8; 4]) -> bool,
) -> usize {
    let mut count = 0;
    for y in 0..frame.height {
        for x in x_min..x_max {
            let idx = ((y * frame.width + x) * 4) as usize;
            let px = [
                frame.pixels[idx],
                frame.pixels[idx + 1],
                frame.pixels[idx + 2],
                frame.pixels[idx + 3],
            ];
            if pred(px) {
                count += 1;
            }
        }
    }
    count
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
            .with_title("bol-render frustum culling test window")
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

fn set_camera(renderer: &mut Renderer, position: Vec3, yaw: f32, pitch: f32) {
    let mut camera = *renderer.camera();
    camera.position = position;
    camera.yaw = yaw;
    camera.pitch = pitch;
    renderer.update_camera(&camera);
}

fn drive_scenarios(renderer: &mut Renderer) -> Result<(), String> {
    renderer
        .upload_terrain_atlas(64, 64, &build_atlas())
        .map_err(|e| format!("custom atlas upload failed: {e}"))?;
    let scene = [
        placed_chunk(ORIGIN_RED, TILE_RED),
        placed_chunk(ORIGIN_GREEN, TILE_GREEN),
    ];
    let uploaded = renderer
        .upload_subchunk_meshes_placed(&scene)
        .expect("opaque placed scene upload must succeed");
    assert_eq!(uploaded, 2, "two opaque meshes uploaded");
    assert_eq!(renderer.mesh_count(), 2);

    // 1. Both chunks visible from far away looking down -Z: the red chunk is
    //    translated to world x = -44..-36 and the green chunk is at x = -4..4
    //    (both would overlap at x = 4..12 if the origin were ignored).
    set_camera(renderer, Vec3::new(0.0, 8.0, 64.0), 0.0, 0.0);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("far capture failed: {e}"))?;
    assert_eq!(renderer.drawn_mesh_count(), 2);
    assert_eq!(renderer.culled_mesh_count(), 0);
    let left_end = frame.width / 3;
    let red_left = count_pixels(&frame, 0, left_end, is_red);
    let green_left = count_pixels(&frame, 0, left_end, is_green);
    let red_middle = count_pixels(&frame, left_end, frame.width, is_red);
    let green_middle = count_pixels(&frame, left_end, frame.width, is_green);
    assert!(
        red_left > 20,
        "expected translated red chunk on the left, got {red_left} pixels"
    );
    assert!(
        green_middle > 20,
        "expected translated green chunk near center, got {green_middle} pixels"
    );
    assert_eq!(
        red_middle, 0,
        "red chunk must stay left of center after -48 origin"
    );
    assert_eq!(
        green_left, 0,
        "green chunk must stay right of the left third"
    );

    // 2. From (0, 8, 24) looking down -Z, the green chunk (AABB x -8..8,
    //    z -8..8) is in view and filled on the center ray; the red chunk AABB
    //    (x -48..-32, z -16..0) is outside the horizontal FOV and culled.
    set_camera(renderer, Vec3::new(0.0, 8.0, 24.0), 0.0, 0.0);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("green capture failed: {e}"))?;
    assert_eq!(renderer.drawn_mesh_count(), 1);
    assert_eq!(renderer.culled_mesh_count(), 1);
    assert_eq!(
        count_pixels(&frame, 0, frame.width, is_red),
        0,
        "culled red chunk must contribute no pixels"
    );
    assert!(
        count_pixels(&frame, 0, frame.width, is_green) > 20,
        "green chunk must be rendered"
    );
    assert!(
        is_green(center_pixel(&frame)),
        "center ray must hit the green chunk's translated quad, got {:?}",
        center_pixel(&frame)
    );

    // 3. Move near the red chunk and aim at its center: now the red chunk
    //    renders centered and the green chunk's AABB is outside the frustum.
    set_camera(
        renderer,
        Vec3::new(-24.0, 8.0, 24.0),
        (-16.0f32).atan2(32.0),
        0.0,
    );
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("red capture failed: {e}"))?;
    assert_eq!(renderer.drawn_mesh_count(), 1);
    assert_eq!(renderer.culled_mesh_count(), 1);
    assert_eq!(
        count_pixels(&frame, 0, frame.width, is_green),
        0,
        "culled green chunk must contribute no pixels"
    );
    assert!(
        count_pixels(&frame, 0, frame.width, is_red) > 20,
        "red chunk must be rendered"
    );
    assert!(
        is_red(center_pixel(&frame)),
        "center ray must hit the red chunk's translated quad, got {:?}",
        center_pixel(&frame)
    );

    // 4. Looking away from both chunks culls everything and draws no pixels.
    set_camera(
        renderer,
        Vec3::new(0.0, 8.0, 24.0),
        std::f32::consts::PI,
        0.0,
    );
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("away capture failed: {e}"))?;
    assert_eq!(renderer.drawn_mesh_count(), 0);
    assert_eq!(renderer.culled_mesh_count(), 2);
    assert_eq!(count_pixels(&frame, 0, frame.width, is_red), 0);
    assert_eq!(count_pixels(&frame, 0, frame.width, is_green), 0);
    let px = center_pixel(&frame);
    assert!(
        px[0] < 12 && px[1] < 12 && px[2] < 12,
        "expected clear black when all chunks are culled, got {px:?}"
    );

    // 5. Simulated streamed-window shift: replacing the placed scene with a
    //    shifted single chunk (red at origin x=+8) must drop the previous
    //    green chunk completely (old origin x=-8) and center the new chunk
    //    from the shifted camera x=+16. This proves the client's dynamic
    //    streaming re-upload path (`upload_subchunk_meshes_placed` replaces,
    //    never appends) on the real GPU.
    let shifted_scene = [placed_chunk([8.0, 0.0, -8.0], TILE_RED)];
    let uploaded = renderer
        .upload_subchunk_meshes_placed(&shifted_scene)
        .expect("streamed replacement upload must succeed");
    assert_eq!(
        uploaded, 1,
        "streamed replacement uploads only the new chunk"
    );
    assert_eq!(renderer.mesh_count(), 1);
    set_camera(renderer, Vec3::new(16.0, 8.0, 24.0), 0.0, 0.0);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("streamed replacement capture failed: {e}"))?;
    assert_eq!(renderer.drawn_mesh_count(), 1);
    assert_eq!(renderer.culled_mesh_count(), 0);
    assert_eq!(
        count_pixels(&frame, 0, frame.width, is_green),
        0,
        "previous streamed window's green chunk must be unloaded, not retained"
    );
    assert!(
        count_pixels(&frame, 0, frame.width, is_red) > 20,
        "shifted red chunk must render after streamed replacement"
    );
    assert!(
        is_red(center_pixel(&frame)),
        "center ray must hit the shifted red chunk, got {:?}",
        center_pixel(&frame)
    );

    Ok(())
}

#[test]
fn placed_subchunks_translate_and_are_frustum_culled_on_real_window() {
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
        .expect("frustum culling event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("frustum culling scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
