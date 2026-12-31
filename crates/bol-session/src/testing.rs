//! Loopback fake Bedrock server for integration tests (`test-support` feature).
//!
//! Implements the RakNet offline/connected handshake, ACK/ping replies, and
//! the protocol-766 login -> encryption -> resource-pack -> `StartGame` ->
//! spawn flow over a real loopback UDP socket. No proprietary assets or
//! external servers are used; this module is compiled only with the
//! non-default `test-support` cargo feature.

use std::collections::BTreeSet;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bol_auth::{SessionKeyPair, sign_es384_jwt, verify_es384_jwt};
use bol_codec::{ByteReader, ByteWriter, CompressionAlgorithm, PacketHeader};
use bol_protocol::{
    BatchCodec, BedrockCipher, CLIENT_TO_SERVER_HANDSHAKE_ID, COMMAND_REQUEST_ID,
    ChunkRadiusUpdated, ClientToServerHandshake, CommandRequest, INVENTORY_TRANSACTION_ID,
    InventoryTransaction, LOGIN_ID, LevelChunk, Login, NetworkSettings, PLAYER_ACTION_ID,
    PLAYER_AUTH_INPUT_ID, PlayStatus, PlayerAction, PlayerAuthInput, REQUEST_CHUNK_RADIUS_ID,
    REQUEST_NETWORK_SETTINGS_ID, RESOURCE_PACK_CHUNK_REQUEST_ID, RESOURCE_PACK_CLIENT_RESPONSE_ID,
    RequestChunkRadius, RequestNetworkSettings, ResourcePackChunkData, ResourcePackChunkRequest,
    ResourcePackClientResponse, ResourcePackDataInfo, ResourcePackResponseStatus,
    ResourcePackStack, ResourcePacksInfo, SET_LOCAL_PLAYER_AS_INITIALIZED_ID,
    ServerToClientHandshake, SetLocalPlayerAsInitialized, StartGame, TEXT_ID, TextPacket,
    TexturePackInfo, generator_type, resource_pack_type,
};
use bol_raknet::connected::unspecified_v4;
use bol_raknet::{
    AckPacket, ConnectedPacket, DATAGRAM_HEADER_SEND, Frame, FrameSet, OfflinePacket, Reliability,
    SeqRange, SplitReassembler, SystemAddress,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const SERVER_GUID: u64 = 0x1122_3344_5566_7788;
const FAKE_SERVER_TIMEOUT: Duration = Duration::from_secs(20);

/// Observed client protocol fields recorded by the fake server.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FakeServerReport {
    /// `client_protocol` from the client's `RequestNetworkSettings` (`0x8F`).
    pub request_network_settings_protocol: Option<i32>,
    /// `client_protocol` from the client's `Login` (`0x01`).
    pub login_protocol: Option<i32>,
    /// Raw login identity chain JSON received in `Login` (`0x01`).
    pub login_chain_json: Option<String>,
    /// Raw `clientData` JWT received in `Login` (`0x01`).
    pub login_client_data_jwt: Option<String>,
    /// Whether `ClientToServerHandshake` (`0x04`) was received.
    pub client_handshake_seen: bool,
    /// Pack IDs sent in the client's `ResourcePackClientResponse(SendPacks)`.
    pub send_packs_ids: Option<Vec<String>>,
    /// Sequential chunk requests `(pack_id, chunk_index)` received.
    pub pack_chunk_requests: Vec<(String, i32)>,
    /// Whether `ResourcePackClientResponse(HaveAllPacks)` was received.
    pub have_all_packs_seen: bool,
    /// Whether `ResourcePackClientResponse(Completed)` was received.
    pub completed_seen: bool,
    /// `(chunk_radius, max_chunk_radius)` from `RequestChunkRadius`.
    pub request_chunk_radius: Option<(i32, u8)>,
    /// Entity runtime ID from `SetLocalPlayerAsInitialized`.
    pub initialized_entity_runtime_id: Option<u64>,
    /// Number of `ConnectedPing` packets answered with `ConnectedPong`.
    pub pings_handled: usize,
    /// Whether a `DisconnectionNotification` was received.
    pub disconnect_notification_seen: bool,
    /// Whether a streamed `LevelChunk` packet was sent to the client.
    pub chunk_sent: bool,
    /// Number of valid `PlayerAuthInput` (`0x90`) packets received after play
    /// started.
    pub player_auth_inputs_received: usize,
    /// Decoded `PlayerAction` (`0x24`) packets received after play started.
    pub player_actions_received: Vec<PlayerAction>,
    /// Number of valid `InventoryTransaction` (`0x1E`) packets received.
    pub inventory_transactions_received: usize,
    /// Number of valid client `Text` (`0x09`) packets received.
    pub text_packets_received: usize,
    /// Number of valid `CommandRequest` (`0x4D`) packets received.
    pub command_requests_received: usize,
}

/// Loopback fake Bedrock server running in a background thread.
///
/// Call [`FakeBedrockServer::start`] to bind `127.0.0.1:0`, connect a
/// [`bol_session::ClientConnection`] to [`Self::address`], then call
/// [`Self::join`] after the client disconnects to collect the protocol report.
#[derive(Debug)]
pub struct FakeBedrockServer {
    address: SocketAddr,
    handle: JoinHandle<Result<FakeServerReport, String>>,
}

impl FakeBedrockServer {
    /// Binds an ephemeral loopback UDP socket and starts the fake server.
    ///
    /// # Errors
    ///
    /// Returns the socket bind or read-timeout configuration error.
    pub fn start() -> io::Result<Self> {
        Self::start_with_pack(default_pack_data())
    }

    /// Starts the fake server serving `pack_data` as its single resource pack.
    ///
    /// The pack must be non-empty; chunk count, SHA-256, and `ResourcePackDataInfo`
    /// are derived from these bytes. Used by client resource-pack cache/atlas
    /// tests with a valid synthetic archive.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if binding the loopback socket fails or `pack_data`
    /// is empty.
    pub fn start_with_pack(pack_data: Vec<u8>) -> io::Result<Self> {
        Self::start_with_pack_and_chunk(pack_data, None)
    }

    /// Starts the fake server serving `pack_data` and, when `chunk_payload`
    /// is present, streams one `LevelChunk` packet after
    /// `SetLocalPlayerAsInitialized` with `position [0, 0]`, dimension `0`,
    /// and `sub_chunk_count 1`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if binding the loopback socket fails or
    /// `pack_data` is empty.
    pub fn start_with_pack_and_chunk(
        pack_data: Vec<u8>,
        chunk_payload: Option<Vec<u8>>,
    ) -> io::Result<Self> {
        Self::start_with_pack_and_chunk_count(pack_data, chunk_payload, 1)
    }

    /// Starts the fake server with an explicit `sub_chunk_count` for the
    /// streamed `LevelChunk` packet (must match the subchunk records encoded
    /// in `chunk_payload`).
    ///
    /// # Errors
    ///
    /// Returns an I/O error if binding the loopback socket fails or
    /// `pack_data` is empty.
    pub fn start_with_pack_and_chunk_count(
        pack_data: Vec<u8>,
        chunk_payload: Option<Vec<u8>>,
        sub_chunk_count: u32,
    ) -> io::Result<Self> {
        if pack_data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fake resource-pack data must not be empty",
            ));
        }
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        let address = socket.local_addr()?;
        let handle = std::thread::spawn(move || {
            run_fake_server(
                socket,
                FAKE_SERVER_TIMEOUT,
                pack_data,
                chunk_payload,
                sub_chunk_count,
            )
        });
        Ok(Self { address, handle })
    }

    /// Starts the fake server with the default synthetic pack and streams one
    /// `LevelChunk` packet built from `chunk_payload` after initialization.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if binding the loopback socket fails.
    pub fn start_with_chunk(chunk_payload: Vec<u8>) -> io::Result<Self> {
        Self::start_with_pack_and_chunk(default_pack_data(), Some(chunk_payload))
    }

    /// Local socket address the client must connect to.
    #[must_use]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// Waits for the fake server thread to observe the client disconnect
    /// (or time out) and returns its report or an error string.
    ///
    /// # Errors
    ///
    /// Returns an error string if the fake server timed out, rejected a
    /// client packet, or its thread panicked.
    pub fn join(self) -> Result<FakeServerReport, String> {
        self.handle
            .join()
            .map_err(|_| "fake server thread panicked".to_string())?
    }
}

/// Synthetic pack chunk size advertised by the fake server (bytes).
pub const PACK_CHUNK_SIZE: i32 = 128;
/// Synthetic pack UUID raw bytes (all `0x09`).
pub const PACK_UUID: [u8; 16] = [9; 16];
/// Synthetic pack semantic version string.
pub const PACK_VERSION: &str = "1.0.0";
/// Synthetic pack archive byte length.
pub const PACK_DATA_LEN: usize = 317;

struct FakeServer {
    batch: BatchCodec,
    keypair: SessionKeyPair,
    salt: [u8; 16],
    seq_num: u32,
    reliable_idx: u32,
    order_idx: u32,
    reassembler: SplitReassembler,
    seen_reliable: BTreeSet<u32>,
    pack_data: Vec<u8>,
    chunk_payload: Option<Vec<u8>>,
    chunk_sub_chunk_count: u32,
    chunk_sent: bool,
    report: FakeServerReport,
}

impl FakeServer {
    fn new(pack_data: Vec<u8>, chunk_payload: Option<Vec<u8>>, chunk_sub_chunk_count: u32) -> Self {
        Self {
            batch: BatchCodec::new(),
            keypair: SessionKeyPair::generate().expect("server P-384 key"),
            salt: [0x5A; 16],
            seq_num: 0,
            reliable_idx: 0,
            order_idx: 0,
            reassembler: SplitReassembler::new(Default::default()),
            seen_reliable: BTreeSet::new(),
            pack_data,
            chunk_payload,
            chunk_sub_chunk_count,
            chunk_sent: false,
            report: FakeServerReport::default(),
        }
    }

    fn pack_sha256(&self) -> [u8; 32] {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&Sha256::digest(&self.pack_data));
        hash
    }

    fn handle_offline(
        &self,
        socket: &UdpSocket,
        source: SocketAddr,
        datagram: &[u8],
    ) -> Result<(), String> {
        let reply = match OfflinePacket::decode(datagram).map_err(|e| e.to_string())? {
            OfflinePacket::OpenConnectionRequest1 {
                protocol_version, ..
            } => {
                if protocol_version != 11 {
                    return Err(format!(
                        "unexpected RakNet protocol version {protocol_version}"
                    ));
                }
                OfflinePacket::OpenConnectionReply1 {
                    server_guid: SERVER_GUID,
                    use_security: false,
                    cookie: None,
                    mtu: 1400,
                }
            }
            OfflinePacket::OpenConnectionRequest2 { mtu, .. } => {
                OfflinePacket::OpenConnectionReply2 {
                    server_guid: SERVER_GUID,
                    client_address: SystemAddress(source),
                    mtu: mtu.min(1400),
                    encryption_enabled: false,
                }
            }
            other => return Err(format!("unexpected offline packet {other:?}")),
        };
        socket
            .send_to(&reply.encode(), source)
            .map(|_| ())
            .map_err(|e| format!("offline reply send failed: {e}"))
    }

    fn send_ack(&self, socket: &UdpSocket, peer: SocketAddr, seq: u32) -> Result<(), String> {
        let ack = AckPacket {
            is_ack: true,
            ranges: vec![SeqRange::single(seq)],
        };
        let mut w = ByteWriter::new();
        ack.encode(&mut w).map_err(|e| e.to_string())?;
        socket
            .send_to(w.as_bytes(), peer)
            .map(|_| ())
            .map_err(|e| format!("ACK send failed: {e}"))
    }

    fn send_frame(
        &mut self,
        socket: &UdpSocket,
        peer: SocketAddr,
        reliability: Reliability,
        body: Vec<u8>,
    ) -> Result<(), String> {
        let frame = if reliability.is_reliable() {
            let frame = Frame {
                reliability,
                reliable_index: Some(self.reliable_idx),
                sequence_index: None,
                order_index: reliability.is_ordered().then_some(self.order_idx),
                order_channel: reliability.is_ordered().then_some(0),
                split: None,
                body,
            };
            self.reliable_idx = (self.reliable_idx + 1) & 0x00FF_FFFF;
            if reliability.is_ordered() {
                self.order_idx = (self.order_idx + 1) & 0x00FF_FFFF;
            }
            frame
        } else {
            Frame {
                reliability,
                reliable_index: None,
                sequence_index: None,
                order_index: None,
                order_channel: None,
                split: None,
                body,
            }
        };
        let fs = FrameSet {
            header: DATAGRAM_HEADER_SEND,
            seq_num: self.seq_num,
            frames: vec![frame],
        };
        self.seq_num = (self.seq_num + 1) & 0x00FF_FFFF;
        let mut w = ByteWriter::new();
        fs.encode(&mut w).map_err(|e| e.to_string())?;
        socket
            .send_to(w.as_bytes(), peer)
            .map(|_| ())
            .map_err(|e| format!("frame send failed: {e}"))
    }

    fn send_reliable(
        &mut self,
        socket: &UdpSocket,
        peer: SocketAddr,
        body: Vec<u8>,
    ) -> Result<(), String> {
        self.send_frame(socket, peer, Reliability::ReliableOrdered, body)
    }

    fn handle_game_payload(
        &mut self,
        socket: &UdpSocket,
        peer: SocketAddr,
        payload: &[u8],
    ) -> Result<(), String> {
        let packets = self
            .batch
            .decode_batch(payload)
            .map_err(|e| format!("server batch decode failed: {e}"))?;
        for packet in packets {
            let mut r = ByteReader::new(&packet);
            let header = PacketHeader::decode(&mut r).map_err(|e| e.to_string())?;
            match header.packet_id {
                REQUEST_NETWORK_SETTINGS_ID => {
                    let req = RequestNetworkSettings::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.request_network_settings_protocol = Some(req.client_protocol);
                    let ns = NetworkSettings {
                        compression_threshold: 1,
                        compression_algorithm: 0,
                        client_throttle: false,
                        client_throttle_threshold: 0,
                        client_throttle_scalar: 0.0,
                    }
                    .encode();
                    let batch = self.batch.encode_batch(&[&ns]).map_err(|e| e.to_string())?;
                    self.batch
                        .enable_compression(CompressionAlgorithm::Deflate, 1)
                        .map_err(|e| e.to_string())?;
                    self.send_reliable(socket, peer, batch)?;
                }
                LOGIN_ID => {
                    let login = Login::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.login_protocol = Some(login.client_protocol);
                    self.report.login_chain_json = Some(login.chain_json.clone());
                    self.report.login_client_data_jwt = Some(login.client_data_jwt.clone());
                    let (client_header, _) = verify_es384_jwt(&login.client_data_jwt, None)
                        .map_err(|e| format!("clientData JWT verify failed: {e}"))?;
                    let handshake_jwt = sign_es384_jwt(
                        &self.keypair,
                        &serde_json::json!({ "salt": STANDARD.encode(self.salt) }),
                    )
                    .map_err(|e| format!("handshake JWT sign failed: {e}"))?;
                    let handshake = ServerToClientHandshake { jwt: handshake_jwt }.encode();
                    let batch = self
                        .batch
                        .encode_batch(&[&handshake])
                        .map_err(|e| e.to_string())?;
                    let shared = self
                        .keypair
                        .ecdh_shared_secret(&client_header.x5u)
                        .map_err(|e| format!("server ECDH failed: {e}"))?;
                    self.batch
                        .enable_encryption(BedrockCipher::from_ecdh(&self.salt, &shared))
                        .map_err(|e| e.to_string())?;
                    self.send_reliable(socket, peer, batch)?;
                }
                CLIENT_TO_SERVER_HANDSHAKE_ID => {
                    ClientToServerHandshake::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.client_handshake_seen = true;
                    let status = PlayStatus::LoginSuccess.encode();
                    let packs = ResourcePacksInfo {
                        texture_pack_required: true,
                        has_addons: false,
                        has_scripts: false,
                        world_template_uuid: [0; 16],
                        world_template_version: String::new(),
                        texture_packs: vec![TexturePackInfo {
                            uuid: PACK_UUID,
                            version: PACK_VERSION.into(),
                            size: self.pack_data.len() as u64,
                            content_key: String::new(),
                            sub_pack_name: String::new(),
                            content_identity: String::new(),
                            has_scripts: false,
                            addon_pack: false,
                            rtx_enabled: false,
                            download_url: String::new(),
                        }],
                    }
                    .encode()
                    .map_err(|e| e.to_string())?;
                    let batch = self
                        .batch
                        .encode_batch(&[&status, &packs])
                        .map_err(|e| e.to_string())?;
                    self.send_reliable(socket, peer, batch)?;
                }
                RESOURCE_PACK_CLIENT_RESPONSE_ID => {
                    let response =
                        ResourcePackClientResponse::decode(&packet).map_err(|e| e.to_string())?;
                    match response.response {
                        ResourcePackResponseStatus::SendPacks => {
                            self.report.send_packs_ids = Some(response.packs_to_download);
                            let chunk_count = i32::try_from(
                                self.pack_data.len().div_ceil(PACK_CHUNK_SIZE as usize),
                            )
                            .map_err(|_| "pack too large".to_string())?;
                            let data_info = ResourcePackDataInfo {
                                pack_id: Uuid::from_bytes(PACK_UUID).to_string(),
                                max_chunk_size: PACK_CHUNK_SIZE,
                                chunk_count,
                                compressed_pack_size: self.pack_data.len() as i64,
                                sha256: self.pack_sha256(),
                                is_premium: false,
                                pack_type: resource_pack_type::RESOURCES,
                            }
                            .encode()
                            .map_err(|e| e.to_string())?;
                            let batch = self
                                .batch
                                .encode_batch(&[&data_info])
                                .map_err(|e| e.to_string())?;
                            self.send_reliable(socket, peer, batch)?;
                        }
                        ResourcePackResponseStatus::HaveAllPacks => {
                            self.report.have_all_packs_seen = true;
                            let stack = ResourcePackStack {
                                texture_pack_required: false,
                                behaviour_packs: vec![],
                                texture_packs: vec![],
                                base_game_version: "1.21.51".into(),
                                experiments: vec![],
                                experiments_previously_toggled: false,
                                include_editor_packs: false,
                            }
                            .encode();
                            let batch = self
                                .batch
                                .encode_batch(&[&stack])
                                .map_err(|e| e.to_string())?;
                            self.send_reliable(socket, peer, batch)?;
                        }
                        ResourcePackResponseStatus::Completed => {
                            self.report.completed_seen = true;
                            let start_game = StartGame {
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
                            }
                            .encode()
                            .map_err(|e| e.to_string())?;
                            let radius = ChunkRadiusUpdated { chunk_radius: 8 }.encode();
                            let spawn = PlayStatus::PlayerSpawn.encode();
                            let batch = self
                                .batch
                                .encode_batch(&[&start_game, &radius, &spawn])
                                .map_err(|e| e.to_string())?;
                            self.send_reliable(socket, peer, batch)?;
                        }
                        other => {
                            return Err(format!("unexpected resource-pack response {other:?}"));
                        }
                    }
                }
                RESOURCE_PACK_CHUNK_REQUEST_ID => {
                    let req =
                        ResourcePackChunkRequest::decode(&packet).map_err(|e| e.to_string())?;
                    let expected_index = self.report.pack_chunk_requests.len() as i32;
                    if req.pack_id != Uuid::from_bytes(PACK_UUID).to_string()
                        || req.chunk_index != expected_index
                    {
                        return Err(format!(
                            "unexpected pack chunk request {:?} (expected index {expected_index})",
                            req
                        ));
                    }
                    let start = usize::try_from(req.chunk_index)
                        .map_err(|_| "negative chunk index".to_string())?
                        * PACK_CHUNK_SIZE as usize;
                    let end = (start + PACK_CHUNK_SIZE as usize).min(self.pack_data.len());
                    let chunk = ResourcePackChunkData {
                        pack_id: req.pack_id.clone(),
                        chunk_index: req.chunk_index,
                        offset: start as i64,
                        data: self.pack_data[start..end].to_vec(),
                    }
                    .encode()
                    .map_err(|e| e.to_string())?;
                    self.report
                        .pack_chunk_requests
                        .push((req.pack_id, req.chunk_index));
                    let batch = self
                        .batch
                        .encode_batch(&[&chunk])
                        .map_err(|e| e.to_string())?;
                    self.send_reliable(socket, peer, batch)?;
                }
                REQUEST_CHUNK_RADIUS_ID => {
                    let req = RequestChunkRadius::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.request_chunk_radius =
                        Some((req.chunk_radius, req.max_chunk_radius));
                }
                SET_LOCAL_PLAYER_AS_INITIALIZED_ID => {
                    let init =
                        SetLocalPlayerAsInitialized::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.initialized_entity_runtime_id = Some(init.entity_runtime_id);
                    if let Some(payload) = self.chunk_payload.clone() {
                        if !self.chunk_sent {
                            let chunk = LevelChunk {
                                position: [0, 0],
                                dimension: 0,
                                sub_chunk_count: self.chunk_sub_chunk_count,
                                highest_sub_chunk: None,
                                cache_enabled: false,
                                blob_hashes: Vec::new(),
                                raw_payload: payload,
                            };
                            let encoded = chunk.encode();
                            let batch = self
                                .batch
                                .encode_batch(&[&encoded])
                                .map_err(|e| e.to_string())?;
                            self.send_reliable(socket, peer, batch)?;
                            self.chunk_sent = true;
                            self.report.chunk_sent = true;
                        }
                    }
                }
                PLAYER_AUTH_INPUT_ID => {
                    PlayerAuthInput::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.player_auth_inputs_received += 1;
                }
                PLAYER_ACTION_ID => {
                    let action = PlayerAction::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.player_actions_received.push(action);
                }
                INVENTORY_TRANSACTION_ID => {
                    InventoryTransaction::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.inventory_transactions_received += 1;
                }
                TEXT_ID => {
                    TextPacket::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.text_packets_received += 1;
                }
                COMMAND_REQUEST_ID => {
                    CommandRequest::decode(&packet).map_err(|e| e.to_string())?;
                    self.report.command_requests_received += 1;
                }
                other => {
                    return Err(format!("unexpected client packet 0x{other:02X}"));
                }
            }
        }
        Ok(())
    }

    fn handle_datagram(
        &mut self,
        socket: &UdpSocket,
        source: SocketAddr,
        datagram: &[u8],
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(&first) = datagram.first() else {
            return Ok(());
        };
        if (first & 0x80) == 0 {
            return self.handle_offline(socket, source, datagram);
        }
        match first {
            0xC0 | 0xA0 => Ok(()),
            0x80..=0x8F => {
                let fs = FrameSet::decode(datagram).map_err(|e| e.to_string())?;
                self.send_ack(socket, source, fs.seq_num)?;
                for frame in fs.frames {
                    // Reliable retransmissions must be discarded before game
                    // batch decryption: the Bedrock CTR stream advances once per
                    // unique batch, so decrypting a duplicate frame desyncs the
                    // cipher.
                    if let Some(reliable_index) = frame.reliable_index
                        && !self.seen_reliable.insert(reliable_index)
                    {
                        continue;
                    }
                    let payload = if let Some(split) = frame.split {
                        match self
                            .reassembler
                            .push_at(split, frame.body, now_ms)
                            .map_err(|e| e.to_string())?
                        {
                            Some(full) => full,
                            None => continue,
                        }
                    } else {
                        frame.body
                    };
                    if payload.first() == Some(&0xFE) {
                        self.handle_game_payload(socket, source, &payload)?;
                    } else {
                        match ConnectedPacket::decode(&payload).map_err(|e| e.to_string())? {
                            ConnectedPacket::ConnectionRequest { request_time, .. } => {
                                let accepted = ConnectedPacket::ConnectionRequestAccepted {
                                    client_address: SystemAddress(source),
                                    system_index: 0,
                                    internal_addresses: vec![unspecified_v4(); 20],
                                    ping_time: request_time,
                                    pong_time: now_ms as i64,
                                }
                                .encode();
                                self.send_reliable(socket, source, accepted)?;
                            }
                            ConnectedPacket::NewIncomingConnection { .. } => {}
                            ConnectedPacket::ConnectedPing { ping_time } => {
                                self.report.pings_handled += 1;
                                let pong = ConnectedPacket::ConnectedPong {
                                    ping_time,
                                    pong_time: now_ms as i64,
                                }
                                .encode();
                                self.send_frame(socket, source, Reliability::Unreliable, pong)?;
                            }
                            ConnectedPacket::DisconnectionNotification => {
                                self.report.disconnect_notification_seen = true;
                            }
                            other => {
                                return Err(format!("unexpected connected packet {other:?}"));
                            }
                        }
                    }
                }
                Ok(())
            }
            other => Err(format!("unexpected datagram id 0x{other:02X}")),
        }
    }
}

fn default_pack_data() -> Vec<u8> {
    let mut pack_data = Vec::with_capacity(PACK_DATA_LEN);
    pack_data.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0xFF, 0x80]);
    pack_data.extend((0..309).map(|i| (i * 37 % 251) as u8));
    pack_data
}

fn run_fake_server(
    socket: UdpSocket,
    timeout: Duration,
    pack_data: Vec<u8>,
    chunk_payload: Option<Vec<u8>>,
    chunk_sub_chunk_count: u32,
) -> Result<FakeServerReport, String> {
    let started = Instant::now();
    let mut server = FakeServer::new(pack_data, chunk_payload, chunk_sub_chunk_count);
    let mut buffer = [0u8; 65_535];
    loop {
        if server.report.disconnect_notification_seen {
            return Ok(server.report);
        }
        if started.elapsed() > timeout {
            return Err(format!("fake server timed out: {:?}", server.report));
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                let now_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                server.handle_datagram(&socket, source, &buffer[..length], now_ms)?;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(format!("fake server recv failed: {error}")),
        }
    }
}
