//! Terrain atlas sampling integration tests (`IMPL-013`).
//!
//! Proves on a real GPU that the chunk shader's `uv_corner` /
//! `texture_layer_id` decode selects the correct atlas tile and quadrant:
//!
//! 1. A headless (no window) render of two full-screen quads bound to a
//!    two-tile atlas: the left half of the frame must show tile 0's color and
//!    the right half tile 1's color (`texture_layer_id` selection).
//! 2. A headless render of one full-screen quad bound to a tile whose four
//!    quadrants have distinct colors: each screen quadrant must show the
//!    matching tile quadrant (`uv_corner` selection + `v` orientation).
//! 3. The real windowed [`bol_render::Renderer`] path: `upload_terrain_atlas`
//!    replaces the white placeholder, and a two-tile mesh renders visibly
//!    red/green pixels instead of white.
//!
//! Lives in its own integration-test binary because the windowed test needs
//! the process' single allowed winit `EventLoop` (see `EV-022`).

use std::sync::Arc;

use bol_assets::fallback::RgbaTile;
use bol_mesh::vertex::{Face, PackedChunkVertex};
use bol_render::atlas::{PackedAtlas, pack_atlas_rgba8};
use bol_render::camera::CameraUniform;
use bol_render::pipeline::ChunkPipeline;
use bol_render::renderer::Renderer;
use bol_render::texture::{create_color_target, create_depth_texture, upload_atlas_rgba8};
use bytemuck::bytes_of;
use glam::Vec3;
use wgpu::util::DeviceExt;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

/// Capture size for the headless tests (width 64 keeps readback rows
/// 256-byte aligned: 64 px * 4 B = 256 B).
const W: u32 = 64;
const H: u32 = 64;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

/// Requests a real device/queue via the crate's public ADR-0004 selection
/// policy. Returns `None` (skip, never fail) on hosts with no adapter.
fn request_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = bol_render::enumerate_adapters(&instance);
    let summaries: Vec<_> = adapters.iter().map(|(_, s)| *s).collect();
    let best = bol_render::select_best_adapter(&summaries)?;
    let (adapter, _) = adapters.into_iter().find(|(_, s)| *s == best)?;
    match bol_render::device::request_device(&adapter, "bol-render terrain atlas test device") {
        Ok(device_queue) => Some(device_queue),
        Err(e) => {
            eprintln!("skipping: adapter present but device request failed: {e}");
            None
        }
    }
}

/// A screen-space quad: `(x0, y0)` = bottom-left, `(x1, y1)` = top-right in
/// world coordinates, with `texture_layer` bound to every vertex. Corners
/// are emitted in the mesher's order 0..3 = bottom-left, bottom-right,
/// top-right, top-left (`uv_corner` semantics).
struct Quad {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    texture_layer: u16,
}

impl Quad {
    fn vertices(&self) -> Vec<PackedChunkVertex> {
        let v = |x: f32, y: f32, uv_corner: u8| {
            PackedChunkVertex::pack(
                x.round() as u8,
                y.round() as u8,
                0,
                Face::South,
                3,
                uv_corner,
                15,
                15,
                self.texture_layer,
                0,
                [255, 255, 255],
            )
        };
        vec![
            v(self.x0, self.y0, 0),
            v(self.x1, self.y0, 1),
            v(self.x1, self.y1, 2),
            v(self.x0, self.y1, 3),
        ]
    }
}

fn quad_bytes(quads: &[Quad]) -> (Vec<u8>, Vec<u8>, u32) {
    let mut vertex_bytes = Vec::new();
    let mut indices = Vec::new();
    for quad in quads {
        let base = indices.len() as u32;
        for vertex in quad.vertices() {
            vertex_bytes.extend_from_slice(&vertex.word0.to_le_bytes());
            vertex_bytes.extend_from_slice(&vertex.word1.to_le_bytes());
            vertex_bytes.extend_from_slice(&vertex.word2.to_le_bytes());
        }
        indices.extend([base, base + 1, base + 2, base + 2, base + 3, base]);
    }
    let mut index_bytes = Vec::with_capacity(indices.len() * 4);
    for index in indices {
        index_bytes.extend_from_slice(&index.to_le_bytes());
    }
    (vertex_bytes, index_bytes, indices.len() as u32)
}

/// Renders `quads` through the real [`ChunkPipeline`] + chunk shader into an
/// offscreen `Rgba8Unorm` target with an identity `view_proj` (world coords
/// `0..=16` map linearly onto NDC) and the given atlas bound, then reads the
/// frame back as tightly packed RGBA8 bytes. Returns `None` (skip) without a
/// GPU.
fn render_quads_headless(atlas: &PackedAtlas, quads: &[Quad]) -> Option<Vec<u8>> {
    let (device, queue) = request_gpu()?;
    let pipeline =
        ChunkPipeline::new(&device, wgpu::TextureFormat::Rgba8Unorm).expect("pipeline must build");

    let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("test camera"),
        contents: bytes_of(&CameraUniform::identity()),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let params: [f32; 4] = [
        f32::from(atlas.tiles_per_row),
        f32::from(atlas.tile_size),
        0.0,
        0.0,
    ];
    let atlas_params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("test atlas params"),
        contents: bytes_of(&params),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let camera_bind_group =
        pipeline.create_camera_bind_group(&device, &camera_buffer, &atlas_params_buffer);

    let atlas_texture = upload_atlas_rgba8(
        &device,
        &queue,
        "test atlas",
        atlas.width,
        atlas.height,
        &atlas.rgba,
    )
    .expect("valid atlas must upload");
    let sampler = atlas_texture
        .sampler
        .as_ref()
        .expect("atlas texture must have a sampler");
    let texture_bind_group =
        pipeline.create_texture_bind_group(&device, &atlas_texture.view, sampler);

    let (vertex_bytes, index_bytes, index_count) = quad_bytes(quads);
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("test vertices"),
        contents: &vertex_bytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("test indices"),
        contents: &index_bytes,
        usage: wgpu::BufferUsages::INDEX,
    });

    let color = create_color_target(&device, wgpu::TextureFormat::Rgba8Unorm, W, H);
    let depth = create_depth_texture(&device, W, H);

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("test atlas encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test atlas pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, &camera_bind_group, &[]);
        pass.set_bind_group(1, &texture_bind_group, &[]);
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..index_count, 0, 0..1);
    }

    // 64 px * 4 B rows are already 256-byte aligned; no padding to strip.
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test atlas readback"),
        size: u64::from(W * H * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: Some(H),
            },
        },
        wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result.expect("readback map must succeed"))
            .expect("channel must stay open");
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("device poll must succeed");
    rx.recv().expect("map callback must fire");
    let pixels = slice
        .get_mapped_range()
        .expect("mapping must succeed")
        .to_vec();
    readback.unmap();
    Some(pixels)
}

fn pixel_at(frame: &[u8], x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * W + x) * 4) as usize;
    [frame[idx], frame[idx + 1], frame[idx + 2], frame[idx + 3]]
}

fn is_colored(pixel: [u8; 4], channel: usize) -> bool {
    pixel[3] == 255
        && pixel[channel] > 200
        && pixel[(channel + 1) % 3] < 60
        && pixel[(channel + 2) % 3] < 60
}

/// 16x16 tile whose four 8x8 quadrants are red (top-left), green (top-right),
/// blue (bottom-left), yellow (bottom-right) -- `v = 0` is the top row of the
/// image data, matching the shader's texture-space convention.
fn quadrant_tile() -> RgbaTile {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let color = match (x >= 8, y >= 8) {
                (false, false) => [255, 0, 0, 255],   // top-left
                (true, false) => [0, 255, 0, 255],    // top-right
                (false, true) => [0, 0, 255, 255],    // bottom-left
                (true, true) => [255, 255, 0, 255],   // bottom-right
            };
            pixels.extend_from_slice(&color);
        }
    }
    RgbaTile { pixels }
}

#[test]
fn chunk_shader_texture_layer_id_selects_the_correct_atlas_tile() {
    let Some(frame) = render_quads_headless(
        // Tile 0 = solid red, tile 1 = solid green on a 2x1-tile grid.
        &pack_atlas_rgba8(
            &[RgbaTile::solid([255, 0, 0, 255]), RgbaTile::solid([0, 255, 0, 255])],
            16,
        )
        .expect("two solid tiles must pack"),
        &[
            Quad {
                x0: 0,
                y0: 0,
                x1: 8,
                y1: 16,
                texture_layer: 0,
            },
            Quad {
                x0: 8,
                y0: 0,
                x1: 16,
                y1: 16,
                texture_layer: 1,
            },
        ],
    ) else {
        eprintln!("skipping: no wgpu adapter available in this environment");
        return;
    };

    // Screen-left quarter center is inside the layer-0 quad: red.
    assert!(
        is_colored(pixel_at(&frame, W / 8, H / 2), 0),
        "left quad must sample tile 0 (red), got {:?}",
        pixel_at(&frame, W / 8, H / 2)
    );
    // Screen-right quarter center is inside the layer-1 quad: green.
    assert!(
        is_colored(pixel_at(&frame, 7 * W / 8, H / 2), 1),
        "right quad must sample tile 1 (green), got {:?}",
        pixel_at(&frame, 7 * W / 8, H / 2)
    );
    // The two halves must actually be distinguishable from each other.
    let left = pixel_at(&frame, W / 8, H / 2);
    let right = pixel_at(&frame, 7 * W / 8, H / 2);
    assert_ne!(left, right, "distinct tiles must render distinct pixels");
}

#[test]
fn chunk_shader_uv_corner_selects_the_correct_tile_quadrant() {
    let atlas = pack_atlas_rgba8(&[quadrant_tile()], 16).expect("one tile must pack");
    let Some(frame) = render_quads_headless(
        &atlas,
        &[Quad {
            x0: 0,
            y0: 0,
            x1: 16,
            y1: 16,
            texture_layer: 0,
        }],
    ) else {
        eprintln!("skipping: no wgpu adapter available in this environment");
        return;
    };

    // Screen upper-left quadrant center <- tile top-left quadrant (red).
    let tl = pixel_at(&frame, W / 4, H / 4);
    // Screen upper-right <- tile top-right (green).
    let tr = pixel_at(&frame, 3 * W / 4, H / 4);
    // Screen lower-left <- tile bottom-left (blue).
    let bl = pixel_at(&frame, W / 4, 3 * H / 4);
    // Screen lower-right <- tile bottom-right (yellow: r and g high, b low).
    let br = pixel_at(&frame, 3 * W / 4, 3 * H / 4);

    assert!(
        is_colored(tl, 0),
        "screen top-left must sample the tile's top-left quadrant, got {tl:?}"
    );
    assert!(
        is_colored(tr, 1),
        "screen top-right must sample the tile's top-right quadrant, got {tr:?}"
    );
    assert!(
        is_colored(bl, 2),
        "screen bottom-left must sample the tile's bottom-left quadrant, got {bl:?}"
    );
    assert!(
        br[0] > 200 && br[1] > 200 && br[2] < 60 && br[3] == 255,
        "screen bottom-right must sample the tile's bottom-right quadrant, got {br:?}"
    );
    // All four quadrants must be mutually distinguishable.
    assert_ne!(tl, tr);
    assert_ne!(tl, bl);
    assert_ne!(tr, br);
}

struct AtlasHarness {
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    result: Option<Result<(), String>>,
}

impl ApplicationHandler for AtlasHarness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("bol-render terrain atlas test window")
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
        self.result = Some(drive_atlas_renderer(&mut renderer));
        event_loop.exit();
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

/// Two quads (stone-left / grass-right analogues using solid red/green tiles)
/// viewed by the real window camera; proves `upload_terrain_atlas` replaces
/// the white placeholder on the live render path.
fn drive_atlas_renderer(renderer: &mut Renderer) -> Result<(), String> {
    // Before upload: the built-in 1x1 white placeholder is bound.
    assert_eq!(renderer.terrain_atlas_info(), (1, 1));

    let atlas = pack_atlas_rgba8(
        &[RgbaTile::solid([255, 0, 0, 255]), RgbaTile::solid([0, 255, 0, 255])],
        16,
    )
    .map_err(|e| format!("atlas pack: {e}"))?;
    renderer
        .upload_terrain_atlas(&atlas)
        .map_err(|e| format!("atlas upload: {e}"))?;
    assert_eq!(renderer.terrain_atlas_info(), (2, 16));

    let v = |x: u8, y: u8, uv: u8, layer: u16| {
        PackedChunkVertex::pack(x, y, 0, Face::South, 3, uv, 15, 15, layer, 0, [255, 255, 255])
    };
    let left = bol_mesh::mesher::MeshBuffer {
        vertices: vec![v(0, 4, 0, 0), v(7, 4, 1, 0), v(7, 12, 2, 0), v(0, 12, 3, 0)],
        indices: vec![0, 1, 2, 2, 3, 0],
    };
    let right = bol_mesh::mesher::MeshBuffer {
        vertices: vec![v(9, 4, 0, 1), v(16, 4, 1, 1), v(16, 12, 2, 1), v(9, 12, 3, 1)],
        indices: vec![0, 1, 2, 2, 3, 0],
    };
    assert_eq!(renderer.upload_chunk_meshes(&[left, right]), 2);

    let mut camera = *renderer.camera();
    camera.position = Vec3::new(8.0, 8.0, 24.0);
    renderer.update_camera(&camera);
    let frame = renderer
        .render_and_capture()
        .map_err(|e| format!("atlas capture: {e}"))?;

    let mut red = 0u32;
    let mut green = 0u32;
    let mut white = 0u32;
    for px in frame.pixels.chunks_exact(4) {
        let (r, g, b) = (px[0], px[1], px[2]);
        if r > 200 && g < 60 && b < 60 {
            red += 1;
        } else if g > 200 && r < 60 && b < 60 {
            green += 1;
        } else if r > 200 && g > 200 && b > 200 {
            white += 1;
        }
    }
    assert!(
        red > 50 && green > 50,
        "both atlas tiles must be visibly rendered (red={red}, green={green})"
    );
    assert!(
        white == 0,
        "the white placeholder must be fully replaced by the atlas (white={white})"
    );

    // A second render keeps sampling the same atlas (bind group persists).
    let frame2 = renderer
        .render_and_capture()
        .map_err(|e| format!("second capture: {e}"))?;
    let mut red2 = 0u32;
    let mut green2 = 0u32;
    for px in frame2.pixels.chunks_exact(4) {
        let (r, g, b) = (px[0], px[1], px[2]);
        if r > 200 && g < 60 && b < 60 {
            red2 += 1;
        } else if g > 200 && r < 60 && b < 60 {
            green2 += 1;
        }
    }
    assert!(
        red2 > 50 && green2 > 50,
        "the atlas bind group must persist across frames (red={red2}, green={green2})"
    );
    Ok(())
}

#[test]
fn renderer_upload_terrain_atlas_drives_real_tile_colors_on_window() {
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
    let mut harness = AtlasHarness {
        width: 80,
        height: 60,
        window: None,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .expect("test event loop must run");
    match harness.result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("terrain atlas window scenario failed: {e}"),
        None => panic!("harness never ran its scenario"),
    }
}
