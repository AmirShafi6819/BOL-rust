//! Real-window smoke test for the `bol-client` binary (`IMPL-014`).
//!
//! Spawns the built binary as a child process (winit 0.30 allows one
//! `EventLoop` per process, so this stays isolated from other test binaries)
//! with `--frames 3` and checks that it renders real frames on a real window
//! and exits successfully. Skips cleanly on headless machines (CI) where no
//! display server is available.

use std::process::Command;

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
}

#[test]
fn client_binary_renders_frames_on_real_window_and_exits() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--frames", "3"])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bol-client --frames 3 failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("rendered 3 frame(s)"),
        "expected frame summary in stdout, got:\n{stdout}"
    );
    assert!(
        stdout.contains("adapter="),
        "expected renderer adapter log in stdout, got:\n{stdout}"
    );
    assert!(
        stdout.contains("meshes=27"),
        "expected 9 placed subchunks x 3 pass buckets = 27 meshes, got:\n{stdout}"
    );
    assert!(
        stdout.contains("9 placed subchunks 3x1x3"),
        "expected placed multi-subchunk scene log, got:\n{stdout}"
    );
    assert!(
        stdout.contains("opaque=9 cutout=9 translucent=9"),
        "expected per-pass bucket counts for the scene, got:\n{stdout}"
    );
    let culling_line = stdout
        .lines()
        .find(|line| line.contains("frame 1 frustum culling:"))
        .unwrap_or_else(|| panic!("expected first-frame frustum culling log, got:\n{stdout}"));
    assert!(
        culling_line.contains("drew ") && culling_line.contains("culled)"),
        "expected drawn/culled counts, got: {culling_line}"
    );
    assert!(
        !culling_line.contains("(0 culled)"),
        "chunks behind the initial camera must be culled, got: {culling_line}"
    );
}

#[test]
fn client_binary_help_and_bad_args_need_no_window() {
    let help = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--help")
        .output()
        .expect("bol-client binary must spawn");
    assert!(help.status.success());
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    assert!(help_stdout.contains("usage: bol-client [--frames N]"));

    let bad = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--frames")
        .output()
        .expect("bol-client binary must spawn");
    assert!(!bad.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad_stderr.contains("--frames requires a frame count"),
        "expected usage error, got:\n{bad_stderr}"
    );
}

#[test]
fn client_binary_rejects_missing_pack_dir_with_clear_error() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // The pack is loaded after renderer init, so this needs a display; it
    // must fail with the asset error surfaced through `ClientError::Assets`
    // and never render frames.
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--frames", "1", "--pack-dir", "/nonexistent-bol-pack-dir"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !output.status.success(),
        "missing pack directory must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("pack assets failed"),
        "expected ClientError::Assets report, got:\n{stderr}"
    );
    assert!(
        stderr.contains("unreadable"),
        "expected the underlying directory failure, got:\n{stderr}"
    );
}
