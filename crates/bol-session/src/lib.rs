//! Integrated Bedrock Edition (`1.21.51` / `1.21.50`, protocol `766`) client
//! connection state machine uniting `bol-raknet`, `bol-protocol`, and `bol-auth`.
//!
//! Full end-to-end transition:
//! `RakNet Connected -> RequestNetworkSettings -> NetworkSettings (compression on)
//!  -> Login -> ServerToClientHandshake (ECDH P-384 + AES-256-CTR on)
//!  -> ClientToServerHandshake -> PlayStatus(LoginSuccess)
//!  -> ResourcePacksInfo -> HaveAllPacks -> ResourcePackStack -> Completed
//!  -> RequestChunkRadius -> ChunkRadiusUpdated -> PlayStatus(PlayerSpawn)
//!  -> SetLocalPlayerAsInitialized -> Playing`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bol_auth::{
    AuthError, OfflineLoginRequest, SessionKeyPair, build_offline_login, verify_es384_jwt,
};
use bol_codec::{ByteReader, PacketHeader};
use bol_core::TargetVersion;
use bol_protocol::{
    BatchCodec, BedrockCipher, CHUNK_RADIUS_UPDATED_ID, ChunkRadiusUpdated,
    ClientToServerHandshake, DISCONNECT_ID, Disconnect, LEVEL_CHUNK_ID, Login,
    NETWORK_SETTINGS_ID, NetworkSettings, PLAY_STATUS_ID, PlayStatus, ProtocolError,
    RESOURCE_PACK_STACK_ID,
    RESOURCE_PACKS_INFO_ID, RequestChunkRadius, RequestNetworkSettings, ResourcePackClientResponse,
    ResourcePackResponseStatus, ResourcePackStack, ResourcePacksInfo,
    SERVER_TO_CLIENT_HANDSHAKE_ID, START_GAME_ID, ServerToClientHandshake,
    SetLocalPlayerAsInitialized, StartGamePrefix,
};
pub use bol_protocol::{
    LevelChunk, SUBCHUNK_REQUEST_MODE_LIMITED, SUBCHUNK_REQUEST_MODE_LIMITLESS,
};
use std::fmt;
use std::mem;
use uuid::Uuid;

/// Result alias for session driver operations.
pub type Result<T> = std::result::Result<T, SessionError>;

/// Errors produced during the Bedrock client session lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// Protocol framing/crypto/codec failure.
    Protocol(ProtocolError),
    /// Authentication or ECDH/JWT failure.
    Auth(AuthError),
    /// Handshake JWT payload missing `salt` claim or invalid Base64.
    InvalidHandshakeSalt,
    /// Server rejected login via a failure `PlayStatus`.
    LoginFailed(PlayStatus),
    /// Server disconnected the client.
    ServerDisconnected {
        /// Numeric disconnect reason.
        reason: i32,
        /// Display message (empty if hidden).
        message: String,
    },
    /// The pending chunk queue exceeded [`MAX_PENDING_CHUNKS`]; the
    /// caller is expected to drain with [`Self::take_chunks`] every frame.
    ChunkQueueOverflow,
}

impl From<ProtocolError> for SessionError {
    fn from(value: ProtocolError) -> Self {
        Self::Protocol(value)
    }
}

impl From<AuthError> for SessionError {
    fn from(value: AuthError) -> Self {
        Self::Auth(value)
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(e) => write!(f, "protocol error: {e}"),
            Self::Auth(e) => write!(f, "auth error: {e}"),
            Self::InvalidHandshakeSalt => f.write_str("missing or invalid handshake salt"),
            Self::LoginFailed(status) => write!(f, "login failed with PlayStatus::{status:?}"),
            Self::ServerDisconnected { reason, message } => {
                write!(f, "server disconnected (reason={reason}): {message}")
            }
            Self::ChunkQueueOverflow => {
                f.write_str("pending chunk queue overflowed; drain take_chunks more often")
            }
        }
    }
}

impl std::error::Error for SessionError {}

/// Current Bedrock game-protocol state machine phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameSessionPhase {
    /// Connected at RakNet layer; awaiting `RequestNetworkSettings` send.
    AwaitingStart,
    /// Waiting for `NetworkSettings` (`0x8F`).
    AwaitingNetworkSettings,
    /// Waiting for `ServerToClientHandshake` (`0x03`) or `PlayStatus(LoginSuccess)`.
    LoggingIn,
    /// Negotiating resource packs (`0x06` / `0x07` / `0x08`).
    NegotiatingPacks,
    /// Logged in; requesting chunks & waiting for `PlayerSpawn`.
    Spawning,
    /// Active gameplay loop.
    Playing,
    /// Disconnected cleanly or via error.
    Disconnected,
}

/// Upper bound on buffered `LevelChunk` packets awaiting the caller's
/// [`GameClientSession::take_chunks`] drain (bounded memory; a real BDS
/// sends a few hundred chunks per spawn at radius 8-16).
pub const MAX_PENDING_CHUNKS: usize = 4096;

/// Sans-I/O protocol-`766` client game session driver.
pub struct GameClientSession {
    version: TargetVersion,
    username: String,
    server_address: String,
    keypair: SessionKeyPair,
    batch: BatchCodec,
    phase: GameSessionPhase,
    encryption_enabled: bool,
    packs_info_seen: bool,
    desired_chunk_radius: i32,
    max_chunk_radius: u8,
    local_runtime_id: u64,
    /// Buffered `LevelChunk` packets (Spawning/Playing), drained by the
    /// caller through [`GameClientSession::take_chunks`] (`IMPL-035`).
    chunks: Vec<LevelChunk>,
    /// Authoritative spawn pose from the last `StartGame` prefix.
    player_position: Option<[f32; 3]>,
}

impl fmt::Debug for GameClientSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameClientSession")
            .field("version", &self.version)
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}

impl GameClientSession {
    /// Creates a new client session starting at [`GameSessionPhase::AwaitingStart`].
    pub fn new(
        version: TargetVersion,
        username: String,
        server_address: String,
        keypair: SessionKeyPair,
        desired_chunk_radius: i32,
    ) -> Self {
        Self {
            version,
            username,
            server_address,
            keypair,
            batch: BatchCodec::new(),
            phase: GameSessionPhase::AwaitingStart,
            encryption_enabled: false,
            packs_info_seen: false,
            desired_chunk_radius: desired_chunk_radius.clamp(0, 16),
            max_chunk_radius: 16,
            local_runtime_id: 1,
            chunks: Vec::new(),
            player_position: None,
        }
    }

    /// Returns the current lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> GameSessionPhase {
        self.phase
    }

    /// Drains every buffered `LevelChunk` packet (`IMPL-035`); call once
    /// per frame — real servers stream a few hundred chunks at spawn.
    pub fn take_chunks(&mut self) -> Vec<LevelChunk> {
        mem::take(&mut self.chunks)
    }

    /// Number of `LevelChunk` packets currently buffered.
    #[must_use]
    pub fn pending_chunks(&self) -> usize {
        self.chunks.len()
    }

    /// The authoritative spawn pose from the last `StartGame` prefix
    /// (`[x, y, z]`), `None` before `StartGame`.
    #[must_use]
    pub const fn player_position(&self) -> Option<[f32; 3]> {
        self.player_position
    }

    /// Returns the encoded initial `RequestNetworkSettings` batch (`0xFE...`, no comp byte).
    pub fn start(&mut self) -> Result<Vec<u8>> {
        if self.phase != GameSessionPhase::AwaitingStart {
            return Err(SessionError::Protocol(
                ProtocolError::InvalidStateTransition("session already started"),
            ));
        }
        let rns = RequestNetworkSettings {
            client_protocol: self.version.protocol_version(),
        }
        .encode();
        self.phase = GameSessionPhase::AwaitingNetworkSettings;
        Ok(self.batch.encode_batch(&[&rns])?)
    }

    /// Processes one incoming RakNet game payload (`0xFE...`) and returns zero or more
    /// outgoing game payloads to queue back onto RakNet.
    pub fn handle_game_payload(
        &mut self,
        payload: &[u8],
        now_unix_secs: i64,
    ) -> Result<Vec<Vec<u8>>> {
        if self.phase == GameSessionPhase::Disconnected {
            return Err(SessionError::Protocol(
                ProtocolError::InvalidStateTransition("session disconnected"),
            ));
        }
        let packets = self.batch.decode_batch(payload)?;
        let mut outgoing = Vec::new();
        let mut iter = packets.into_iter();
        while let Some(pkt) = iter.next() {
            let mut r = ByteReader::new(&pkt);
            let hdr = match PacketHeader::decode(&mut r) {
                Ok(h) => h,
                Err(_) => continue,
            };
            match hdr.packet_id {
                DISCONNECT_ID => {
                    let d = Disconnect::decode(&pkt)?;
                    self.phase = GameSessionPhase::Disconnected;
                    return Err(SessionError::ServerDisconnected {
                        reason: d.reason,
                        message: d.message,
                    });
                }
                NETWORK_SETTINGS_ID if self.phase == GameSessionPhase::AwaitingNetworkSettings => {
                    if iter.next().is_some() {
                        return Err(SessionError::Protocol(
                            ProtocolError::InvalidStateTransition(
                                "trailing packet after NetworkSettings",
                            ),
                        ));
                    }
                    let ns = NetworkSettings::decode(&pkt)?;
                    let alg = ns.algorithm()?;
                    let offline = build_offline_login(
                        &self.keypair,
                        &OfflineLoginRequest {
                            username: &self.username,
                            version: self.version,
                            server_address: &self.server_address,
                            language_code: "en_US",
                            device_id: Uuid::new_v4(),
                            client_random_id: now_unix_secs,
                        },
                        now_unix_secs,
                    )?;
                    let login = Login {
                        client_protocol: self.version.protocol_version(),
                        chain_json: offline.chain_json,
                        client_data_jwt: offline.client_data_jwt,
                    }
                    .encode();
                    self.batch
                        .enable_compression(alg, ns.compression_threshold)?;
                    self.phase = GameSessionPhase::LoggingIn;
                    outgoing.push(self.batch.encode_batch(&[&login])?);
                }
                SERVER_TO_CLIENT_HANDSHAKE_ID if self.phase == GameSessionPhase::LoggingIn => {
                    if iter.next().is_some() {
                        return Err(SessionError::Protocol(
                            ProtocolError::InvalidStateTransition(
                                "trailing packet after ServerToClientHandshake",
                            ),
                        ));
                    }
                    let hs = ServerToClientHandshake::decode(&pkt)?;
                    let (header, claims_bytes) = verify_es384_jwt(&hs.jwt, None)?;
                    let claims: serde_json::Value = serde_json::from_slice(&claims_bytes)
                        .map_err(|e| AuthError::Json(e.to_string()))?;
                    let salt_b64 = claims
                        .get("salt")
                        .and_then(|v| v.as_str())
                        .ok_or(SessionError::InvalidHandshakeSalt)?;
                    let salt = STANDARD
                        .decode(salt_b64)
                        .map_err(|_| SessionError::InvalidHandshakeSalt)?;
                    if salt.len() != 16 {
                        return Err(SessionError::InvalidHandshakeSalt);
                    }
                    let shared = self.keypair.ecdh_shared_secret(&header.x5u)?;
                    self.batch
                        .enable_encryption(BedrockCipher::from_ecdh(&salt, &shared))?;
                    self.encryption_enabled = true;

                    let ack = ClientToServerHandshake.encode();
                    outgoing.push(self.batch.encode_batch(&[&ack])?);
                }
                PLAY_STATUS_ID => match PlayStatus::decode(&pkt)? {
                    PlayStatus::LoginSuccess
                        if self.phase == GameSessionPhase::LoggingIn && self.encryption_enabled =>
                    {
                        self.phase = GameSessionPhase::NegotiatingPacks;
                    }
                    PlayStatus::PlayerSpawn if self.phase == GameSessionPhase::Spawning => {
                        let init = SetLocalPlayerAsInitialized {
                            entity_runtime_id: self.local_runtime_id,
                        }
                        .encode();
                        self.phase = GameSessionPhase::Playing;
                        outgoing.push(self.batch.encode_batch(&[&init])?);
                    }
                    PlayStatus::LoginSuccess | PlayStatus::PlayerSpawn => {}
                    failure => {
                        self.phase = GameSessionPhase::Disconnected;
                        return Err(SessionError::LoginFailed(failure));
                    }
                },
                RESOURCE_PACKS_INFO_ID
                    if self.phase == GameSessionPhase::NegotiatingPacks
                        && !self.packs_info_seen =>
                {
                    let _info = ResourcePacksInfo::decode(&pkt)?;
                    self.packs_info_seen = true;
                    let resp = ResourcePackClientResponse {
                        response: ResourcePackResponseStatus::HaveAllPacks,
                        packs_to_download: vec![],
                    }
                    .encode()?;
                    outgoing.push(self.batch.encode_batch(&[&resp])?);
                }
                RESOURCE_PACK_STACK_ID
                    if self.phase == GameSessionPhase::NegotiatingPacks && self.packs_info_seen =>
                {
                    let _stack = ResourcePackStack::decode(&pkt)?;
                    let resp = ResourcePackClientResponse {
                        response: ResourcePackResponseStatus::Completed,
                        packs_to_download: vec![],
                    }
                    .encode()?;
                    let rcr = RequestChunkRadius {
                        chunk_radius: self.desired_chunk_radius,
                        max_chunk_radius: self.max_chunk_radius,
                    }
                    .encode();
                    self.phase = GameSessionPhase::Spawning;
                    outgoing.push(self.batch.encode_batch(&[&resp, &rcr])?);
                }
                CHUNK_RADIUS_UPDATED_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    let _ = ChunkRadiusUpdated::decode(&pkt)?;
                }
                START_GAME_ID if self.phase == GameSessionPhase::Spawning => {
                    let sg = StartGamePrefix::decode(&pkt)?;
                    self.local_runtime_id = sg.entity_runtime_id;
                    self.player_position = Some(sg.player_position);
                }
                LEVEL_CHUNK_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    let chunk = LevelChunk::decode(&pkt)?;
                    if self.chunks.len() >= MAX_PENDING_CHUNKS {
                        return Err(SessionError::ChunkQueueOverflow);
                    }
                    self.chunks.push(chunk);
                }
                _ => {}
            }
        }
        Ok(outgoing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_auth::sign_es384_jwt;
    use bol_codec::CompressionAlgorithm;
    use bol_protocol::TexturePackInfo;
    use serde::Serialize;

    #[test]
    fn full_loopback_handshake_to_playing_state() {
        let client_kp = SessionKeyPair::generate().unwrap();
        let server_kp = SessionKeyPair::generate().unwrap();
        let mut client = GameClientSession::new(
            TargetVersion::V1_21_51,
            "BolTester".into(),
            "127.0.0.1:19132".into(),
            client_kp,
            8,
        );
        let mut server_batch = BatchCodec::new();

        // 1. C->S RequestNetworkSettings
        let c1 = client.start().unwrap();
        let s_rx1 = server_batch.decode_batch(&c1).unwrap();
        let rns = RequestNetworkSettings::decode(&s_rx1[0]).unwrap();
        assert_eq!(rns.client_protocol, 766);

        // 2. S->C NetworkSettings (raw DEFLATE, threshold = 1)
        let ns = NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: 0,
            client_throttle: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        }
        .encode();
        let s1 = server_batch.encode_batch(&[&ns]).unwrap();
        server_batch
            .enable_compression(CompressionAlgorithm::Deflate, 1)
            .unwrap();
        let c_out2 = client.handle_game_payload(&s1, 1_700_000_000).unwrap();
        assert_eq!(client.phase(), GameSessionPhase::LoggingIn);

        // 3. Server receives Login, derives ECDH key, replies with ServerToClientHandshake
        let s_rx2 = server_batch.decode_batch(&c_out2[0]).unwrap();
        let login = Login::decode(&s_rx2[0]).unwrap();
        assert_eq!(login.client_protocol, 766);
        let (_, client_data_payload) = verify_es384_jwt(&login.client_data_jwt, None).unwrap();
        assert!(client_data_payload.windows(7).any(|w| w == b"1.21.51"));
        let (client_hdr, _) = verify_es384_jwt(&login.client_data_jwt, None).unwrap();

        #[derive(Serialize)]
        struct SaltClaims {
            salt: String,
        }
        let salt = [0x5Au8; 16];
        let hs_jwt = sign_es384_jwt(
            &server_kp,
            &SaltClaims {
                salt: STANDARD.encode(salt),
            },
        )
        .unwrap();
        let s2 = server_batch
            .encode_batch(&[&ServerToClientHandshake { jwt: hs_jwt }.encode()])
            .unwrap();
        let server_shared = server_kp.ecdh_shared_secret(&client_hdr.x5u).unwrap();
        server_batch
            .enable_encryption(BedrockCipher::from_ecdh(&salt, &server_shared))
            .unwrap();

        // 4. Client enables AES-256-CTR and sends encrypted ClientToServerHandshake
        let c_out3 = client.handle_game_payload(&s2, 1_700_000_001).unwrap();
        let s_rx3 = server_batch.decode_batch(&c_out3[0]).unwrap();
        assert_eq!(
            ClientToServerHandshake::decode(&s_rx3[0]).unwrap(),
            ClientToServerHandshake
        );

        // 5. Encrypted PlayStatus(LoginSuccess) + ResourcePacksInfo
        let s3 = server_batch
            .encode_batch(&[
                &PlayStatus::LoginSuccess.encode(),
                &ResourcePacksInfo {
                    texture_pack_required: false,
                    has_addons: false,
                    has_scripts: false,
                    world_template_uuid: [0; 16],
                    world_template_version: String::new(),
                    texture_packs: vec![TexturePackInfo {
                        uuid: [9; 16],
                        version: "1.0.0".into(),
                        size: 123,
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
                .unwrap(),
            ])
            .unwrap();
        let c_out4 = client.handle_game_payload(&s3, 1_700_000_002).unwrap();
        let s_rx4 = server_batch.decode_batch(&c_out4[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&s_rx4[0])
                .unwrap()
                .response,
            ResourcePackResponseStatus::HaveAllPacks
        );

        // 6. ResourcePackStack -> Completed + RequestChunkRadius(8, 16)
        let s4 = server_batch
            .encode_batch(&[&ResourcePackStack {
                texture_pack_required: false,
                behaviour_packs: vec![],
                texture_packs: vec![],
                base_game_version: "1.21.51".into(),
                experiments: vec![],
                experiments_previously_toggled: false,
                include_editor_packs: false,
            }
            .encode()])
            .unwrap();
        let c_out5 = client.handle_game_payload(&s4, 1_700_000_003).unwrap();
        let s_rx5 = server_batch.decode_batch(&c_out5[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&s_rx5[0])
                .unwrap()
                .response,
            ResourcePackResponseStatus::Completed
        );
        assert_eq!(
            RequestChunkRadius::decode(&s_rx5[1]).unwrap(),
            RequestChunkRadius {
                chunk_radius: 8,
                max_chunk_radius: 16
            }
        );

        // 7. StartGame prefix (dynamic runtime ID 777) + ChunkRadiusUpdated + PlayerSpawn
        let sg = StartGamePrefix {
            entity_unique_id: -77,
            entity_runtime_id: 777,
            player_game_mode: 0,
            player_position: [0.0, 64.0, 0.0],
            pitch: 0.0,
            yaw: 0.0,
        }
        .encode();
        let s5 = server_batch
            .encode_batch(&[
                &sg,
                &ChunkRadiusUpdated { chunk_radius: 8 }.encode(),
                &PlayStatus::PlayerSpawn.encode(),
            ])
            .unwrap();
        let c_out6 = client.handle_game_payload(&s5, 1_700_000_004).unwrap();
        assert_eq!(client.phase(), GameSessionPhase::Playing);
        let s_rx6 = server_batch.decode_batch(&c_out6[0]).unwrap();
        assert_eq!(
            SetLocalPlayerAsInitialized::decode(&s_rx6[0])
                .unwrap()
                .entity_runtime_id,
            777
        );

        // 8. StartGame position captured for the renderer/camera.
        assert_eq!(client.player_position(), Some([0.0, 64.0, 0.0]));

        // 9. Chunks stream in Playing phase and are buffered for the caller.
        let chunk = LevelChunk {
            position: [5, -3],
            dimension: 0,
            sub_chunk_count: 1,
            highest_sub_chunk: None,
            cache_enabled: false,
            blob_hashes: Vec::new(),
            raw_payload: vec![0xAB, 0xCD],
        };
        let s7 = server_batch.encode_batch(&[&chunk.encode()]).unwrap();
        client.handle_game_payload(&s7, 1_700_000_005).unwrap();
        assert_eq!(client.pending_chunks(), 1);
        let drained = client.take_chunks();
        assert_eq!(client.pending_chunks(), 0);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].position, [5, -3]);
        assert_eq!(drained[0].raw_payload, vec![0xAB, 0xCD]);
    }

    #[test]
    fn raknet_carries_game_session_start_batch() {
        use bol_raknet::{ClientSession, SessionEvent, SessionState};
        use std::net::SocketAddr;

        let addr: SocketAddr = "127.0.0.1:19132".parse().unwrap();
        let mut rak = ClientSession::new(addr, -7, 0);
        let mut out = Vec::new();
        rak.start(0, &mut out);
        assert_eq!(rak.state(), SessionState::OpenConn1);
        let mut game = GameClientSession::new(
            TargetVersion::V1_21_51,
            "Tester".into(),
            "127.0.0.1:19132".into(),
            SessionKeyPair::generate().unwrap(),
            8,
        );
        let wire = game.start().unwrap();
        assert_eq!(wire[0], 0xFE);
        assert!(rak.queue_game_payload(wire, 1, &mut out).is_err());
        let _ = SessionEvent::Connected { mtu: 1400 };
    }
}
