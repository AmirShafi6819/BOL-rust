//! Real-window terrain atlas integration test (`IMPL-013`).
//!
//! Verifies the default clean-room fallback atlas, custom `upload_terrain_atlas`
//! replacement (tile selection + error handling), and `uv_corner` tile-axis
//! decoding through the real chunk shader/pipeline on a hardware GL adapter.
//! Lives in its own integration-test binary because winit 0.30 allows only one
//! `EventLoop` per process.

use std::sync::Arc;

use bol_mesh::mesher::MeshBuffer;
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::atlas::{MISSING_TILE_INDEX, TILE_STONE, tile_index_for_block};
use bol_render::renderer::{CapturedFrame, Renderer, RendererError};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

fn quad_with_corners(tile: u16, corners: [u8; 4]) -> MeshBuffer {
    let coords = [(4u8, 4u8), (12, 4), (12, 12), (4, 12)];
    let vertices = coords
        .into_iter()
        .zip(corners)
        .map(|((x, y), uv_corner)| {
            PackedChunkVertex::pack(
                x,
                y,
                8,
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

fn constant_corner_quad(tile: u16, uv_corner: u8) -> MeshBuffer {
    quad_with_corners(tile, [uv_corner; 4])
}

fn quad_with_crops(tile: u16, u_crop: u8, v_crop: u8) -> MeshBuffer {
    let coords = [(64u16, 64u16), (192, 64), (192, 192), (64, 192)];
    let vertices = coords
        .into_iter()
        .enumerate()
        .map(|(corner, (x, y))| {
            PackedChunkVertex::pack_units_with_uv(
                x,
                y,
                128,
                Face::South,
                3,
                corner as u8,
                15,
                15,
                tile,
                0,
                [255, 255, 255],
                u_crop,
                v_crop,
            )
        })
        .collect();
    MeshBuffer {
        vertices,
        indices: vec![0, 1, 2, 2, 3, 0],
    }
}

fn center_pixel(frame: &CapturedFrame) -> [u8; 4] {
    pixel_at(frame, frame.width / 2, frame.height / 2)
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

struct Harness {
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    result: Option<Result<usize, String>>,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render atlas test window")
            .with_inner_size(PhysicalSize::new(self.width, self.height))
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
        self.result = Some(drive_atlas_scenarios(&mut renderer));
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn drive_atlas_scenarios(renderer: &mut Renderer) -> Result<usize, String> {
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));
    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    renderer.update_camera(&camera);

    // 1. Default fallback atlas: stone tile renders mid-gray, missing tile 0
    //    renders the magenta/black checkerboard center pixel.
    renderer.upload_chunk_meshes(&[quad_with_corners(TILE_STONE, [0, 1, 2, 3])]);
    let stone = renderer
        .render_and_capture()
        .map_err(|e| format!("stone capture: {e}"))?;
    let stone_px = center_pixel(&stone);
    assert!(
        stone_px[0] > 40
            && stone_px[1] > 40
            && stone_px[2] > 40
            && stone_px[0].abs_diff(stone_px[1]) < 40,
        "expected gray stone fallback tile, got {stone_px:?}"
    );

    renderer.upload_chunk_meshes(&[quad_with_corners(MISSING_TILE_INDEX, [0, 1, 2, 3])]);
    let missing = renderer
        .render_and_capture()
        .map_err(|e| format!("missing tile capture: {e}"))?;
    let missing_px = center_pixel(&missing);
    assert!(
        missing_px[0] > 200 && missing_px[2] > 200 && missing_px[1] < 80,
        "expected magenta missing-texture center pixel, got {missing_px:?}"
    );

    // 2. Invalid atlas uploads are rejected and leave the previous atlas intact.
    let err = renderer
        .upload_terrain_atlas(30, 16, &vec![0u8; 30 * 16 * 4])
        .expect_err("non-multiple-of-16 width must be rejected");
    assert!(matches!(
        err,
        RendererError::InvalidAtlasDimensions {
            width: 30,
            height: 16
        }
    ));
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));
    let err = renderer
        .upload_terrain_atlas(16, 16, &[0u8; 10])
        .expect_err("wrong buffer length must be rejected");
    assert!(matches!(err, RendererError::Texture(_)));
    assert_eq!(renderer.terrain_atlas_dimensions(), (64, 64));
    renderer.upload_chunk_meshes(&[quad_with_corners(MISSING_TILE_INDEX, [0, 1, 2, 3])]);
    let still_missing = renderer
        .render_and_capture()
        .map_err(|e| format!("post-error capture: {e}"))?;
    assert_eq!(
        center_pixel(&still_missing),
        missing_px,
        "failed atlas upload must leave the prior atlas bound"
    );

    // 3. Custom 2x1 atlas (32x16): tile 0 solid red, tile 1 solid blue; the
    //    vertex texture_layer_id selects the tile.
    let mut red_blue = Vec::with_capacity(32 * 16 * 4);
    for _y in 0..16 {
        for x in 0..32 {
            let color = if x < 16 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            red_blue.extend_from_slice(&color);
        }
    }
    renderer
        .upload_terrain_atlas(32, 16, &red_blue)
        .map_err(|e| format!("custom atlas upload: {e}"))?;
    assert_eq!(renderer.terrain_atlas_dimensions(), (32, 16));

    renderer.upload_chunk_meshes(&[quad_with_corners(0, [0, 1, 2, 3])]);
    let red = renderer
        .render_and_capture()
        .map_err(|e| format!("red tile capture: {e}"))?;
    let red_px = center_pixel(&red);
    assert!(
        red_px[0] > 200 && red_px[2] < 50,
        "layer 0 must sample red tile, got {red_px:?}"
    );

    renderer.upload_chunk_meshes(&[quad_with_corners(1, [0, 1, 2, 3])]);
    let blue = renderer
        .render_and_capture()
        .map_err(|e| format!("blue tile capture: {e}"))?;
    let blue_px = center_pixel(&blue);
    assert!(
        blue_px[2] > 200 && blue_px[0] < 50,
        "layer 1 must sample blue tile, got {blue_px:?}"
    );

    // 4. Out-of-range layer falls back to tile 0 (red in this atlas).
    renderer.upload_chunk_meshes(&[quad_with_corners(99, [0, 1, 2, 3])]);
    let fallback = renderer
        .render_and_capture()
        .map_err(|e| format!("out-of-range layer capture: {e}"))?;
    let fallback_px = center_pixel(&fallback);
    assert!(
        fallback_px[0] > 200 && fallback_px[2] < 50,
        "out-of-grid layer must fall back to tile 0, got {fallback_px:?}"
    );

    // 5. Custom 1x1 atlas (16x16) with distinct colors at the four corner
    //    texels proves uv_corner 0..=3 selects the face corners upright:
    //    bottom-left (0,15), bottom-right (15,15), top-right (15,0), top-left
    //    (0,0) — so image row 0 renders at the top of a side face.
    let mut corner_tile = vec![0u8; 16 * 16 * 4];
    let mut set_pixel = |x: usize, y: usize, color: [u8; 4]| {
        let off = (y * 16 + x) * 4;
        corner_tile[off..off + 4].copy_from_slice(&color);
    };
    // Seed all pixels opaque black so alpha is deterministic everywhere.
    for y in 0..16 {
        for x in 0..16 {
            set_pixel(x, y, [0, 0, 0, 255]);
        }
    }
    set_pixel(0, 0, [255, 0, 0, 255]);
    set_pixel(15, 0, [0, 255, 0, 255]);
    set_pixel(15, 15, [0, 0, 255, 255]);
    set_pixel(0, 15, [255, 255, 255, 255]);
    renderer
        .upload_terrain_atlas(16, 16, &corner_tile)
        .map_err(|e| format!("corner atlas upload: {e}"))?;

    let expectations = [
        (0u8, "white", [true, true, true]),
        (1, "blue", [false, false, true]),
        (2, "green", [false, true, false]),
        (3, "red", [true, false, false]),
    ];
    for (corner, name, channels) in expectations {
        renderer.upload_chunk_meshes(&[constant_corner_quad(0, corner)]);
        let frame = renderer
            .render_and_capture()
            .map_err(|e| format!("corner {corner} capture: {e}"))?;
        let px = center_pixel(&frame);
        for (channel, expected_high) in channels.into_iter().enumerate() {
            if expected_high {
                assert!(
                    px[channel] > 200,
                    "uv_corner {corner} ({name}) channel {channel} should be high, got {px:?}"
                );
            } else {
                assert!(
                    px[channel] < 50,
                    "uv_corner {corner} ({name}) channel {channel} should be low, got {px:?}"
                );
            }
        }
    }

    // 6. UV crop modes sample the selected sub-rectangle of a tile: a
    //    4-quadrant tile (TL red, TR green, BL blue, BR white) proves u/v
    //    crop modes 1 (first half) and 0 (full) select the right quadrants.
    let mut quadrant_tile = vec![0u8; 16 * 16 * 4];
    for y in 0..16usize {
        for x in 0..16usize {
            let color = match (x < 8, y < 8) {
                (true, true) => [255, 0, 0, 255],
                (false, true) => [0, 255, 0, 255],
                (true, false) => [0, 0, 255, 255],
                (false, false) => [255, 255, 255, 255],
            };
            let off = (y * 16 + x) * 4;
            quadrant_tile[off..off + 4].copy_from_slice(&color);
        }
    }
    renderer
        .upload_terrain_atlas(16, 16, &quadrant_tile)
        .map_err(|e| format!("quadrant atlas upload: {e}"))?;
    for (u_crop, v_crop, name, channels) in [
        (0u8, 0u8, "full BR white", [true, true, true]),
        (1, 0, "u-first BL blue", [false, false, true]),
        (0, 1, "v-first TR green", [false, true, false]),
        (1, 1, "u+v-first TL red", [true, false, false]),
    ] {
        renderer.upload_chunk_meshes(&[quad_with_crops(0, u_crop, v_crop)]);
        let frame = renderer
            .render_and_capture()
            .map_err(|e| format!("uv crop {name} capture: {e}"))?;
        let px = center_pixel(&frame);
        for (channel, expected_high) in channels.into_iter().enumerate() {
            if expected_high {
                assert!(
                    px[channel] > 150,
                    "uv crop {name} channel {channel} should be high, got {px:?}"
                );
            } else {
                assert!(
                    px[channel] < 80,
                    "uv crop {name} channel {channel} should be low, got {px:?}"
                );
            }
        }
    }

    // 6b. Glyph crop modes 7 (v = rows 6..16) and 8 (u = cols 7..9) sample the
    //     torch/lever glyph region on every part of the face; the full-tile
    //     mode on the same patterned tile reaches the red surround at the
    //     sampled edge points.
    let mut glyph_tile = vec![0u8; 16 * 16 * 4];
    for y in 0..16usize {
        for x in 0..16usize {
            let color = if (7..9).contains(&x) && (6..16).contains(&y) {
                [0, 255, 0, 255]
            } else {
                [255, 0, 0, 255]
            };
            let off = (y * 16 + x) * 4;
            glyph_tile[off..off + 4].copy_from_slice(&color);
        }
    }
    renderer
        .upload_terrain_atlas(16, 16, &glyph_tile)
        .map_err(|e| format!("glyph atlas upload: {e}"))?;
    renderer.upload_chunk_meshes(&[quad_with_crops(0, 8, 7)]);
    let glyph = renderer
        .render_and_capture()
        .map_err(|e| format!("glyph crop capture: {e}"))?;
    for (x, y, point) in [
        (glyph.width / 2, glyph.height / 2, "center"),
        (glyph.width / 2 - glyph.width / 10, glyph.height / 2, "left"),
        (
            glyph.width / 2 + glyph.width / 10,
            glyph.height / 2,
            "right",
        ),
        (glyph.width / 2, glyph.height / 2 - glyph.width / 10, "top"),
        (
            glyph.width / 2,
            glyph.height / 2 + glyph.width / 10,
            "bottom",
        ),
    ] {
        let px = pixel_at(&glyph, x, y);
        assert!(
            px[1] > 120 && px[0] < 80 && px[2] < 80,
            "glyph crop {point} should be green, got {px:?}"
        );
    }
    renderer.upload_chunk_meshes(&[quad_with_crops(0, 0, 0)]);
    let full = renderer
        .render_and_capture()
        .map_err(|e| format!("full crop capture: {e}"))?;
    for (x, y, point) in [
        (full.width / 2 - full.width / 10, full.height / 2, "left"),
        (full.width / 2, full.height / 2 - full.width / 10, "top"),
    ] {
        let px = pixel_at(&full, x, y);
        assert!(
            px[0] > 120 && px[1] < 80 && px[2] < 80,
            "full crop {point} should be red, got {px:?}"
        );
    }
    // 7. The fallback atlas builder's block lookup used by callers.
    assert_eq!(tile_index_for_block("minecraft:stone"), TILE_STONE);

    Ok(17)
}

#[test]
fn terrain_atlas_fallback_custom_upload_and_uv_corner_sampling() {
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
        width: 96,
        height: 96,
        window: None,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("test event loop must run");
    match harness.result {
        Some(Ok(rendered_frames)) => assert_eq!(rendered_frames, 17),
        Some(Err(e)) => panic!("atlas scenario failed: {e}"),
        None => panic!("harness never ran its scenario"),
    }
}
