//! Single-frame smoke API integration test (separate process because winit
//! 0.30 allows only one event loop per process; see `window_smoke.rs`).

use bol_render::window::{WindowRenderError, render_one_frame_with_options};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

#[test]
fn render_one_frame_opens_a_real_window_and_reads_back_pixels() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    const W: u32 = 64;
    const H: u32 = 64;
    let frame = match render_one_frame_with_options(W, H, true) {
        Ok(f) => f,
        Err(WindowRenderError::EventLoop(e)) => {
            eprintln!("event loop unavailable ({e}); skipping");
            return;
        }
        Err(e) => panic!("render_one_frame_with_options failed: {e}"),
    };
    assert_eq!((frame.width, frame.height), (W, H));
    assert_eq!(frame.pixels.len(), (W * H * 4) as usize);
    let corner = &frame.pixels[0..4];
    assert!(
        corner[0] < 10 && corner[1] < 10 && corner[2] < 10,
        "expected clear color at top-left corner, got {corner:?}"
    );
}
