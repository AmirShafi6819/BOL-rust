//! Window smoke-test harness integration test.
//!
//! winit 0.30 permits only **one** `EventLoop` per process
//! (`EventLoopError::RecreationAttempt`), so windowed tests live in their own
//! integration-test binaries and each binary owns at most one test that drives
//! an event loop. Within that one loop we exercise all smoke scenarios.

use bol_render::window::{CapturedFrame, WindowRenderError, render_frames_with_options};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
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

#[test]
fn window_smoke_harness_renders_lit_quad_and_resizes_between_frames() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    const W: u32 = 64;
    const H: u32 = 64;
    const RESIZED_W: u32 = 96;
    const RESIZED_H: u32 = 48;

    let frames = match render_frames_with_options(W, H, true, 2, Some((RESIZED_W, RESIZED_H))) {
        Ok(f) => f,
        Err(WindowRenderError::EventLoop(e)) => {
            eprintln!("event loop unavailable ({e}); skipping");
            return;
        }
        Err(e) => panic!("render_frames_with_options failed: {e}"),
    };

    assert_eq!(frames.len(), 2);

    let first = &frames[0];
    assert_eq!((first.width, first.height), (W, H));
    assert_eq!(first.pixels.len(), (W * H * 4) as usize);
    assert!(
        corner_brightness(first) < 10,
        "expected clear color at top-left corner, got {}",
        corner_brightness(first)
    );
    assert!(
        center_brightness(first) > corner_brightness(first),
        "expected lit quad brighter than background: center={} corner={}",
        center_brightness(first),
        corner_brightness(first)
    );

    let second = &frames[1];
    assert_eq!(
        (second.width, second.height),
        (RESIZED_W, RESIZED_H),
        "second frame must reflect resized dimensions"
    );
    assert_eq!(second.pixels.len(), (RESIZED_W * RESIZED_H * 4) as usize);
    assert!(
        center_brightness(second) > corner_brightness(second),
        "expected quad still visible after resize: center={} corner={}",
        center_brightness(second),
        corner_brightness(second)
    );
}
