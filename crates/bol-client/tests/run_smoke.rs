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
        stdout.contains("chunks=9"),
        "expected the 3x1x3 demo world grid, got:\n{stdout}"
    );
    assert!(
        stdout.contains("meshes=27"),
        "expected 9 placed chunks x 3 material-pass meshes, got:\n{stdout}"
    );
    assert!(
        stdout.contains("frustum-culled"),
        "expected frustum draw/cull stats in the frame summary, got:\n{stdout}"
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
