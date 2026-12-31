//! Real-window smoke test for the offline server connection flow (`M1-004`).
//!
//! Spawns the built `bol-client` binary with `--server` pointed at the
//! `bol-session` loopback fake Bedrock server, lets it reach `Playing`, stay
//! connected for a fixed duration, and verifies graceful disconnect on exit.
//! No proprietary assets or external servers are used.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use bol_session::testing::{FakeBedrockServer, PACK_DATA_LEN, PACK_VERSION};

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
fn client_binary_connects_stays_connected_and_disconnects_cleanly() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let server = FakeBedrockServer::start().expect("start fake loopback server");
    let server_address = server.address().to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--server",
            &server_address,
            "--username",
            "BolSmoke",
            "--run-seconds",
            "2",
            "--width",
            "96",
            "--height",
            "96",
        ])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = match server.join() {
        Ok(report) => report,
        Err(error) => panic!(
            "fake loopback server failed: {error}\nstatus={:?}\nstdout={stdout}\nstderr={stderr}",
            output.status
        ),
    };
    assert!(
        output.status.success(),
        "bol-client --server failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );

    for expected in [
        "bol-client: server: attempt 1 connecting to 127.0.0.1:",
        "as offline user \"BolSmoke\"",
        "RakNet connected (MTU 1400)",
        "phase -> AwaitingNetworkSettings",
        "network settings (compression_threshold=1)",
        "phase -> LoggingIn",
        "encryption enabled",
        "login success",
        "phase -> NegotiatingPacks",
        "resource packs info (required=true, count=1)",
        "resource pack downloaded: ",
        "(317 bytes)",
        "resource pack stack (count=0)",
        "phase -> Spawning",
        "StartGame world=\"\" level_id=\"\" game_mode=0 runtime_id=777 spawn=(0.0, 64.0, 0.0)",
        "player spawned; now playing",
        "phase -> Playing",
        "bol-client: server: shutting down connection",
        "bol-client: server: disconnected cleanly",
        "bol-client: server: connection worker stopped",
    ] {
        assert!(
            stdout.contains(expected),
            "missing expected server log {expected:?} in stdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    assert!(
        stdout.contains("rendered "),
        "expected normal frame summary in stdout, got:\n{stdout}"
    );

    assert_eq!(report.request_network_settings_protocol, Some(766));
    assert_eq!(report.login_protocol, Some(766));
    assert!(report.client_handshake_seen);
    let sent_packs = report
        .send_packs_ids
        .as_ref()
        .expect("client must send pack download request");
    assert_eq!(sent_packs.len(), 1);
    assert!(
        sent_packs[0].ends_with(&format!("_{PACK_VERSION}")),
        "unexpected pack id: {sent_packs:?}"
    );
    assert_eq!(report.pack_chunk_requests.len(), 3);
    let chunk_indexes: Vec<i32> = report
        .pack_chunk_requests
        .iter()
        .map(|(_, index)| *index)
        .collect();
    assert_eq!(chunk_indexes, vec![0, 1, 2]);
    assert!(report.have_all_packs_seen);
    assert!(report.completed_seen);
    assert_eq!(report.request_chunk_radius, Some((8, 16)));
    assert_eq!(report.initialized_entity_runtime_id, Some(777));
    assert!(report.pings_handled >= 1);
    assert!(
        report.disconnect_notification_seen,
        "client must send RakNet disconnection notification on exit"
    );
    assert_eq!(PACK_DATA_LEN, 317);
}

/// Builds a valid synthetic server resource pack (STORE ZIP) containing a
/// manifest, `terrain_texture.json`, and a solid stone PNG. No Mojang assets.
fn build_server_pack() -> Vec<u8> {
    let manifest = r#"{
        "format_version": 2,
        "header": {
            "name": "BOL Server Smoke Pack",
            "description": "synthetic clean-room test pack",
            "uuid": "55555555-5555-5555-5555-555555555555",
            "version": [1, 0, 0]
        },
        "modules": [{
            "type": "resources",
            "uuid": "66666666-6666-6666-6666-666666666666",
            "version": [1, 0, 0]
        }]
    }"#;
    let terrain = r#"{
        "texture_name": "atlas.terrain",
        "texture_data": {
            "stone": {"textures": "textures/blocks/stone"}
        }
    }"#;
    let png = encode_solid_rgba_png(16, 16, [12, 34, 56, 255]);
    store_zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("textures/terrain_texture.json", terrain.as_bytes()),
        ("textures/blocks/stone.png", &png),
    ])
}

struct TempGameData {
    root: PathBuf,
}

impl TempGameData {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-client-server-game-data-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("resource_packs/vanilla/textures/blocks"))
            .expect("create temp game data dir");
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create game data parent");
        }
        std::fs::write(path, bytes).expect("write temp game data file");
    }
}

impl Drop for TempGameData {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write_synthetic_game_data(dir: &TempGameData) {
    let base = "resource_packs/vanilla";
    dir.write(
        &format!("{base}/textures/terrain_texture.json"),
        br#"{
            "texture_name": "atlas.terrain",
            "texture_data": {
                "stone": {"textures": "textures/blocks/stone"},
                "dirt": {"textures": "textures/blocks/dirt"}
            }
        }"#,
    );
    dir.write(
        &format!("{base}/blocks.json"),
        br#"{
            "format_version": [1, 1, 0],
            "stone": {"textures": "stone"},
            "dirt": {"textures": "dirt"}
        }"#,
    );
    dir.write(
        &format!("{base}/textures/blocks/stone.png"),
        &encode_solid_rgba_png(16, 16, [10, 10, 10, 255]),
    );
    dir.write(
        &format!("{base}/textures/blocks/dirt.png"),
        &encode_solid_rgba_png(16, 16, [100, 70, 50, 255]),
    );
}

struct TempCacheDir {
    root: PathBuf,
}

impl TempCacheDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "bol-client-server-pack-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp cache dir");
        Self { root }
    }
}

impl Drop for TempCacheDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn client_caches_applies_and_reuses_server_resource_pack() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let pack_bytes = build_server_pack();
    let expected_sha = bol_assets::PackCache::sha256_hex(&pack_bytes);
    let cache_dir = TempCacheDir::new("cache");
    let expected_cache_file = cache_dir.root.join(format!("{expected_sha}.mcpack"));
    // Keep this test on the no-game-data legacy pack-atlas path regardless of
    // whether the host has Bedrock game data installed; dynamic game-data
    // layering is covered explicitly by `client_layers_server_pack_into_dynamic_game_data_atlas`.
    let empty_home = cache_dir.root.join("empty-home");
    std::fs::create_dir_all(&empty_home).expect("create empty home dir");

    for (run, expected_cache_log) in [
        (1, "cache: stored verified entry"),
        (2, "cache: reused verified entry"),
    ] {
        let server =
            FakeBedrockServer::start_with_pack(pack_bytes.clone()).expect("start fake server");
        let server_address = server.address().to_string();
        let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
            .args([
                "--server",
                &server_address,
                "--username",
                "BolPackSmoke",
                "--run-seconds",
                "2",
                "--width",
                "96",
                "--height",
                "96",
                "--pack-cache-dir",
            ])
            .arg(&cache_dir.root)
            .env_remove("BOL_GAME_DATA_DIR")
            .env("HOME", &empty_home)
            .env("XDG_DATA_HOME", &empty_home)
            .output()
            .expect("bol-client binary must spawn");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let report = server.join().unwrap_or_else(|error| {
            panic!(
                "fake loopback server failed on run {run}: {error}\nstatus={:?}\nstdout={stdout}\nstderr={stderr}",
                output.status
            )
        });
        assert!(
            output.status.success(),
            "bol-client server pack run {run} failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
            output.status
        );
        assert!(report.have_all_packs_seen && report.completed_seen);
        assert!(report.disconnect_notification_seen);
        for expected in [
            "bol-client: server: [attempt 1] delivered 1 verified resource pack(s):",
            "bol-client: server pack 1: 09090909-0909-0909-0909-090909090909 version=1.0.0 type=6",
            "bol-client: server pack 1 manifest: \"BOL Server Smoke Pack\" version=1.0.0",
            expected_cache_log,
            "bol-client: pack atlas from 1 server pack(s)",
            "1 tile(s) from pack, 10 fallback tile(s)",
            "bol-client: pack cache:",
            "bol-client: server: disconnected cleanly",
        ] {
            assert!(
                stdout.contains(expected),
                "run {run}: missing expected log {expected:?} in stdout:\n{stdout}\nstderr:\n{stderr}"
            );
        }
        assert!(
            stdout.contains(&format!("sha256={expected_sha}")),
            "run {run}: missing verified sha256 in stdout:\n{stdout}"
        );
        assert_no_client_stderr(stderr.as_ref(), &format!("run {run}: valid server pack"));
        assert_eq!(
            std::fs::read(&expected_cache_file).expect("cache file exists"),
            pack_bytes,
            "run {run}: cached pack bytes must match the server-provided archive"
        );
    }
}

#[test]
fn client_layers_server_pack_into_dynamic_game_data_atlas() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let game_data = TempGameData::new("layer");
    write_synthetic_game_data(&game_data);
    let server = FakeBedrockServer::start_with_pack_and_chunk_count(
        build_server_pack(),
        Some(synthetic_chunk_payload()),
        9,
    )
    .expect("start fake loopback server");
    let server_address = server.address().to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--server",
            &server_address,
            "--username",
            "BolAtlasSmoke",
            "--run-seconds",
            "4",
            "--width",
            "96",
            "--height",
            "96",
            "--game-dir",
        ])
        .arg(&game_data.root)
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = match server.join() {
        Ok(report) => report,
        Err(error) => panic!(
            "fake loopback server failed: {error}\nstatus={:?}\nstdout={stdout}\nstderr={stderr}",
            output.status
        ),
    };
    assert!(
        output.status.success(),
        "bol-client dynamic atlas layering failed: status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status
    );
    assert!(report.have_all_packs_seen && report.completed_seen);
    assert!(report.chunk_sent);
    for expected in [
        "bol-client: game assets: 1 layer(s), 2 terrain alias(es), 2 block mapping(s), 3 atlas tile(s) 1024x16 (0 fallback(s))",
        "bol-client: game atlas layered from 1 server pack(s) (highest priority \"09090909-0909-0909-0909-090909090909@1.0.0\"): 2 layer(s), 2 terrain alias(es), 2 block mapping(s), 3 atlas tile(s) 1024x16 (0 fallback(s))",
        "bol-client: block registry: 15162 palette entries",
        "bol-client: server scene: 1 subchunk(s), 3 mesh bucket(s) (opaque=1 cutout=1 translucent=1)",
        "bol-client: server: disconnected cleanly",
    ] {
        assert!(
            stdout.contains(expected),
            "missing expected dynamic atlas log {expected:?} in stdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    assert!(
        !stdout.contains("server pack atlas upload deferred"),
        "dynamic game atlas must consume server packs instead of deferring:\n{stdout}"
    );
    assert_no_client_stderr(stderr.as_ref(), "dynamic atlas layering run");
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Wraps `data` in a valid zlib stream using uncompressed stored deflate
/// blocks (sufficient for tiny synthetic test textures).
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks: Vec<&[u8]> = data.chunks(65_535).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    let last_index = chunks.len() - 1;
    for (i, chunk) in chunks.into_iter().enumerate() {
        out.push(u8::from(i == last_index));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn encode_solid_rgba_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let row_len = (width * 4 + 1) as usize;
    let mut raw = vec![0u8; row_len * height as usize];
    for y in 0..height {
        for x in 0..width {
            let offset = y as usize * row_len + 1 + x as usize * 4;
            raw[offset..offset + 4].copy_from_slice(&color);
        }
    }
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&png_chunk(b"IDAT", &zlib_stored(&raw)));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    png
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

/// Builds a synthetic protocol-766 network `LevelChunk` payload for chunk
/// `[0, 0]`: one section-4 (`y = 64..80`) subchunk containing a grass floor,
/// a small dirt/planks/leaves/water pillar ahead of spawn, 24 uniform biome
/// sections, and no block entities, using the real `bol-world` network
/// encoder and the protocol-766 vanilla runtime IDs (the fake server sends an
/// empty custom-block `StartGame` palette, as an ordinary vanilla server
/// does). Clean-room synthetic data only.
fn synthetic_chunk_payload() -> Vec<u8> {
    const VANILLA_AIR: i32 = 11_996;
    const VANILLA_GRASS_BLOCK: i32 = 10_539;
    const VANILLA_DIRT: i32 = 9_362;
    const VANILLA_OAK_PLANKS: i32 = 13_758;
    const VANILLA_OAK_LEAVES: i32 = 2_623;
    const VANILLA_WATER: i32 = 8_785;

    let mut column = bol_world::ChunkColumn::new(
        bol_world::CHUNK_VERSION_1_21_40,
        bol_core::ChunkPos::new(0, 0),
        bol_core::DimensionId::Overworld,
    )
    .expect("valid chunk column");
    let mut indices = vec![0u16; bol_world::SUBCHUNK_VOLUME];
    let mut set = |x: usize, y: usize, z: usize, palette_index: u16| {
        indices[bol_world::yzx_index(x, y, z)] = palette_index;
    };
    for x in 0..16 {
        for z in 0..16 {
            set(x, 0, z, 1);
        }
    }
    for y in 1..=4 {
        for x in 0..3 {
            for z in 4..7 {
                let palette_index = match y {
                    1 => 2,
                    2 => 3,
                    3 => 4,
                    _ => 5,
                };
                set(x, y, z, palette_index);
            }
        }
    }
    let subchunk = bol_world::SubChunk {
        version: 8,
        subchunk_y: None,
        layers: vec![bol_world::PalettedStorage {
            is_runtime: true,
            bits_per_block: 4,
            palette: vec![
                bol_world::PaletteEntry::Runtime(VANILLA_AIR),
                bol_world::PaletteEntry::Runtime(VANILLA_GRASS_BLOCK),
                bol_world::PaletteEntry::Runtime(VANILLA_DIRT),
                bol_world::PaletteEntry::Runtime(VANILLA_OAK_PLANKS),
                bol_world::PaletteEntry::Runtime(VANILLA_OAK_LEAVES),
                bol_world::PaletteEntry::Runtime(VANILLA_WATER),
            ],
            indices,
        }],
    };
    column.set_subchunk(4, subchunk).expect("section 4");
    column.data3d = Some(bol_world::Data3D {
        heightmap: [0; 256],
        sections: vec![bol_world::BiomeSection::uniform(1); bol_world::BIOME_SECTION_COUNT],
    });
    column.encode_network_payload().expect("network payload")
}

#[test]
fn client_drains_and_decodes_streamed_server_chunks() {
    if !has_display_server() {
        eprintln!("no display server available in this environment; skipping");
        return;
    }
    let server = FakeBedrockServer::start_with_pack_and_chunk_count(
        build_server_pack(),
        Some(synthetic_chunk_payload()),
        9,
    )
    .expect("start fake loopback server");
    let server_address = server.address().to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_bol-client"))
        .args([
            "--server",
            &server_address,
            "--username",
            "BolChunkSmoke",
            "--run-seconds",
            "4",
            "--width",
            "96",
            "--height",
            "96",
        ])
        .output()
        .expect("bol-client binary must spawn");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = match server.join() {
        Ok(report) => report,
        Err(error) => panic!(
            "fake loopback server failed: {error}
status={:?}
stdout={stdout}
stderr={stderr}",
            output.status
        ),
    };
    assert!(
        output.status.success(),
        "bol-client --server failed: status={:?}
stdout={stdout}
stderr={stderr}",
        output.status
    );
    assert!(report.chunk_sent, "fake server must stream a chunk");
    assert!(
        report.player_auth_inputs_received > 0,
        "client must send PlayerAuthInput after spawning into the server world"
    );
    for expected in [
        "bol-client: block registry: 15162 palette entries (15162 vanilla, 0 custom; hashed_ids=false;",
        "received 1 chunk packet(s)",
        "bol-client: chunks: decoded 1 of 1 received (0 skipped sentinel, 0 failed; 9 subchunk(s), 0 block entity(ies)",
        "1 stored)",
        "bol-client: server scene: 1 subchunk(s), 3 mesh bucket(s) (opaque=1 cutout=1 translucent=1)",
    ] {
        assert!(
            stdout.contains(expected),
            "missing expected chunk log {expected:?} in stdout:
{stdout}
stderr:
{stderr}"
        );
    }
    assert_no_client_stderr(stderr.as_ref(), "chunk smoke run");
}
