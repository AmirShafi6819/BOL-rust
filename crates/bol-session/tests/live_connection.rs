//! End-to-end loopback UDP integration test for [`bol_session::ClientConnection`].
//!
//! Uses the `test-support` loopback fake Bedrock server implementing the
//! RakNet offline/connected handshake, ACK/ping replies, and the protocol-766
//! login -> encryption -> resource-pack -> StartGame -> spawn flow. No
//! proprietary assets or external servers are used.

use std::net::UdpSocket;
use std::time::{Duration, Instant};

use bol_protocol::{StartGame, generator_type, resource_pack_type};
use bol_session::testing::{FakeBedrockServer, PACK_DATA_LEN, PACK_UUID, PACK_VERSION};
use bol_session::{
    ClientConnection, ConnectionConfig, ConnectionEvent, GameSessionEvent, GameSessionPhase,
};
use uuid::Uuid;

#[test]
fn live_udp_connection_reaches_playing_stays_connected_and_disconnects() {
    let server = FakeBedrockServer::start().expect("start fake server");
    let server_addr = server.address();

    let config = ConnectionConfig::offline(server_addr.to_string(), "BolTester")
        .with_desired_chunk_radius(8);
    let mut connection = ClientConnection::connect_to(config, server_addr).expect("connect");

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reached_playing = false;
    while Instant::now() < deadline && !reached_playing {
        let batch = connection
            .poll(Duration::from_millis(20))
            .expect("poll during handshake");
        for event in batch {
            if matches!(event, ConnectionEvent::GamePhase(GameSessionPhase::Playing)) {
                reached_playing = true;
            }
            events.push(event);
        }
    }
    assert!(
        reached_playing,
        "did not reach Playing; events: {events:#?}"
    );

    let phases: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ConnectionEvent::GamePhase(phase) => Some(*phase),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        vec![
            GameSessionPhase::AwaitingNetworkSettings,
            GameSessionPhase::LoggingIn,
            GameSessionPhase::NegotiatingPacks,
            GameSessionPhase::Spawning,
            GameSessionPhase::Playing,
        ]
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ConnectionEvent::TransportConnected { mtu: 1400 }))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::NetworkSettings {
            compression_threshold: 1
        })
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::EncryptionEnabled)
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ConnectionEvent::Game(GameSessionEvent::LoginSuccess)))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::ResourcePacksInfo {
            texture_pack_required: true,
            pack_count: 1
        })
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::ResourcePackDownloaded { pack_id, size: PACK_DATA_LEN })
            if pack_id == &Uuid::from_bytes(PACK_UUID).to_string()
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::ResourcePackStack { pack_count: 0 })
    )));
    let packs = connection.downloaded_resource_packs();
    assert_eq!(packs.len(), 1);
    assert_eq!(packs[0].pack_id, Uuid::from_bytes(PACK_UUID).to_string());
    assert_eq!(packs[0].version, PACK_VERSION);
    assert_eq!(packs[0].pack_type, resource_pack_type::RESOURCES);
    assert_eq!(packs[0].data.len(), PACK_DATA_LEN);
    assert_eq!(
        &packs[0].data[..8],
        &[0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0xFF, 0x80]
    );
    assert_eq!(packs[0].data[8], 0);
    assert_eq!(packs[0].data[9], 37);
    let expected_start_game = StartGame {
        entity_unique_id: -77,
        entity_runtime_id: 777,
        player_game_mode: 0,
        player_position: [0.0, 64.0, 0.0],
        pitch: 0.0,
        yaw: 0.0,
        level_settings: bol_protocol::LevelSettings {
            generator: generator_type::OVERWORLD,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(events.iter().any(|event| matches!(
        event,
        ConnectionEvent::Game(GameSessionEvent::StartGame(sg))
            if **sg == expected_start_game
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ConnectionEvent::Game(GameSessionEvent::PlayerSpawn)))
    );

    // Stay connected across at least one ConnectedPing/Pong interval.
    let alive_until = Instant::now() + Duration::from_millis(750);
    while Instant::now() < alive_until {
        let batch = connection
            .poll(Duration::from_millis(20))
            .expect("poll while playing");
        for event in batch {
            assert!(
                !matches!(event, ConnectionEvent::Disconnected { .. }),
                "unexpected disconnect while playing: {event:?}"
            );
        }
    }
    assert_eq!(connection.game_phase(), GameSessionPhase::Playing);
    assert_eq!(
        connection.raknet_state(),
        bol_raknet::SessionState::Connected
    );
    assert!(!connection.is_disconnected());

    connection.disconnect();
    assert!(connection.is_disconnected());
    assert_eq!(
        connection.raknet_state(),
        bol_raknet::SessionState::Disconnected
    );
    assert!(
        connection
            .poll(Duration::ZERO)
            .expect("poll after disconnect")
            .is_empty()
    );

    let report = server.join().expect("fake server failed");
    assert_eq!(report.request_network_settings_protocol, Some(766));
    assert_eq!(report.login_protocol, Some(766));
    assert!(report.client_handshake_seen);
    assert_eq!(
        report.send_packs_ids,
        Some(vec![format!(
            "{}_{PACK_VERSION}",
            Uuid::from_bytes(PACK_UUID)
        )])
    );
    assert_eq!(
        report.pack_chunk_requests,
        vec![
            (Uuid::from_bytes(PACK_UUID).to_string(), 0),
            (Uuid::from_bytes(PACK_UUID).to_string(), 1),
            (Uuid::from_bytes(PACK_UUID).to_string(), 2),
        ]
    );
    assert!(report.have_all_packs_seen);
    assert!(report.completed_seen);
    assert_eq!(report.request_chunk_radius, Some((8, 16)));
    assert_eq!(report.initialized_entity_runtime_id, Some(777));
    assert!(report.pings_handled >= 1);
    assert!(report.disconnect_notification_seen);
}

#[test]
fn connect_to_rejects_empty_offline_username() {
    let server = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let server_addr = server.local_addr().expect("addr");
    let config = ConnectionConfig::offline(server_addr.to_string(), "   ");
    let error = ClientConnection::connect_to(config, server_addr).expect_err("must reject");
    assert!(matches!(
        error,
        bol_session::ConnectionError::InvalidState(_)
    ));
}
