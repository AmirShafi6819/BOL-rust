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
use bol_render::renderer::{CapturedFrame, Renderer, SkySettings};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn smoke_quad_with_light(block_light: u8, sky_light: u8) -> MeshBuffer {
    let v = |x: u8, y: u8, uv_corner: u8| {
        PackedChunkVertex::pack(
            x,
            y,
            8,
            Face::South,
            3,
            uv_corner,
            block_light,
            sky_light,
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

fn smoke_quad() -> MeshBuffer {
    smoke_quad_with_light(15, 15)
}

fn top_quad() -> MeshBuffer {
    let v = |x: u8, z: u8, uv_corner: u8| {
        PackedChunkVertex::pack(
            x,
            8,
            z,
            Face::Up,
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
        vertices: vec![v(4, 4, 0), v(4, 12, 1), v(12, 12, 2), v(12, 4, 3)],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn slab_quad() -> MeshBuffer {
    let v = |x: u16, y: u16, z: u16, uv_corner: u8| {
        PackedChunkVertex::pack_units(
            x,
            y,
            z,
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
        // Bottom slab half (`y = 0..8` blocks) expressed in 1/16-block units.
        vertices: vec![
            v(64, 0, 128, 0),
            v(192, 0, 128, 1),
            v(192, 128, 128, 2),
            v(64, 128, 128, 3),
        ],
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn pixel_at(frame: &CapturedFrame, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * frame.width + x) * 4) as usize;
    let px = &frame.pixels[idx..idx + 4];
    match frame.format {
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
            [px[2], px[1], px[0], px[3]]
        }
        _ => [px[0], px[1], px[2], px[3]],
    }
}

fn brightness(px: [u8; 4]) -> u32 {
    u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2])
}

fn center_brightness(frame: &CapturedFrame) -> u32 {
    brightness(pixel_at(frame, frame.width / 2, frame.height / 2))
}

fn corner_brightness(frame: &CapturedFrame) -> u32 {
    brightness(pixel_at(frame, 0, 0))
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
    let south_brightness = center_brightness(&lit);

    // 1b. Directional face shading: the same stone tile on an Up face must
    //     render brighter than on the South face.
    assert_eq!(renderer.upload_chunk_meshes(&[top_quad()]), 1);
    camera.position = Vec3::new(8.0, 24.0, 8.0);
    camera.yaw = 0.0;
    camera.pitch = -std::f32::consts::FRAC_PI_2;
    renderer.update_camera(&camera);
    let top = renderer
        .render_and_capture()
        .map_err(|e| format!("top-face capture: {e}"))?;
    assert!(
        center_brightness(&top) > south_brightness,
        "expected Up face brighter than South face: up={} south={south_brightness}",
        center_brightness(&top)
    );
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    renderer.update_camera(&camera);
    assert_eq!(renderer.upload_chunk_meshes(&[smoke_quad()]), 1);

    // 1c. Per-vertex lighting (`M2-014`): `max(block_light, sky_light)`
    //     drives the shader's light term, so either channel at 15 matches the
    //     bright quad while both at 0 renders much darker.
    let zero_light = renderer.upload_chunk_meshes(&[smoke_quad_with_light(0, 0)]);
    assert_eq!(zero_light, 1);
    let dark = renderer
        .render_and_capture()
        .map_err(|e| format!("dark-light capture: {e}"))?;
    let dark_brightness = center_brightness(&dark);
    assert!(
        dark_brightness * 2 < south_brightness,
        "expected zero-light quad darker than half the lit quad: dark={dark_brightness} lit={south_brightness}"
    );
    for (block_light, sky_light) in [(15, 0), (0, 15)] {
        assert_eq!(
            renderer.upload_chunk_meshes(&[smoke_quad_with_light(block_light, sky_light)]),
            1
        );
        let capture = renderer.render_and_capture().map_err(|e| {
            format!("single-channel light capture ({block_light},{sky_light}): {e}")
        })?;
        let lit_brightness = center_brightness(&capture);
        assert!(
            lit_brightness + 20 >= south_brightness && lit_brightness <= south_brightness + 20,
            "expected max(block,sky) light channel ({block_light},{sky_light}) to match full light: lit={lit_brightness} full={south_brightness}"
        );
    }
    assert_eq!(renderer.upload_chunk_meshes(&[smoke_quad()]), 1);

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

    // 5b. Configurable sky clear color renders behind empty scenes.
    let sky_color = wgpu::Color {
        r: 0.25,
        g: 0.5,
        b: 0.75,
        a: 1.0,
    };
    renderer.set_sky_settings(SkySettings::new(sky_color, sky_color, 10.0, 100.0));
    assert!(renderer.sky_settings().fog_enabled());
    let sky = renderer
        .render_and_capture()
        .map_err(|e| format!("sky clear capture: {e}"))?;
    let sky_px = pixel_at(&sky, 0, 0);
    assert!(
        sky_px[2] > sky_px[0] + 20 && sky_px[2] > 40,
        "expected blue sky clear color, got {sky_px:?}"
    );

    // 5c. Linear distance fog blends the lit quad toward the fog color at full
    //     strength when the camera is beyond the fog end.
    assert_eq!(renderer.upload_chunk_meshes(&[smoke_quad()]), 1);
    let fog_color = wgpu::Color {
        r: 1.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    renderer.set_sky_settings(SkySettings::new(sky_color, fog_color, 0.0, 1.0));
    let fogged = renderer
        .render_and_capture()
        .map_err(|e| format!("fog capture: {e}"))?;
    let fog_px = pixel_at(&fogged, fogged.width / 2, fogged.height / 2);
    assert!(
        fog_px[0] > 150 && fog_px[1] < 80 && fog_px[2] < 80,
        "expected full red fog over the quad, got {fog_px:?}"
    );
    renderer.set_sky_settings(SkySettings::default());
    assert!(!renderer.sky_settings().fog_enabled());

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

    // 7. Sub-block geometry: a quad occupying only the bottom half of a block
    //    (`y = 0..8`, packed in 1/16-block units) renders in the lower half of
    //    the view while the upper half stays background.
    assert_eq!(renderer.upload_chunk_meshes(&[slab_quad()]), 1);
    let subblock = renderer
        .render_and_capture()
        .map_err(|e| format!("sub-block capture: {e}"))?;
    let lower_px = pixel_at(&subblock, subblock.width / 2, subblock.height * 3 / 4);
    let upper_px = pixel_at(&subblock, subblock.width / 2, subblock.height / 4);
    let background_px = pixel_at(&subblock, 0, 0);
    assert!(
        brightness(lower_px) > brightness(background_px) + 40,
        "expected lit bottom-slab half in lower screen, got lower={lower_px:?} background={background_px:?}"
    );
    assert!(
        brightness(upper_px) <= brightness(background_px) + 3,
        "expected background above the half-height slab, got upper={upper_px:?} background={background_px:?}"
    );

    Ok(vec![
        lit, top, away, resized, cleared, sky, fogged, multi, subblock,
    ])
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
    assert_eq!(frames.len(), 9);
}
