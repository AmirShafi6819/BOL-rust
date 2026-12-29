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

    let missing_pack = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--pack-dir")
        .output()
        .expect("bol-client binary must spawn");
    assert!(!missing_pack.status.success());
    let pack_stderr = String::from_utf8_lossy(&missing_pack.stderr);
    assert!(
        pack_stderr.contains("--pack-dir requires a directory"),
        "expected --pack-dir usage error, got:\n{pack_stderr}"
    );
}

struct TempPackDir {
    root: std::path::PathBuf,
}

impl TempPackDir {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-client-pack-smoke-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("textures")).expect("create temp pack dir");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        std::fs::write(self.root.join(rel), bytes).expect("write temp pack file");
    }
}

impl Drop for TempPackDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn client_pack_dir_option_loads_pack_and_reports_errors() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // A valid pack with an empty texture map loads and falls back all 10
    // catalog tiles to clean-room procedural tiles.
    let valid = TempPackDir::new("valid");
    valid.write("textures/terrain_texture.json", br#"{"texture_data":{}}"#);
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-dir"])
        .arg(&valid.root)
        .args(["--frames", "2"])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bol-client --pack-dir failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("pack atlas: 1 layer(s) [") && stdout.contains("layer(s)"),
        "expected layered pack atlas log in stdout, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 tile(s) from pack, 10 fallback tile(s)"),
        "expected pack/fallback tile counts, got:\n{stdout}"
    );
    assert!(
        stdout.contains("rendered 2 frame(s)"),
        "expected frame summary, got:\n{stdout}"
    );

    // A malformed terrain_texture.json aborts with a clear asset-pack error.
    let invalid = TempPackDir::new("invalid");
    invalid.write("textures/terrain_texture.json", b"{broken json");
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-dir"])
        .arg(&invalid.root)
        .args(["--frames", "1"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(!output.status.success(), "malformed pack must fail the run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("asset pack error:"),
        "expected clear asset pack error on stderr, got:\n{stderr}"
    );
}

#[test]
fn client_pack_file_option_rejects_missing_archive_with_clear_error() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // --pack-file loads a .mcpack/.zip archive fully in memory; a missing
    // archive file must abort with the same clear asset-pack error.
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--pack-file",
            "/nonexistent-bol-pack.mcpack",
            "--frames",
            "1",
        ])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !output.status.success(),
        "missing pack archive must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("asset pack error:"),
        "expected clear asset pack error on stderr, got:\n{stderr}"
    );
    assert!(
        stderr.contains("cannot read pack archive"),
        "expected the underlying archive read failure, got:\n{stderr}"
    );
}
