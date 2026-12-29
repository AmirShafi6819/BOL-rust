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
        stdout.contains("meshes=1"),
        "expected one uploaded demo subchunk mesh, got:\n{stdout}"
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
fn client_binary_capture_proves_visible_geometry_in_the_final_frame() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // Small window keeps the readback cheap; --frames bounds the run;
    // --capture reads the final frame back so the test can assert the demo
    // scene is *visibly* rendered (frame center brighter than the cleared
    // corner) rather than only that the loop spun N times.
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--frames",
            "3",
            "--width",
            "96",
            "--height",
            "96",
            "--capture",
        ])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bol-client --frames 3 --capture failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("frame time:"),
        "expected fps/frame-time summary, got:\n{stdout}"
    );
    // "bol-client: captured frame {w}x{h}: center_brightness={c} corner_brightness={k}"
    let capture_line = stdout
        .lines()
        .find(|line| line.contains("captured frame"))
        .unwrap_or_else(|| panic!("missing capture diagnostic line:\n{stdout}"));
    let numbers: Vec<u64> = capture_line
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().expect("capture numbers are integers"))
        .collect();
    assert_eq!(numbers.len(), 4, "capture line: {capture_line}");
    let [.., center, corner] = numbers[..] else {
        unreachable!("already asserted four numbers");
    };
    assert!(
        center > corner,
        "demo scene must be visible at the frame center (center={center}, \
         corner={corner}); all-black frames would fail this assertion:\n{stdout}"
    );
}

#[test]
fn client_binary_rejects_bad_window_flags_headlessly() {
    for args in [
        vec!["--width"],
        vec!["--width", "0"],
        vec!["--height", "abc"],
        vec!["--capture", "--nope"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
            .args(&args)
            .output()
            .expect("bol-client binary must spawn");
        assert!(
            !output.status.success(),
            "args {args:?} must be rejected (stdout={})",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
