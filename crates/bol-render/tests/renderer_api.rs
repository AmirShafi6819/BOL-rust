//! Direct `Renderer` API integration test.
//!
//! Drives the public [`bol_render::Renderer`] (`new`, `update_camera`,
//! `upload_chunk_meshes`, `render`, `render_and_capture`, `resize`) instead of
//! the smoke-test `render_*` helpers, proving the long-lived renderer API a
//! real `bol-client` run loop will use behaves correctly on a real window and
//! GPU. Lives in its own integration-test binary because winit 0.30 allows
//! only one `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::MeshBuffer;
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn smoke_quad() -> MeshBuffer {
    let v = |x: u8, y: u8, uv_corner: u8| {
        PackedChunkVertex::pack(
            x,
            y,
            8,
            Face::South,
            3,
            uv_corner,
            15,
            15,
            bol_render::atlas::TILE_STONE,
            0,
            [255, 255, 255],
        )
    };
    MeshBuffer {
        vertices: vec![v(4, 4, 0), v(12, 4, 1), v(12, 12, 2), v(4, 12, 3)],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn center_brightness(frame: &CapturedFrame) -> u32 {
    let idx = ((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize;
    let c = &frame.pixels[idx..idx + 4];
    u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2])
}

fn corner_brightness(frame: &CapturedFrame) -> u32 {
    let c = &frame.pixels[0..4];
    u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2])
}

struct Harness {
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    frames: Option<Result<Vec<CapturedFrame>, String>>,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render renderer-api test window")
            .with_inner_size(PhysicalSize::new(self.width, self.height))
            .with_visible(true);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.frames = Some(Err(format!("window creation: {e}")));
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window.clone());
        let mut renderer = match Renderer::new(window, event_loop.owned_display_handle()) {
            Ok(r) => r,
            Err(e) => {
                self.frames = Some(Err(format!("renderer init: {e}")));
                event_loop.exit();
                return;
            }
        };
        let result = drive_renderer(&mut renderer);
        self.frames = Some(result);
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn drive_renderer(renderer: &mut Renderer) -> Result<Vec<CapturedFrame>, String> {
    assert!(renderer.width() >= 1 && renderer.height() >= 1);
    assert_eq!(renderer.mesh_count(), 0);
    assert!(renderer.window().inner_size().width >= 1);
    assert!(!renderer.adapter_name().is_empty());
    eprintln!(
        "selected adapter: name={:?} summary={:?}",
        renderer.adapter_name(),
        renderer.adapter_summary()
    );

    // 1. Lit quad facing the camera.
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    renderer.update_camera(&camera);
    let uploaded = renderer.upload_chunk_meshes(&[smoke_quad()]);
    assert_eq!(uploaded, 1);
    assert_eq!(renderer.mesh_count(), 1);
    let lit = renderer
        .render_and_capture()
        .map_err(|e| format!("lit capture: {e}"))?;
    assert!(
        center_brightness(&lit) > corner_brightness(&lit),
        "expected lit quad brighter than background: center={} corner={}",
        center_brightness(&lit),
        corner_brightness(&lit)
    );

    // 2. Turning around uses the updated camera uniform and shows background.
    camera.yaw = std::f32::consts::PI;
    renderer.update_camera(&camera);
    let away = renderer
        .render_and_capture()
        .map_err(|e| format!("away capture: {e}"))?;
    assert!(
        center_brightness(&away) <= corner_brightness(&away) + 3,
        "expected background when facing away: center={} corner={}",
        center_brightness(&away),
        corner_brightness(&away)
    );
    camera.yaw = 0.0;
    renderer.update_camera(&camera);

    // 3. Production render path without readback.
    renderer
        .render()
        .map_err(|e| format!("plain render: {e}"))?;

    // 4. Resize reconfigures surface, depth, and camera aspect; zero-sized
    //    requests are ignored.
    renderer.resize(96, 48);
    assert_eq!((renderer.width(), renderer.height()), (96, 48));
    assert!(
        (renderer.camera().aspect - 2.0).abs() < 1e-6,
        "camera aspect must follow resize, got {}",
        renderer.camera().aspect
    );
    renderer.resize(0, 0);
    renderer.resize(96, 0);
    assert_eq!((renderer.width(), renderer.height()), (96, 48));
    assert!((renderer.camera().aspect - 2.0).abs() < 1e-6);
    renderer
        .render()
        .map_err(|e| format!("render after resize: {e}"))?;
    let resized = renderer
        .render_and_capture()
        .map_err(|e| format!("capture after resize: {e}"))?;
    assert_eq!((resized.width, resized.height), (96, 48));
    assert_eq!(resized.pixels.len(), (96 * 48 * 4) as usize);
    assert!(
        center_brightness(&resized) > corner_brightness(&resized),
        "expected quad still visible after resize"
    );

    // 5. Uploading an empty mesh list clears geometry; frame is background.
    assert_eq!(renderer.upload_chunk_meshes(&[]), 0);
    assert_eq!(renderer.mesh_count(), 0);
    let cleared = renderer
        .render_and_capture()
        .map_err(|e| format!("cleared capture: {e}"))?;
    assert_eq!(center_brightness(&cleared), corner_brightness(&cleared));

    // 6. Empty MeshBuffers inside the input slice are skipped, and multiple
    //    non-empty meshes are all uploaded.
    let empty = MeshBuffer {
        vertices: Vec::new(),
        indices: Vec::new(),
    };
    assert_eq!(
        renderer.upload_chunk_meshes(&[empty, smoke_quad(), smoke_quad()]),
        2
    );
    assert_eq!(renderer.mesh_count(), 2);
    let multi = renderer
        .render_and_capture()
        .map_err(|e| format!("multi-mesh capture: {e}"))?;
    assert!(
        center_brightness(&multi) > corner_brightness(&multi),
        "expected at least one lit quad when two overlapping meshes are drawn"
    );

    Ok(vec![lit, away, resized, cleared, multi])
}

#[test]
fn renderer_public_api_drives_camera_meshes_resize_and_capture() {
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
        width: 80,
        height: 60,
        window: None,
        frames: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("test event loop must run");
    let frames = match harness.frames {
        Some(Ok(frames)) => frames,
        Some(Err(e)) => panic!("renderer scenario failed: {e}"),
        None => panic!("harness never ran its scenario"),
    };
    assert_eq!(frames.len(), 5);
}
