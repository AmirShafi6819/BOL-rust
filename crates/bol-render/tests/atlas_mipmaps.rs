//! Real-window terrain-atlas mipmap integration test (`IMPL-021`).
//!
//! Uploads a `64x64` atlas whose tile `0` is a `16x16` black/white
//! checkerboard through `Renderer::upload_terrain_atlas` (which generates the
//! five-level tile-safe mip chain) and drives the chunk shader's explicit LOD
//! selection:
//!
//! - magnified (near) quad: footprint `< 1` texel/pixel selects mip level `0`,
//!   so the rendered quad shows crisp black and white checker texels;
//! - minified (far) quad: footprint `> 2` texels/pixel selects a coarser mip
//!   level, where every 2x2-averaged texel is uniform mid-gray.
//!
//! Lives in its own integration-test binary because winit 0.30 allows only one
//! `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::{MeshBuffer, SubChunkMesh};
use bol_mesh::vertex::{FLAG_CUTOUT, Face, PackedChunkVertex};
use bol_render::renderer::{CapturedFrame, Renderer};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const WINDOW_SIZE: u32 = 128;
const TILE_CHECKER: u16 = 0;
const TILE_CUTOUT: u16 = 1;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

/// Builds a 64x64 RGBA8 atlas (4x4 tiles of 16x16). Tile `0` is a 1-pixel
/// black/white checkerboard; every other slot is plain mid-gray.
fn checkerboard_atlas() -> Vec<u8> {
    let mut rgba = vec![0u8; 64 * 64 * 4];
    for y in 0..64usize {
        for x in 0..64usize {
            let px = if x < 16 && y < 16 {
                if (x + y) % 2 == 0 {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 255]
                }
            } else {
                [96, 96, 96, 255]
            };
            let off = (y * 64 + x) * 4;
            rgba[off..off + 4].copy_from_slice(&px);
        }
    }
    rgba
}

/// Builds a 64x64 RGBA8 atlas whose tile `1` is a cutout checkerboard with
/// two opaque white and two alpha-0 black texels in every 2x2 block; every
/// other slot is plain mid-gray.
fn cutout_checker_atlas() -> Vec<u8> {
    let mut rgba = vec![0u8; 64 * 64 * 4];
    for y in 0..64usize {
        for x in 0..64usize {
            let px = if (16..32).contains(&x) && y < 16 {
                if (x - 16) % 2 == y % 2 {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 0]
                }
            } else {
                [96, 96, 96, 255]
            };
            let off = (y * 64 + x) * 4;
            rgba[off..off + 4].copy_from_slice(&px);
        }
    }
    rgba
}

fn quad_with_flags(tile: u16, flags: u16) -> MeshBuffer {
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
                flags,
                [255, 255, 255],
            )
        })
        .collect();
    MeshBuffer {
        vertices,
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn quad(tile: u16) -> MeshBuffer {
    quad_with_flags(tile, 0)
}

fn solid_chunk(tile: u16) -> SubChunkMesh {
    SubChunkMesh {
        opaque: quad(tile),
        ..SubChunkMesh::default()
    }
}

fn cutout_chunk(tile: u16) -> SubChunkMesh {
    SubChunkMesh {
        cutout: quad_with_flags(tile, FLAG_CUTOUT),
        ..SubChunkMesh::default()
    }
}

fn pixel(frame: &CapturedFrame, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * frame.width + x) * 4) as usize;
    [
        frame.pixels[idx],
        frame.pixels[idx + 1],
        frame.pixels[idx + 2],
        frame.pixels[idx + 3],
    ]
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    pixel(frame, frame.width / 2, frame.height / 2)
}

fn is_near_black(px: [u8; 4]) -> bool {
    px[0] < 50 && px[1] < 50 && px[2] < 50
}

fn is_near_white(px: [u8; 4]) -> bool {
    px[0] > 200 && px[1] > 200 && px[2] > 200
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
            .with_title("bol-render atlas mipmaps test window")
            .with_inner_size(PhysicalSize::new(WINDOW_SIZE, WINDOW_SIZE))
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
    // The default fallback atlas uploaded by Renderer::new is mipmapped too.
    assert_eq!(
        renderer.terrain_atlas_mip_levels(),
        5,
        "fallback terrain atlas must have five tile-safe mip levels"
    );
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));

    let rgba = checkerboard_atlas();
    renderer
        .upload_terrain_atlas(64, 64, &rgba)
        .map_err(|e| format!("checker atlas upload failed: {e}"))?;
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));
    assert_eq!(
        renderer.terrain_atlas_mip_levels(),
        5,
        "uploaded terrain atlas must keep five mip levels"
    );

    renderer
        .upload_subchunk_mesh_at([0.0, 0.0, 0.0], &solid_chunk(TILE_CHECKER))
        .expect("checker chunk upload must succeed");

    // Near/magnified: quad spans roughly 46 px for 16 texels (~0.35
    // texels/pixel), so the shader selects mip level 0 and nearest sampling
    // must show crisp black and white checker texels.
    let mut near_camera = *renderer.camera();
    near_camera.position = Vec3::new(8.0, 8.0, 24.0);
    near_camera.yaw = 0.0;
    near_camera.pitch = 0.0;
    renderer.update_camera(&near_camera);
    let near = renderer
        .render_and_capture()
        .map_err(|e| format!("near capture failed: {e}"))?;
    let mut dark = 0usize;
    let mut bright = 0usize;
    for y in 52..76 {
        for x in 52..76 {
            let px = pixel(&near, x, y);
            if is_near_black(px) {
                dark += 1;
            } else if is_near_white(px) {
                bright += 1;
            }
        }
    }
    assert!(
        dark > 20 && bright > 20,
        "magnified checker tile must show crisp black and white texels, got dark={dark} bright={bright}"
    );

    // Far/minified: camera 244 units from the quad makes it ~3 px wide, i.e.
    // > 5 base texels per pixel. The shader must select a coarser mip whose
    // 2x2 box-averaged checker texels are uniform mid-gray.
    let mut far_camera = near_camera;
    far_camera.position = Vec3::new(8.0, 8.0, 252.0);
    renderer.update_camera(&far_camera);
    let far = renderer
        .render_and_capture()
        .map_err(|e| format!("far capture failed: {e}"))?;
    let far_px = center_pixel(&far);
    let max_channel = far_px[0].max(far_px[1]).max(far_px[2]);
    let min_channel = far_px[0].min(far_px[1]).min(far_px[2]);
    assert_eq!(far_px[3], 255, "opaque far quad must stay opaque");
    assert!(
        max_channel - min_channel <= 6,
        "minified checker tile must sample averaged gray mip, got {far_px:?}"
    );
    assert!(
        (90..=210).contains(&far_px[0]),
        "minified checker tile must be mid-gray (mip-averaged, not black/white level 0), got {far_px:?}"
    );
    assert!(
        !is_near_black(far_px) && !is_near_white(far_px),
        "minified checker tile must not sample un-averaged level-0 texels, got {far_px:?}"
    );

    // Cutout-aware mipmaps: tile 1 is a 2x2-majority white/transparent
    // checkerboard. At level 1, linear RGBA averaging would give gray
    // alpha-128 (which passes the cutout test as dim gray), while cutout-aware
    // mips threshold majority alpha back to 255 and average RGB over opaque
    // white texels only. Near view still shows transparent checker holes;
    // far view must stay bright opaque white.
    let cutout_rgba = cutout_checker_atlas();
    renderer
        .upload_terrain_atlas(64, 64, &cutout_rgba)
        .map_err(|e| format!("cutout atlas upload failed: {e}"))?;
    renderer
        .upload_subchunk_mesh_at([0.0, 0.0, 0.0], &cutout_chunk(TILE_CUTOUT))
        .map_err(|e| format!("cutout mesh upload failed: {e}"))?;

    renderer.update_camera(&near_camera);
    let cutout_near = renderer
        .render_and_capture()
        .map_err(|e| format!("cutout near capture failed: {e}"))?;
    let mut white = 0usize;
    let mut dark = 0usize;
    for y in 52..76 {
        for x in 52..76 {
            let px = pixel(&cutout_near, x, y);
            if is_near_white(px) {
                white += 1;
            } else if is_near_black(px) {
                dark += 1;
            }
        }
    }
    assert!(
        white > 20 && dark > 20,
        "near cutout checker must show both opaque white and discarded holes, got white={white} dark={dark}"
    );

    renderer.update_camera(&far_camera);
    let cutout_far = renderer
        .render_and_capture()
        .map_err(|e| format!("cutout far capture failed: {e}"))?;
    let cutout_far_px = center_pixel(&cutout_far);
    assert!(
        is_near_white(cutout_far_px),
        "minified cutout tile must preserve binary opaque coverage as white (not gray alpha-128), got {cutout_far_px:?}"
    );

    Ok(())
}

#[test]
fn terrain_atlas_mipmaps_render_on_real_window() {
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
        .expect("atlas mipmaps event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("atlas mipmaps scenario failed: {e}"),
        None => panic!("event loop exited before resumed ran"),
    }
}
