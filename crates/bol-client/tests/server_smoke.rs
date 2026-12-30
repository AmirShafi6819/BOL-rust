//! Real-window smoke test for the offline server connection flow (`M1-004`).
//!
//! Spawns the built `bol-client` binary with `--server` pointed at the
//! `bol-session` loopback fake Bedrock server, lets it reach `Playing`, stay
//! connected for a fixed duration, and verifies graceful disconnect on exit.
//! No proprietary assets or external servers are used.

use std::process::Command;

use bol_session::testing::{FakeBedrockServer, PACK_DATA_LEN, PACK_VERSION};

fn has_display_server() -> bool {
    std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok()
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
