//! End-to-end loopback UDP integration test for [`bol_session::ClientConnection`].
//!
//! Uses the `test-support` loopback fake Bedrock server implementing the
//! RakNet offline/connected handshake, ACK/ping replies, and the protocol-766
//! login -> encryption -> resource-pack -> StartGame -> spawn flow. No
//! proprietary assets or external servers are used.

use std::net::UdpSocket;
use std::time::{Duration, Instant};

use bol_protocol::{
    CommandOrigin, CommandRequest, InventoryTransaction, InventoryTransactionData, PlayerAction,
    StartGame, TextPacket, TextType, UBlockPos, command_origin, generator_type, player_action,
    resource_pack_type,
};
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
        block_palette: Vec::new(),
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

    let action = PlayerAction {
        entity_runtime_id: 777,
        action_type: player_action::START_BREAK,
        block_position: UBlockPos::new(3, 64, -5),
        result_position: UBlockPos::new(3, 64, -5),
        block_face: 1,
    };
    let inventory = InventoryTransaction {
        legacy_request_id: 0,
        legacy_set_item_slots: Vec::new(),
        actions: Vec::new(),
        transaction_data: InventoryTransactionData::Normal,
    };
    let chat = TextPacket {
        text_type: TextType::Raw,
        needs_translation: false,
        source_name: String::new(),
        message: "hello".to_owned(),
        parameters: Vec::new(),
        xuid: String::new(),
        platform_chat_id: String::new(),
        filtered_message: String::new(),
    };
    let command = CommandRequest {
        command_line: "say hi".to_owned(),
        origin: CommandOrigin {
            origin: command_origin::PLAYER,
            uuid: [0x11; 16],
            request_id: "live-connection-test".to_owned(),
            player_unique_id: 0,
        },
        internal: false,
        version: 1,
    };
    let action_bytes = action.encode();
    let inventory_bytes = inventory.encode().expect("encode inventory transaction");
    let chat_bytes = chat.encode().expect("encode chat");
    let command_bytes = command.encode().expect("encode command");
    connection
        .send_packets(&[&action_bytes, &inventory_bytes, &chat_bytes, &command_bytes])
        .expect("send gameplay packets");
    connection
        .poll(Duration::from_millis(100))
        .expect("poll after gameplay packets");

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
    assert_eq!(report.player_actions_received, vec![action]);
    assert_eq!(report.inventory_transactions_received, 1);
    assert_eq!(report.text_packets_received, 1);
    assert_eq!(report.command_requests_received, 1);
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

fn synthetic_online_credentials(
    keypair: &bol_auth::SessionKeyPair,
    device_id: Uuid,
    server_address: &str,
) -> bol_auth::MicrosoftAuthCredentials {
    use bol_auth::{AuthMode, MicrosoftAuthCredentials, SessionKeyPair, sign_es384_jwt};

    #[derive(serde::Serialize)]
    struct ChainLink<'a> {
        #[serde(rename = "identityPublicKey")]
        identity_public_key: &'a str,
        #[serde(rename = "certificateAuthority")]
        certificate_authority: bool,
        nbf: i64,
        exp: i64,
    }
    #[derive(serde::Serialize)]
    struct ExtraData<'a> {
        #[serde(rename = "displayName")]
        display_name: &'a str,
        identity: &'a str,
        #[serde(rename = "XUID")]
        xuid: &'a str,
    }
    #[derive(serde::Serialize)]
    struct TerminalLink<'a> {
        #[serde(rename = "identityPublicKey")]
        identity_public_key: &'a str,
        #[serde(rename = "certificateAuthority")]
        certificate_authority: bool,
        nbf: i64,
        exp: i64,
        #[serde(rename = "extraData")]
        extra_data: ExtraData<'a>,
    }
    #[derive(serde::Serialize)]
    struct ClientData<'a> {
        #[serde(rename = "ClientRandomId")]
        client_random_id: i64,
        #[serde(rename = "CurrentInputMode")]
        current_input_mode: i32,
        #[serde(rename = "DefaultInputMode")]
        default_input_mode: i32,
        #[serde(rename = "DeviceId")]
        device_id: String,
        #[serde(rename = "DeviceModel")]
        device_model: &'a str,
        #[serde(rename = "DeviceOS")]
        device_os: i32,
        #[serde(rename = "GameVersion")]
        game_version: &'a str,
        #[serde(rename = "GuiScale")]
        gui_scale: i32,
        #[serde(rename = "LanguageCode")]
        language_code: &'a str,
        #[serde(rename = "SelfSignedId")]
        self_signed_id: &'a str,
        #[serde(rename = "ServerAddress")]
        server_address: &'a str,
        #[serde(rename = "ThirdPartyName")]
        third_party_name: &'a str,
        #[serde(rename = "UIProfile")]
        ui_profile: i32,
    }

    let now = 1_700_000_000_i64;
    let root = SessionKeyPair::generate().expect("root key");
    let intermediate = SessionKeyPair::generate().expect("intermediate key");
    let root_spki = root.public_key_spki_b64().expect("root spki");
    let intermediate_spki = intermediate
        .public_key_spki_b64()
        .expect("intermediate spki");
    let client_spki = keypair.public_key_spki_b64().expect("client spki");

    let client_link = sign_es384_jwt(
        keypair,
        &ChainLink {
            identity_public_key: &root_spki,
            certificate_authority: true,
            nbf: now - 6 * 3600,
            exp: now + 6 * 3600,
        },
    )
    .expect("client link");
    let mojang_link = sign_es384_jwt(
        &root,
        &ChainLink {
            identity_public_key: &intermediate_spki,
            certificate_authority: true,
            nbf: now - 3600,
            exp: now + 3600,
        },
    )
    .expect("mojang link");
    let terminal_link = sign_es384_jwt(
        &intermediate,
        &TerminalLink {
            identity_public_key: &client_spki,
            certificate_authority: false,
            nbf: now - 3600,
            exp: now + 3600,
            extra_data: ExtraData {
                display_name: "OnlineTester",
                identity: "11111111-2222-4333-8444-555555555555",
                xuid: "1234567890",
            },
        },
    )
    .expect("terminal link");
    let chain_json = serde_json::json!({
        "chain": [client_link, mojang_link, terminal_link]
    })
    .to_string();
    let client_data_jwt = sign_es384_jwt(
        keypair,
        &ClientData {
            client_random_id: 42,
            current_input_mode: 1,
            default_input_mode: 1,
            device_id: device_id.simple().to_string(),
            device_model: "BOL-rust Linux",
            device_os: 12,
            game_version: "1.21.51",
            gui_scale: 0,
            language_code: "en_US",
            self_signed_id: "66666666-7777-4888-8999-aaaaaaaaaaaa",
            server_address,
            third_party_name: "OnlineTester",
            ui_profile: 0,
        },
    )
    .expect("clientData");
    MicrosoftAuthCredentials::new(AuthMode::MicrosoftOnline, chain_json, client_data_jwt)
}

#[test]
fn online_connection_sends_three_link_chain_and_matching_client_data() {
    use bol_auth::{SessionKeyPair, verify_es384_jwt};

    let server = FakeBedrockServer::start().expect("start fake server");
    let server_addr = server.address();
    let server_string = server_addr.to_string();
    let keypair = SessionKeyPair::generate().expect("client keypair");
    let device_id = Uuid::new_v4();
    let credentials = synthetic_online_credentials(&keypair, device_id, &server_string);
    let expected_chain_json = credentials.chain_json.as_str().to_owned();
    let expected_client_data = credentials.client_data_jwt.as_str().to_owned();
    let config = ConnectionConfig::online(
        server_string.clone(),
        credentials,
        keypair.clone(),
        device_id,
    )
    .expect("online config")
    .with_desired_chunk_radius(8);
    assert!(config.is_online());
    assert!(config.online_credentials().is_some());
    assert!(config.session_keypair().is_some());

    let mut connection = ClientConnection::connect_to(config, server_addr).expect("connect");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reached_playing = false;
    while Instant::now() < deadline && !reached_playing {
        let events = connection
            .poll(Duration::from_millis(20))
            .expect("poll during online handshake");
        for event in events {
            if matches!(event, ConnectionEvent::GamePhase(GameSessionPhase::Playing)) {
                reached_playing = true;
            }
        }
    }
    assert!(reached_playing, "online connection did not reach Playing");
    connection.disconnect();

    let report = server.join().expect("fake server failed");
    let sent_chain = report
        .login_chain_json
        .as_deref()
        .expect("fake server recorded chain_json");
    let sent_client_data = report
        .login_client_data_jwt
        .as_deref()
        .expect("fake server recorded client_data_jwt");
    assert_eq!(sent_chain, expected_chain_json);
    assert_eq!(sent_client_data, expected_client_data);

    let chain_json: serde_json::Value = serde_json::from_str(sent_chain).expect("chain JSON");
    let chain = chain_json["chain"].as_array().expect("chain array");
    assert_eq!(chain.len(), 3);

    let root_spki = {
        let (_, client_payload) = verify_es384_jwt(
            chain[0].as_str().unwrap(),
            Some(&keypair.public_key_spki_b64().unwrap()),
        )
        .expect("client link verifies with session keypair");
        let claims: serde_json::Value =
            serde_json::from_slice(&client_payload).expect("client link claims");
        assert_eq!(claims["certificateAuthority"], true);
        claims["identityPublicKey"].as_str().unwrap().to_owned()
    };
    let intermediate_spki = {
        let (_, root_payload) = verify_es384_jwt(chain[1].as_str().unwrap(), Some(&root_spki))
            .expect("root link verifies with root key");
        let claims: serde_json::Value =
            serde_json::from_slice(&root_payload).expect("root link claims");
        assert_eq!(claims["certificateAuthority"], true);
        claims["identityPublicKey"].as_str().unwrap().to_owned()
    };
    let client_spki = keypair.public_key_spki_b64().unwrap();
    let (_, terminal_payload) =
        verify_es384_jwt(chain[2].as_str().unwrap(), Some(&intermediate_spki))
            .expect("terminal link verifies with intermediate key");
    let terminal_claims: serde_json::Value =
        serde_json::from_slice(&terminal_payload).expect("terminal claims");
    assert_eq!(terminal_claims["identityPublicKey"], client_spki);
    assert_eq!(terminal_claims["extraData"]["displayName"], "OnlineTester");
    assert_eq!(terminal_claims["extraData"]["XUID"], "1234567890");

    let (header, data_payload) = verify_es384_jwt(sent_client_data, Some(&client_spki))
        .expect("clientData verifies with matching session keypair");
    assert_eq!(header.x5u, client_spki);
    let client_data: serde_json::Value =
        serde_json::from_slice(&data_payload).expect("clientData claims");
    assert_eq!(client_data["DeviceId"], device_id.simple().to_string());
    assert_eq!(client_data["DeviceOS"], 12);
    assert_eq!(client_data["GameVersion"], "1.21.51");
    assert_eq!(client_data["ThirdPartyName"], "OnlineTester");
    assert_eq!(client_data["ServerAddress"], server_string);
    let _ = client_spki;
}

#[test]
fn online_config_rejects_offline_mode_and_missing_material() {
    use bol_auth::{AuthMode, MicrosoftAuthCredentials, SessionKeyPair};

    let keypair = SessionKeyPair::generate().unwrap();
    let device_id = Uuid::new_v4();
    let offline = MicrosoftAuthCredentials::new(AuthMode::Offline, "{}", "jwt");
    assert!(matches!(
        ConnectionConfig::online("127.0.0.1:19132", offline, keypair.clone(), device_id),
        Err(bol_session::ConnectionError::InvalidState(_))
    ));
    let empty = MicrosoftAuthCredentials::new(AuthMode::MicrosoftOnline, "  ", "jwt");
    assert!(matches!(
        ConnectionConfig::online("127.0.0.1:19132", empty, keypair.clone(), device_id),
        Err(bol_session::ConnectionError::InvalidState(_))
    ));
    let credentials =
        MicrosoftAuthCredentials::new(AuthMode::MicrosoftOnline, "{\"chain\":[]}", "jwt");
    assert!(matches!(
        ConnectionConfig::online("", credentials.clone(), keypair.clone(), device_id),
        Err(bol_session::ConnectionError::InvalidState(_))
    ));
    assert!(matches!(
        ConnectionConfig::online("127.0.0.1:19132", credentials.clone(), keypair, Uuid::nil()),
        Err(bol_session::ConnectionError::InvalidState(_))
    ));
}
