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

fn assert_no_client_stderr(stderr: &str, context: &str) {
    let unexpected: Vec<&str> = stderr
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty()
                && !(trimmed.starts_with("TU: error:") && trimmed.contains("failed to open device"))
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "{context}: expected no client stderr, got:\n{stderr}"
    );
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
        stdout.contains("bol-client: sky: clear=(0.47, 0.65, 0.91) fog=48..160 blocks"),
        "expected sky/fog configuration log in stdout, got:\n{stdout}"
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
    assert!(help_stdout.contains("--server ADDR"));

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

    let missing_file = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--pack-file")
        .output()
        .expect("bol-client binary must spawn");
    assert!(!missing_file.status.success());
    let file_stderr = String::from_utf8_lossy(&missing_file.stderr);
    assert!(
        file_stderr.contains("--pack-file requires an archive path"),
        "expected --pack-file usage error, got:\n{file_stderr}"
    );
    let missing_cache = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--pack-cache-dir")
        .output()
        .expect("bol-client binary must spawn");
    assert!(!missing_cache.status.success());
    let cache_stderr = String::from_utf8_lossy(&missing_cache.stderr);
    assert!(
        cache_stderr.contains("--pack-cache-dir requires a directory"),
        "expected --pack-cache-dir usage error, got:\n{cache_stderr}"
    );
    let bad_server = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--server", "localhost"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !bad_server.status.success(),
        "server without port must fail"
    );
    let bad_server_stderr = String::from_utf8_lossy(&bad_server.stderr);
    assert!(
        bad_server_stderr.contains("expected host:port"),
        "expected --server usage error, got:\n{bad_server_stderr}"
    );

    let orphan_username = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--username", "Alice"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !orphan_username.status.success(),
        "--username without --server must fail"
    );
    let orphan_stderr = String::from_utf8_lossy(&orphan_username.stderr);
    assert!(
        orphan_stderr.contains("--username requires --server"),
        "expected --username usage error, got:\n{orphan_stderr}"
    );

    let orphan_online = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .arg("--online")
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !orphan_online.status.success(),
        "--online without --server must fail"
    );
    let orphan_online_stderr = String::from_utf8_lossy(&orphan_online.stderr);
    assert!(
        orphan_online_stderr.contains("--online requires --server"),
        "expected --online usage error, got:\n{orphan_online_stderr}"
    );

    let online_username_conflict = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--online",
            "--username",
            "Alice",
            "--server",
            "127.0.0.1:19132",
        ])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !online_username_conflict.status.success(),
        "--online with --username must fail"
    );
    let conflict_stderr = String::from_utf8_lossy(&online_username_conflict.stderr);
    assert!(
        conflict_stderr.contains("--username cannot be used with --online"),
        "expected online/username conflict error, got:\n{conflict_stderr}"
    );

    for flag in ["--pack-dir", "--pack-file"] {
        let empty = Command::new(env!("CARGO_BIN_EXE_bol-client"))
            .args([flag, ""])
            .output()
            .expect("bol-client binary must spawn");
        assert!(!empty.status.success(), "empty {flag} must be rejected");
        let empty_stderr = String::from_utf8_lossy(&empty.stderr);
        assert!(
            empty_stderr.contains("non-empty path"),
            "expected empty-path error for {flag}, got:\n{empty_stderr}"
        );
    }
}

#[test]
fn client_binary_capture_proves_visible_geometry_in_the_final_frame() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    // Small window keeps the readback cheap; --frames bounds the run;
    // --capture reads the final frame back so the test can assert the demo
    // scene contains geometry with color variation beyond a uniform
    // clear color.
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
    let varied = stdout
        .lines()
        .find_map(|line| line.strip_prefix("bol-client: pixels differing from corner="))
        .expect("RGB variation diagnostic")
        .parse::<usize>()
        .unwrap();
    assert!(varied > 0, "uniform color in captured demo frame: {stdout}");
    // The current 3x1x3 world-placed demo scene fills the viewport at this
    // framing, so both probes are lit rather than a black cleared corner;
    // non-black samples still fail if rendering produces a blank frame.
    assert!(
        center > 0 && corner > 0,
        "demo scene must be visible in the captured frame (center={center}, \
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

struct TempGameDir {
    root: std::path::PathBuf,
}

impl TempGameDir {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-client-game-dir-smoke-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("resource_packs/vanilla/textures/blocks"))
            .expect("create temp game dir");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create game dir parent");
        }
        std::fs::write(path, bytes).expect("write temp game file");
    }
}

impl Drop for TempGameDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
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
    // A valid pack with an empty texture map and a valid manifest.json loads,
    // logs manifest metadata, and falls back all 11 catalog tiles to
    // clean-room procedural tiles.
    let valid = TempPackDir::new("valid");
    valid.write("textures/terrain_texture.json", br#"{"texture_data":{}}"#);
    valid.write(
        "manifest.json",
        br#"{
            "format_version": 2,
            "header": {
                "name": "BOL Smoke Pack",
                "description": "smoke fixture",
                "uuid": "11111111-1111-1111-1111-111111111111",
                "version": [1, 2, 3]
            },
            "modules": [{
                "type": "resources",
                "uuid": "22222222-2222-2222-2222-222222222222",
                "version": [1, 2, 3]
            }]
        }"#,
    );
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
        stdout.contains("pack atlas from "),
        "expected pack atlas log in stdout, got:\n{stdout}"
    );
    assert!(
        stdout.contains("pack layer 1: dir") && stdout.contains("2 file(s)"),
        "expected layer entry count to include manifest.json, got:\n{stdout}"
    );
    assert!(
        stdout.contains(
            "bol-client: pack layer 1 manifest: \"BOL Smoke Pack\" version=1.2.3 (format_version=2, uuid=11111111-1111-1111-1111-111111111111, resources=true)"
        ),
        "expected parsed manifest metadata log, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 tile(s) from pack, 12 fallback tile(s)"),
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

    // A malformed manifest.json aborts at layer load time with a clear error.
    let bad_manifest = TempPackDir::new("bad-manifest");
    bad_manifest.write("textures/terrain_texture.json", br#"{"texture_data":{}}"#);
    bad_manifest.write("manifest.json", b"{broken manifest");
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-dir"])
        .arg(&bad_manifest.root)
        .args(["--frames", "1"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !output.status.success(),
        "malformed manifest must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("asset pack error:") && stderr.contains("JSON"),
        "expected clear manifest parse error on stderr, got:\n{stderr}"
    );

    // A valid JSON manifest without a resources module is rejected too.
    let data_only = TempPackDir::new("data-only-manifest");
    data_only.write("textures/terrain_texture.json", br#"{"texture_data":{}}"#);
    data_only.write(
        "manifest.json",
        br#"{
            "format_version": 2,
            "header": {
                "name": "Data Only",
                "uuid": "11111111-1111-1111-1111-111111111111",
                "version": [1, 0, 0]
            },
            "modules": [{
                "type": "data",
                "uuid": "22222222-2222-2222-2222-222222222222",
                "version": [1, 0, 0]
            }]
        }"#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-dir"])
        .arg(&data_only.root)
        .args(["--frames", "1"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !output.status.success(),
        "non-resource manifest must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("asset pack error:") && stderr.contains("resources"),
        "expected clear non-resource manifest error on stderr, got:\n{stderr}"
    );

    // Repeatable --pack-dir: both layers are indexed in command-line priority
    // order (first flag highest), and the top layer's terrain JSON is used.
    let top = TempPackDir::new("top-layer");
    top.write(
        "textures/terrain_texture.json",
        br#"{"texture_data":{"stone":{"textures":"textures/blocks/stone"}}}"#,
    );
    let lower = TempPackDir::new("lower-layer");
    lower.write("textures/terrain_texture.json", br#"{"texture_data":{}}"#);
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-dir"])
        .arg(&top.root)
        .args(["--pack-dir"])
        .arg(&lower.root)
        .args(["--frames", "2"])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "layered --pack-dir failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("pack layer 1: dir") && stdout.contains("pack layer 2: dir"),
        "expected per-layer logs in priority order, got:\n{stdout}"
    );
    assert!(
        stdout.contains("pack atlas from 2 layer(s)"),
        "expected layered atlas log, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 tile(s) from pack, 12 fallback tile(s)"),
        "expected top-layer JSON with missing PNG to fall back all tiles, got:\n{stdout}"
    );

    // --pack-file: in-memory STORE zip archive with terrain_texture.json.
    let archive_dir = TempPackDir::new("archive-file");
    let archive_path = archive_dir.root.join("pack.mcpack");
    let zip_bytes = store_zip(&[
        ("textures/terrain_texture.json", br#"{"texture_data":{}}"#),
        (
            "manifest.json",
            br#"{
                "format_version": 2,
                "header": {
                    "name": "BOL Archive Pack",
                    "uuid": "33333333-3333-3333-3333-333333333333",
                    "version": [2, 0, 1]
                },
                "modules": [{
                    "type": "resources",
                    "uuid": "44444444-4444-4444-4444-444444444444",
                    "version": [2, 0, 1]
                }]
            }"#,
        ),
    ]);
    std::fs::write(&archive_path, &zip_bytes).expect("write synthetic mcpack");
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-file"])
        .arg(&archive_path)
        .args(["--frames", "2"])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bol-client --pack-file failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(
        stdout.contains("pack layer 1: archive") && stdout.contains("2 file(s)"),
        "expected archive layer log with manifest counted, got:\n{stdout}"
    );
    assert!(
        stdout.contains(
            "bol-client: pack layer 1 manifest: \"BOL Archive Pack\" version=2.0.1 (format_version=2, uuid=33333333-3333-3333-3333-333333333333, resources=true)"
        ),
        "expected archive manifest log, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 tile(s) from pack, 12 fallback tile(s)"),
        "expected archive terrain JSON to load with all fallback tiles, got:\n{stdout}"
    );

    // Malformed archive is rejected with a clear asset-pack error.
    let bad_archive = archive_dir.root.join("bad.mcpack");
    std::fs::write(&bad_archive, b"not a zip archive").expect("write bad archive");
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--pack-file"])
        .arg(&bad_archive)
        .args(["--frames", "1"])
        .output()
        .expect("bol-client binary must spawn");
    assert!(
        !output.status.success(),
        "malformed archive must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("asset pack error:") && stderr.contains("archive"),
        "expected clear archive error on stderr, got:\n{stderr}"
    );
}

#[test]
fn client_game_data_layers_cli_pack_into_dynamic_atlas() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let game = TempGameDir::new("cli-layer");
    let base = "resource_packs/vanilla";
    game.write(
        &format!("{base}/textures/terrain_texture.json"),
        br#"{
            "texture_name": "atlas.terrain",
            "texture_data": {
                "stone": {"textures": "textures/blocks/stone"}
            }
        }"#,
    );
    game.write(
        &format!("{base}/blocks.json"),
        br#"{
            "format_version": [1, 1, 0],
            "stone": {"textures": "stone"}
        }"#,
    );
    let pack = TempPackDir::new("game-layer");
    pack.write(
        "textures/terrain_texture.json",
        br#"{
            "texture_data": {
                "pack_only": {"textures": "textures/blocks/pack_only"}
            }
        }"#,
    );
    pack.write(
        "blocks.json",
        br#"{
            "minecraft:pack_block": {"textures": "pack_only"}
        }"#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args(["--game-dir"])
        .arg(&game.root)
        .args(["--pack-dir"])
        .arg(&pack.root)
        .args(["--frames", "2"])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bol-client --game-dir --pack-dir failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    for expected in [
        "bol-client: pack layer 1: dir",
        "bol-client: game atlas layered from 1 user layer(s) (highest priority \"dir:",
        "2 layer(s), 2 terrain alias(es), 2 block mapping(s), 1 atlas tile(s) 1024x16 (2 fallback(s))",
        "bol-client: game assets: 2 layer(s), 2 terrain alias(es), 2 block mapping(s), 1 atlas tile(s) 1024x16 (2 fallback(s)) from ",
        "rendered 2 frame(s)",
    ] {
        assert!(
            stdout.contains(expected),
            "missing expected layered dynamic atlas log {expected:?} in stdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    assert!(
        !stdout.contains("pack atlas from "),
        "dynamic game atlas must consume CLI packs instead of uploading the legacy pack atlas:\n{stdout}"
    );
    assert_no_client_stderr(stderr.as_ref(), "layered CLI pack run");
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// Builds a minimal single-disk STORE-only ZIP archive for smoke tests.
fn store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, contents) in entries {
        let offset = out.len() as u32;
        let crc = crc32(contents);
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(contents);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        central.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
