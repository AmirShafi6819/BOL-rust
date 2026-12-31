//! Integrated Bedrock Edition (`1.21.51` / `1.21.50`, protocol `766`) client
//! connection state machine uniting `bol-raknet`, `bol-protocol`, and `bol-auth`.
//!
//! Full end-to-end transition:
//! `RakNet Connected -> RequestNetworkSettings -> NetworkSettings (compression on)
//!  -> Login -> ServerToClientHandshake (ECDH P-384 + AES-256-CTR on)
//!  -> ClientToServerHandshake -> PlayStatus(LoginSuccess)
//!  -> ResourcePacksInfo -> HaveAllPacks -> ResourcePackStack -> Completed
//!  -> StartGame -> RequestChunkRadius -> ChunkRadiusUpdated
//!  -> PlayStatus(PlayerSpawn) -> SetLocalPlayerAsInitialized -> Playing`.
//!
//! [`connection`] provides the live UDP driver over `std::net::UdpSocket`.

pub mod connection;
/// Microsoft/Xbox Live authentication coordination for client sessions.
pub mod online_auth;
/// Loopback fake Bedrock server for integration tests (`test-support` feature only).
#[cfg(feature = "test-support")]
pub mod testing;

pub use bol_auth::{
    AuthError, AuthMode, AuthTitle, DeviceCodePrompt, MicrosoftAuthContext,
    MicrosoftAuthCredentials, SessionKeyPair,
};
pub use bol_core::TargetVersion;
pub use connection::{ClientConnection, ConnectionConfig, ConnectionError, ConnectionEvent};
pub use online_auth::{OnlineAuthMaterial, OnlineAuthenticator};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bol_auth::{OfflineLoginRequest, build_offline_login, verify_es384_jwt};
use bol_codec::{ByteReader, PacketHeader};
use bol_protocol::{
    BatchCodec, BedrockCipher, CHUNK_RADIUS_UPDATED_ID, COMMAND_OUTPUT_ID, CONTAINER_CLOSE_ID,
    CONTAINER_OPEN_ID, CONTAINER_SET_DATA_ID, CORRECT_PLAYER_MOVE_PREDICTION_ID, CRAFTING_DATA_ID,
    ChunkRadiusUpdated, ClientToServerHandshake, CommandOutput, ContainerClose, ContainerOpen,
    ContainerSetData, CorrectPlayerMovePrediction, CraftingData, DISCONNECT_ID, Disconnect,
    INVENTORY_CONTENT_ID, INVENTORY_SLOT_ID, ITEM_STACK_RESPONSE_ID, InventoryContent,
    InventorySlot, ItemStackResponsePacket, LEVEL_CHUNK_ID, Login, MAX_RESOURCE_PACK_CHUNK_BYTES,
    MODAL_FORM_REQUEST_ID, MOVE_PLAYER_ID, ModalFormRequest, MovePlayer, NETWORK_SETTINGS_ID,
    NetworkSettings, PLAY_STATUS_ID, PlayStatus, ProtocolError, RESOURCE_PACK_CHUNK_DATA_ID,
    RESOURCE_PACK_DATA_INFO_ID, RESOURCE_PACK_STACK_ID, RESOURCE_PACKS_INFO_ID, RequestChunkRadius,
    RequestNetworkSettings, ResourcePackChunkData, ResourcePackChunkRequest,
    ResourcePackClientResponse, ResourcePackDataInfo, ResourcePackResponseStatus,
    ResourcePackStack, ResourcePacksInfo, SERVER_TO_CLIENT_HANDSHAKE_ID, SET_TIME_ID, SET_TITLE_ID,
    START_GAME_ID, ServerToClientHandshake, SetLocalPlayerAsInitialized, SetTime, SetTitle,
    TEXT_ID, TOAST_REQUEST_ID, TextPacket, ToastRequest, UPDATE_BLOCK_ID, UpdateBlock,
};
use sha2::{Digest, Sha256};
use std::fmt;
use std::mem;
use uuid::Uuid;

const MAX_RESOURCE_PACK_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RESOURCE_PACK_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RESOURCE_PACK_CHUNKS: u32 = 65_536;

/// Re-exports for consumers that must not depend on `bol-protocol` directly
/// (client layer edges per ADR-0008): streamed chunk packets and their
/// subchunk-count sentinels.
pub use bol_protocol::{
    BlockPaletteEntry, LevelChunk, SUBCHUNK_REQUEST_MODE_LIMITED, SUBCHUNK_REQUEST_MODE_LIMITLESS,
    StartGame, Tag, canonical_block_state_hash,
};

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
    /// Resource-pack transfer metadata, chunk ordering, or integrity failed.
    ResourcePack(String),
    /// The pending chunk queue exceeded [`MAX_PENDING_CHUNKS`]; the caller
    /// is expected to drain with [`GameClientSession::take_chunks`] (or the
    /// [`crate::ClientConnection`] equivalent) every poll.
    ChunkQueueOverflow,
    /// The pending chunk queue exceeded [`MAX_PENDING_CHUNK_BYTES`] of retained
    /// raw payload bytes before enqueueing another chunk.
    ChunkQueueBytesExceeded {
        /// Raw payload bytes already buffered.
        pending_bytes: usize,
        /// Raw payload bytes of the rejected incoming chunk.
        incoming_bytes: usize,
        /// Maximum retained raw payload bytes.
        limit: usize,
    },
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
            Self::ResourcePack(message) => write!(f, "resource pack error: {message}"),
            Self::ChunkQueueOverflow => {
                f.write_str("pending chunk queue overflowed; drain take_chunks more often")
            }
            Self::ChunkQueueBytesExceeded {
                pending_bytes,
                incoming_bytes,
                limit,
            } => write!(
                f,
                "pending chunk payload bytes exceeded limit: {pending_bytes} + {incoming_bytes} > {limit}"
            ),
        }
    }
}

impl std::error::Error for SessionError {}

/// A verified resource-pack archive downloaded from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedResourcePack {
    /// Pack UUID string from `ResourcePacksInfo`.
    pub pack_id: String,
    /// Pack semantic version from `ResourcePacksInfo`.
    pub version: String,
    /// Optional pack content key from `ResourcePacksInfo` (empty if unencrypted).
    pub content_key: String,
    /// `ResourcePackType` byte from `ResourcePackDataInfo`.
    pub pack_type: u8,
    /// Complete compressed pack archive bytes whose SHA-256 matched `ResourcePackDataInfo`.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ResourcePackTransfer {
    pack_id: String,
    max_chunk_size: usize,
    chunk_count: u32,
    compressed_size: u64,
    sha256: [u8; 32],
    pack_type: u8,
}

#[derive(Debug)]
struct PendingResourcePack {
    pack_id: String,
    download_id: String,
    content_id: String,
    version: String,
    content_key: String,
    data_info: Option<ResourcePackTransfer>,
    received: Vec<u8>,
    next_chunk: u32,
    complete: bool,
}

/// High-level protocol events emitted while processing incoming batches.
#[derive(Debug, Clone, PartialEq)]
pub enum GameSessionEvent {
    /// Server sent `NetworkSettings` and compression is now enabled.
    NetworkSettings {
        /// Negotiated compression threshold.
        compression_threshold: u16,
    },
    /// ECDH handshake completed and AES-256-CTR encryption is active.
    EncryptionEnabled,
    /// Server accepted login via `PlayStatus::LoginSuccess`.
    LoginSuccess,
    /// Server announced resource packs (`0x06`).
    ResourcePacksInfo {
        /// Whether the server requires its resource packs.
        texture_pack_required: bool,
        /// Number of texture pack entries advertised.
        pack_count: usize,
    },
    /// A server resource pack finished downloading and passed size/SHA-256 verification.
    ResourcePackDownloaded {
        /// Pack UUID string.
        pack_id: String,
        /// Archive byte length.
        size: usize,
    },
    /// Server sent the active resource/behavior pack stack (`0x07`).
    ResourcePackStack {
        /// Number of texture and behavior pack entries in the stack.
        pack_count: usize,
    },
    /// Server sent a full decoded `StartGame` (`0x0B`) packet.
    StartGame(Box<StartGame>),
    /// Server sent `PlayStatus::PlayerSpawn`; the client is now playing.
    PlayerSpawn,
    /// Server sent a single block update (`0x15`).
    UpdateBlock(Box<UpdateBlock>),
    /// Server sent world time (`0x0A`).
    SetTime(i32),
    /// Server sent an authoritative movement correction (`0xA1`).
    CorrectPlayerMovePrediction(Box<CorrectPlayerMovePrediction>),
    /// Authoritative player movement or teleport.
    MovePlayer(Box<MovePlayer>),
    /// Server sent chat, system, or translated text (`0x09`).
    Text(Box<TextPacket>),
    /// Server opened a container window (`0x2E`).
    ContainerOpen(ContainerOpen),
    /// Server closed a container window (`0x2F`).
    ContainerClose(ContainerClose),
    /// Server sent title/subtitle/actionbar text (`0x58`).
    SetTitle(Box<SetTitle>),
    /// Server sent a modal/form request (`0x64`).
    ModalFormRequest(Box<ModalFormRequest>),
    /// Server sent a toast notification (`0xBA`).
    ToastRequest(Box<ToastRequest>),
    /// Server sent full container contents (`0x31`).
    InventoryContent(Box<InventoryContent>),
    /// Server updated one inventory slot (`0x32`).
    InventorySlot(Box<InventorySlot>),
    /// Server updated container property data (`0x33`).
    ContainerSetData(ContainerSetData),
    /// Server sent crafting recipes (`0x34`).
    CraftingData(Box<CraftingData>),
    /// Server answered item stack requests (`0x94`).
    ItemStackResponse(Box<ItemStackResponsePacket>),
    /// Server sent command output (`0x4F`).
    CommandOutput(Box<CommandOutput>),
}

/// Outgoing batches and protocol events produced by one incoming game payload.
#[derive(Debug, Default, PartialEq)]
pub struct GameSessionOutcome {
    /// Outgoing `0xFE...` game payloads to queue onto RakNet in order.
    pub outgoing: Vec<Vec<u8>>,
    /// Protocol events observed while processing the payload.
    pub events: Vec<GameSessionEvent>,
}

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
/// Upper bound on retained raw `LevelChunk` payload bytes awaiting the
/// caller's [`GameClientSession::take_chunks`] drain (`64 MiB`). Enforced
/// before enqueueing so a malicious or oversized stream cannot retain
/// gigabytes in the queue; draining resets the accounting.
pub const MAX_PENDING_CHUNK_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
enum SessionLogin {
    Offline { username: String },
    Online(MicrosoftAuthCredentials),
}

/// Sans-I/O protocol-`766` client game session driver.
pub struct GameClientSession {
    version: TargetVersion,
    login: SessionLogin,
    server_address: String,
    device_id: Uuid,
    keypair: SessionKeyPair,
    batch: BatchCodec,
    phase: GameSessionPhase,
    encryption_enabled: bool,
    packs_info_seen: bool,
    have_all_packs_sent: bool,
    pending_packs: Vec<PendingResourcePack>,
    active_pack: Option<usize>,
    downloaded_packs: Vec<DownloadedResourcePack>,
    desired_chunk_radius: i32,
    max_chunk_radius: u8,
    local_runtime_id: u64,
    /// Buffered `LevelChunk` packets (Spawning/Playing), drained by the
    /// caller through [`GameClientSession::take_chunks`] (`M2-001`).
    chunks: Vec<LevelChunk>,
    /// Total raw payload bytes of [`Self::chunks`].
    chunk_bytes: usize,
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
    /// Creates a new offline-mode client session starting at
    /// [`GameSessionPhase::AwaitingStart`].
    pub fn new(
        version: TargetVersion,
        username: String,
        server_address: String,
        keypair: SessionKeyPair,
        desired_chunk_radius: i32,
    ) -> Self {
        Self::with_login(
            version,
            server_address,
            keypair,
            SessionLogin::Offline { username },
            desired_chunk_radius,
        )
    }

    /// Creates a new online client session using verified Microsoft/Xbox Live
    /// login material.
    ///
    /// The same `keypair` that signed the online chain and `clientData` must
    /// be passed so the post-login ECDH handshake uses the chain identity key.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Auth`] if the credentials are not
    /// [`AuthMode::MicrosoftOnline`] or are missing their chain/`clientData`.
    pub fn new_online(
        version: TargetVersion,
        server_address: String,
        keypair: SessionKeyPair,
        credentials: MicrosoftAuthCredentials,
        desired_chunk_radius: i32,
    ) -> Result<Self> {
        if credentials.mode != AuthMode::MicrosoftOnline {
            return Err(SessionError::Auth(AuthError::InvalidResponse(
                "online session requires MicrosoftOnline credentials",
            )));
        }
        if credentials.chain_json.trim().is_empty() || credentials.client_data_jwt.trim().is_empty()
        {
            return Err(SessionError::Auth(AuthError::InvalidResponse(
                "online credentials are missing chain or clientData",
            )));
        }
        Ok(Self::with_login(
            version,
            server_address,
            keypair,
            SessionLogin::Online(credentials),
            desired_chunk_radius,
        ))
    }

    fn with_login(
        version: TargetVersion,
        server_address: String,
        keypair: SessionKeyPair,
        login: SessionLogin,
        desired_chunk_radius: i32,
    ) -> Self {
        Self {
            version,
            login,
            server_address,
            device_id: Uuid::new_v4(),
            keypair,
            batch: BatchCodec::new(),
            phase: GameSessionPhase::AwaitingStart,
            encryption_enabled: false,
            packs_info_seen: false,
            have_all_packs_sent: false,
            pending_packs: Vec::new(),
            active_pack: None,
            downloaded_packs: Vec::new(),
            desired_chunk_radius: desired_chunk_radius.clamp(0, 16),
            max_chunk_radius: 16,
            local_runtime_id: 1,
            chunks: Vec::new(),
            chunk_bytes: 0,
        }
    }

    /// Returns the explicit authentication mode used by this session.
    #[must_use]
    pub const fn login_mode(&self) -> AuthMode {
        match &self.login {
            SessionLogin::Offline { .. } => AuthMode::Offline,
            SessionLogin::Online(_) => AuthMode::MicrosoftOnline,
        }
    }

    /// Overrides the device UUID sent in the offline login `clientData` JWT.
    #[must_use]
    pub const fn with_device_id(mut self, device_id: Uuid) -> Self {
        self.device_id = device_id;
        self
    }

    /// Returns verified resource packs downloaded during the current session.
    #[must_use]
    pub fn downloaded_resource_packs(&self) -> &[DownloadedResourcePack] {
        &self.downloaded_packs
    }

    /// Removes and returns verified resource packs downloaded during the session.
    pub fn take_downloaded_resource_packs(&mut self) -> Vec<DownloadedResourcePack> {
        std::mem::take(&mut self.downloaded_packs)
    }

    /// Returns the current lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> GameSessionPhase {
        self.phase
    }

    /// Drains every buffered `LevelChunk` packet (`M2-001`); call once per
    /// poll — real servers stream a few hundred chunks at spawn.
    pub fn take_chunks(&mut self) -> Vec<LevelChunk> {
        self.chunk_bytes = 0;
        mem::take(&mut self.chunks)
    }

    /// Number of `LevelChunk` packets currently buffered.
    #[must_use]
    pub fn pending_chunks(&self) -> usize {
        self.chunks.len()
    }

    /// Total raw payload bytes of the buffered `LevelChunk` packets.
    #[must_use]
    pub fn pending_chunk_bytes(&self) -> usize {
        self.chunk_bytes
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

    /// Encodes one or more serialized protocol packets into a game batch using
    /// the current compression/encryption state.
    pub fn encode_packets(&mut self, packets: &[&[u8]]) -> Result<Vec<u8>> {
        Ok(self.batch.encode_batch(packets)?)
    }

    /// Processes one incoming RakNet game payload (`0xFE...`) and returns zero or more
    /// outgoing game payloads to queue back onto RakNet.
    pub fn handle_game_payload(
        &mut self,
        payload: &[u8],
        now_unix_secs: i64,
    ) -> Result<Vec<Vec<u8>>> {
        Ok(self
            .handle_game_payload_events(payload, now_unix_secs)?
            .outgoing)
    }

    /// Processes one incoming game payload and returns both outgoing batches and
    /// decoded lifecycle events.
    pub fn handle_game_payload_events(
        &mut self,
        payload: &[u8],
        now_unix_secs: i64,
    ) -> Result<GameSessionOutcome> {
        if self.phase == GameSessionPhase::Disconnected {
            return Err(SessionError::Protocol(
                ProtocolError::InvalidStateTransition("session disconnected"),
            ));
        }
        let packets = self.batch.decode_batch(payload)?;
        let mut outgoing = Vec::new();
        let mut events = Vec::new();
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
                    let login = match &self.login {
                        SessionLogin::Offline { username } => {
                            let offline = build_offline_login(
                                &self.keypair,
                                &OfflineLoginRequest {
                                    username,
                                    version: self.version,
                                    server_address: &self.server_address,
                                    language_code: "en_US",
                                    device_id: self.device_id,
                                    client_random_id: now_unix_secs,
                                },
                                now_unix_secs,
                            )?;
                            Login {
                                client_protocol: self.version.protocol_version(),
                                chain_json: offline.chain_json,
                                client_data_jwt: offline.client_data_jwt,
                            }
                        }
                        SessionLogin::Online(credentials) => Login {
                            client_protocol: self.version.protocol_version(),
                            chain_json: credentials.chain_json.as_str().to_owned(),
                            client_data_jwt: credentials.client_data_jwt.as_str().to_owned(),
                        },
                    }
                    .encode();
                    self.batch
                        .enable_compression(alg, ns.compression_threshold)?;
                    self.phase = GameSessionPhase::LoggingIn;
                    events.push(GameSessionEvent::NetworkSettings {
                        compression_threshold: ns.compression_threshold,
                    });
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
                    events.push(GameSessionEvent::EncryptionEnabled);

                    let ack = ClientToServerHandshake.encode();
                    outgoing.push(self.batch.encode_batch(&[&ack])?);
                }
                PLAY_STATUS_ID => match PlayStatus::decode(&pkt)? {
                    PlayStatus::LoginSuccess
                        if self.phase == GameSessionPhase::LoggingIn && self.encryption_enabled =>
                    {
                        self.phase = GameSessionPhase::NegotiatingPacks;
                        events.push(GameSessionEvent::LoginSuccess);
                    }
                    PlayStatus::PlayerSpawn if self.phase == GameSessionPhase::Spawning => {
                        let init = SetLocalPlayerAsInitialized {
                            entity_runtime_id: self.local_runtime_id,
                        }
                        .encode();
                        self.phase = GameSessionPhase::Playing;
                        events.push(GameSessionEvent::PlayerSpawn);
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
                    self.handle_resource_packs_info(&pkt, &mut events, &mut outgoing)?;
                }
                RESOURCE_PACK_DATA_INFO_ID
                    if self.phase == GameSessionPhase::NegotiatingPacks
                        && self.packs_info_seen
                        && !self.have_all_packs_sent =>
                {
                    self.handle_resource_pack_data_info(&pkt, &mut outgoing)?;
                }
                RESOURCE_PACK_CHUNK_DATA_ID
                    if self.phase == GameSessionPhase::NegotiatingPacks
                        && self.packs_info_seen
                        && !self.have_all_packs_sent =>
                {
                    self.handle_resource_pack_chunk_data(&pkt, &mut events, &mut outgoing)?;
                }
                RESOURCE_PACK_STACK_ID
                    if self.phase == GameSessionPhase::NegotiatingPacks
                        && self.have_all_packs_sent =>
                {
                    let stack = ResourcePackStack::decode(&pkt)?;
                    events.push(GameSessionEvent::ResourcePackStack {
                        pack_count: stack.texture_packs.len() + stack.behaviour_packs.len(),
                    });
                    let resp = ResourcePackClientResponse {
                        response: ResourcePackResponseStatus::Completed,
                        packs_to_download: vec![],
                    }
                    .encode()?;
                    self.phase = GameSessionPhase::Spawning;
                    outgoing.push(self.batch.encode_batch(&[&resp])?);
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
                    let sg = StartGame::decode(&pkt)?;
                    self.local_runtime_id = sg.entity_runtime_id;
                    let rcr = RequestChunkRadius {
                        chunk_radius: self.desired_chunk_radius,
                        max_chunk_radius: self.max_chunk_radius,
                    }
                    .encode();
                    events.push(GameSessionEvent::StartGame(Box::new(sg)));
                    outgoing.push(self.batch.encode_batch(&[&rcr])?);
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
                    let incoming_bytes = chunk.raw_payload.len();
                    let Some(next_bytes) = self.chunk_bytes.checked_add(incoming_bytes) else {
                        return Err(SessionError::ChunkQueueBytesExceeded {
                            pending_bytes: self.chunk_bytes,
                            incoming_bytes,
                            limit: MAX_PENDING_CHUNK_BYTES,
                        });
                    };
                    if next_bytes > MAX_PENDING_CHUNK_BYTES {
                        return Err(SessionError::ChunkQueueBytesExceeded {
                            pending_bytes: self.chunk_bytes,
                            incoming_bytes,
                            limit: MAX_PENDING_CHUNK_BYTES,
                        });
                    }
                    self.chunk_bytes = next_bytes;
                    self.chunks.push(chunk);
                }
                UPDATE_BLOCK_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::UpdateBlock(Box::new(
                        UpdateBlock::decode(&pkt)?,
                    )));
                }
                SET_TIME_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::SetTime(SetTime::decode(&pkt)?.time));
                }
                CORRECT_PLAYER_MOVE_PREDICTION_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::CorrectPlayerMovePrediction(Box::new(
                        CorrectPlayerMovePrediction::decode(&pkt)?,
                    )));
                }
                MOVE_PLAYER_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::MovePlayer(Box::new(MovePlayer::decode(
                        &pkt,
                    )?)));
                }
                TEXT_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::Text(Box::new(TextPacket::decode(&pkt)?)));
                }
                CONTAINER_OPEN_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ContainerOpen(ContainerOpen::decode(
                        &pkt,
                    )?));
                }
                CONTAINER_CLOSE_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ContainerClose(ContainerClose::decode(
                        &pkt,
                    )?));
                }
                SET_TITLE_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::SetTitle(Box::new(SetTitle::decode(
                        &pkt,
                    )?)));
                }
                MODAL_FORM_REQUEST_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ModalFormRequest(Box::new(
                        ModalFormRequest::decode(&pkt)?,
                    )));
                }
                TOAST_REQUEST_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ToastRequest(Box::new(
                        ToastRequest::decode(&pkt)?,
                    )));
                }
                INVENTORY_CONTENT_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::InventoryContent(Box::new(
                        InventoryContent::decode(&pkt)?,
                    )));
                }
                INVENTORY_SLOT_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::InventorySlot(Box::new(
                        InventorySlot::decode(&pkt)?,
                    )));
                }
                CONTAINER_SET_DATA_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ContainerSetData(
                        ContainerSetData::decode(&pkt)?,
                    ));
                }
                CRAFTING_DATA_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::CraftingData(Box::new(
                        CraftingData::decode(&pkt)?,
                    )));
                }
                ITEM_STACK_RESPONSE_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::ItemStackResponse(Box::new(
                        ItemStackResponsePacket::decode(&pkt)?,
                    )));
                }
                COMMAND_OUTPUT_ID
                    if matches!(
                        self.phase,
                        GameSessionPhase::Spawning | GameSessionPhase::Playing
                    ) =>
                {
                    events.push(GameSessionEvent::CommandOutput(Box::new(
                        CommandOutput::decode(&pkt)?,
                    )));
                }
                _ => {}
            }
        }
        Ok(GameSessionOutcome { outgoing, events })
    }

    fn push_batch(&mut self, outgoing: &mut Vec<Vec<u8>>, packets: &[&[u8]]) -> Result<()> {
        outgoing.push(self.batch.encode_batch(packets)?);
        Ok(())
    }

    fn handle_resource_packs_info(
        &mut self,
        bytes: &[u8],
        events: &mut Vec<GameSessionEvent>,
        outgoing: &mut Vec<Vec<u8>>,
    ) -> Result<()> {
        let info = ResourcePacksInfo::decode(bytes)?;
        events.push(GameSessionEvent::ResourcePacksInfo {
            texture_pack_required: info.texture_pack_required,
            pack_count: info.texture_packs.len(),
        });
        self.packs_info_seen = true;
        if info.texture_packs.is_empty() {
            let resp = ResourcePackClientResponse {
                response: ResourcePackResponseStatus::HaveAllPacks,
                packs_to_download: Vec::new(),
            }
            .encode()?;
            self.push_batch(outgoing, &[&resp])?;
            self.have_all_packs_sent = true;
            return Ok(());
        }
        let mut pending = Vec::with_capacity(info.texture_packs.len());
        let mut download_ids = Vec::with_capacity(info.texture_packs.len());
        let mut advertised_total = 0u64;
        for pack in info.texture_packs {
            if pack.size > MAX_RESOURCE_PACK_DOWNLOAD_BYTES {
                return Err(SessionError::ResourcePack(format!(
                    "advertised pack {} exceeds download size limit",
                    Uuid::from_bytes(pack.uuid)
                )));
            }
            advertised_total = advertised_total
                .checked_add(pack.size)
                .ok_or_else(|| SessionError::ResourcePack("pack size total overflow".into()))?;
            if advertised_total > MAX_RESOURCE_PACK_TOTAL_BYTES {
                return Err(SessionError::ResourcePack(
                    "advertised resource packs exceed total download size limit".into(),
                ));
            }
            let pack_id = Uuid::from_bytes(pack.uuid).to_string();
            let download_id = if pack.version.is_empty() {
                pack_id.clone()
            } else {
                format!("{pack_id}_{}", pack.version)
            };
            download_ids.push(download_id.clone());
            pending.push(PendingResourcePack {
                pack_id,
                download_id,
                content_id: pack.content_identity,
                version: pack.version,
                content_key: pack.content_key,
                data_info: None,
                received: Vec::new(),
                next_chunk: 0,
                complete: false,
            });
        }
        let resp = ResourcePackClientResponse {
            response: ResourcePackResponseStatus::SendPacks,
            packs_to_download: download_ids,
        }
        .encode()?;
        self.pending_packs = pending;
        self.active_pack = None;
        self.push_batch(outgoing, &[&resp])?;
        Ok(())
    }

    fn find_pending_pack(&self, id: &str) -> Option<usize> {
        self.pending_packs.iter().position(|pack| {
            pack.pack_id.eq_ignore_ascii_case(id)
                || pack.download_id.eq_ignore_ascii_case(id)
                || (!pack.content_id.is_empty() && pack.content_id.eq_ignore_ascii_case(id))
        })
    }

    fn handle_resource_pack_data_info(
        &mut self,
        bytes: &[u8],
        outgoing: &mut Vec<Vec<u8>>,
    ) -> Result<()> {
        let info = ResourcePackDataInfo::decode(bytes)?;
        let Some(index) = self.find_pending_pack(&info.pack_id) else {
            return Err(SessionError::ResourcePack(format!(
                "data info for unknown resource pack {}",
                info.pack_id
            )));
        };
        if self.pending_packs[index].data_info.is_some() || self.pending_packs[index].complete {
            return Err(SessionError::ResourcePack(format!(
                "duplicate data info for resource pack {}",
                self.pending_packs[index].pack_id
            )));
        }
        if info.max_chunk_size <= 0 || info.chunk_count <= 0 || info.compressed_pack_size <= 0 {
            return Err(SessionError::ResourcePack(
                "invalid resource pack transfer dimensions".into(),
            ));
        }
        let max_chunk_size = u32::try_from(info.max_chunk_size)
            .map_err(|_| SessionError::ResourcePack("invalid max chunk size".into()))?;
        if max_chunk_size as usize > MAX_RESOURCE_PACK_CHUNK_BYTES {
            return Err(SessionError::ResourcePack(
                "resource pack max chunk size exceeds limit".into(),
            ));
        }
        let chunk_count = u32::try_from(info.chunk_count)
            .map_err(|_| SessionError::ResourcePack("invalid chunk count".into()))?;
        if chunk_count > MAX_RESOURCE_PACK_CHUNKS {
            return Err(SessionError::ResourcePack(
                "resource pack chunk count exceeds limit".into(),
            ));
        }
        let compressed_size = u64::try_from(info.compressed_pack_size)
            .map_err(|_| SessionError::ResourcePack("invalid compressed pack size".into()))?;
        if compressed_size > MAX_RESOURCE_PACK_DOWNLOAD_BYTES {
            return Err(SessionError::ResourcePack(
                "resource pack compressed size exceeds limit".into(),
            ));
        }
        let expected_chunks = compressed_size.div_ceil(u64::from(max_chunk_size));
        if u64::from(chunk_count) != expected_chunks {
            return Err(SessionError::ResourcePack(
                "resource pack chunk count inconsistent with size".into(),
            ));
        }
        let total_with_new = self
            .pending_packs
            .iter()
            .try_fold(compressed_size, |total, pack| {
                if let Some(existing) = &pack.data_info {
                    total.checked_add(existing.compressed_size)
                } else {
                    Some(total)
                }
            });
        if !matches!(total_with_new, Some(total) if total <= MAX_RESOURCE_PACK_TOTAL_BYTES) {
            return Err(SessionError::ResourcePack(
                "resource pack downloads exceed total size limit".into(),
            ));
        }
        let transfer = ResourcePackTransfer {
            pack_id: info.pack_id,
            max_chunk_size: max_chunk_size as usize,
            chunk_count,
            compressed_size,
            sha256: info.sha256,
            pack_type: info.pack_type,
        };
        self.pending_packs[index].data_info = Some(transfer);
        self.pending_packs[index].received.clear();
        self.pending_packs[index].next_chunk = 0;
        if self.active_pack.is_none() {
            self.start_pack_download(index, outgoing)?;
        }
        Ok(())
    }

    fn start_pack_download(&mut self, index: usize, outgoing: &mut Vec<Vec<u8>>) -> Result<()> {
        let request = {
            let Some(transfer) = self.pending_packs[index].data_info.as_ref() else {
                return Err(SessionError::ResourcePack(
                    "missing resource pack data info".into(),
                ));
            };
            ResourcePackChunkRequest {
                pack_id: transfer.pack_id.clone(),
                chunk_index: 0,
            }
            .encode()?
        };
        self.push_batch(outgoing, &[&request])?;
        self.active_pack = Some(index);
        Ok(())
    }

    fn handle_resource_pack_chunk_data(
        &mut self,
        bytes: &[u8],
        events: &mut Vec<GameSessionEvent>,
        outgoing: &mut Vec<Vec<u8>>,
    ) -> Result<()> {
        let chunk = ResourcePackChunkData::decode(bytes)?;
        let index = self.active_pack.ok_or_else(|| {
            SessionError::ResourcePack("chunk data received with no active pack download".into())
        })?;
        let (
            transfer_pack_id,
            pack_label,
            max_chunk_size,
            chunk_count,
            compressed_size,
            expected_chunk,
            sha256,
            pack_type,
        ) = {
            let pack = &self.pending_packs[index];
            let Some(transfer) = pack.data_info.as_ref() else {
                return Err(SessionError::ResourcePack(
                    "missing resource pack data info".into(),
                ));
            };
            (
                transfer.pack_id.clone(),
                pack.pack_id.clone(),
                transfer.max_chunk_size,
                transfer.chunk_count,
                transfer.compressed_size,
                pack.next_chunk,
                transfer.sha256,
                transfer.pack_type,
            )
        };
        if chunk.pack_id != transfer_pack_id {
            return Err(SessionError::ResourcePack(format!(
                "chunk data for pack {} does not match active pack {transfer_pack_id}",
                chunk.pack_id
            )));
        }
        if chunk.chunk_index < 0 || chunk.chunk_index as u32 != expected_chunk {
            return Err(SessionError::ResourcePack(format!(
                "unexpected chunk index {} for pack {pack_label} (expected {expected_chunk})",
                chunk.chunk_index
            )));
        }
        let expected_offset = i64::from(expected_chunk)
            .checked_mul(max_chunk_size as i64)
            .ok_or_else(|| SessionError::ResourcePack("chunk offset overflow".into()))?;
        if chunk.offset != expected_offset {
            return Err(SessionError::ResourcePack(format!(
                "unexpected chunk offset {} for pack {pack_label} chunk {expected_chunk} (expected {expected_offset})",
                chunk.offset
            )));
        }
        if chunk.data.is_empty() || chunk.data.len() > max_chunk_size {
            return Err(SessionError::ResourcePack(format!(
                "invalid chunk byte length {} for pack {pack_label}",
                chunk.data.len()
            )));
        }
        let is_last = expected_chunk + 1 == chunk_count;
        if !is_last && chunk.data.len() != max_chunk_size {
            return Err(SessionError::ResourcePack(format!(
                "short non-final chunk for pack {pack_label} chunk {expected_chunk}"
            )));
        }
        let new_total = (self.pending_packs[index].received.len() as u64)
            .checked_add(chunk.data.len() as u64)
            .ok_or_else(|| SessionError::ResourcePack("pack size overflow".into()))?;
        if new_total > compressed_size {
            return Err(SessionError::ResourcePack(format!(
                "resource pack {pack_label} chunk data exceeds declared size"
            )));
        }
        if is_last && new_total != compressed_size {
            return Err(SessionError::ResourcePack(format!(
                "resource pack {pack_label} final chunk is short of declared size"
            )));
        }
        let pack = &mut self.pending_packs[index];
        pack.received.extend_from_slice(&chunk.data);
        pack.next_chunk += 1;
        let next_chunk = pack.next_chunk;
        if !is_last {
            let request = ResourcePackChunkRequest {
                pack_id: transfer_pack_id,
                chunk_index: i32::try_from(next_chunk)
                    .map_err(|_| SessionError::ResourcePack("chunk index overflow".into()))?,
            }
            .encode()?;
            self.push_batch(outgoing, &[&request])?;
            return Ok(());
        }
        let pack = &self.pending_packs[index];
        if pack.received.len() as u64 != compressed_size {
            return Err(SessionError::ResourcePack(format!(
                "resource pack {pack_label} size mismatch"
            )));
        }
        let digest = Sha256::digest(&pack.received);
        if digest.as_slice() != sha256.as_slice() {
            self.active_pack = None;
            return Err(SessionError::ResourcePack(format!(
                "resource pack {pack_label} SHA-256 mismatch"
            )));
        }
        let pack = &mut self.pending_packs[index];
        let data = std::mem::take(&mut pack.received);
        pack.complete = true;
        let downloaded = DownloadedResourcePack {
            pack_id: pack.pack_id.clone(),
            version: pack.version.clone(),
            content_key: pack.content_key.clone(),
            pack_type,
            data,
        };
        let size = downloaded.data.len();
        let event_pack_id = downloaded.pack_id.clone();
        self.active_pack = None;
        self.downloaded_packs.push(downloaded);
        events.push(GameSessionEvent::ResourcePackDownloaded {
            pack_id: event_pack_id,
            size,
        });
        if let Some(next_index) = self
            .pending_packs
            .iter()
            .position(|pack| !pack.complete && pack.data_info.is_some())
        {
            self.start_pack_download(next_index, outgoing)?;
        } else if self.pending_packs.iter().all(|pack| pack.complete) {
            self.pending_packs.clear();
            let resp = ResourcePackClientResponse {
                response: ResourcePackResponseStatus::HaveAllPacks,
                packs_to_download: Vec::new(),
            }
            .encode()?;
            self.push_batch(outgoing, &[&resp])?;
            self.have_all_packs_sent = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_auth::sign_es384_jwt;
    use bol_codec::CompressionAlgorithm;
    use bol_protocol::{
        CommandOrigin, CommandOutputMessage, ContainerUiId, FullContainerName, ItemStack,
        ItemStackWrapper, TextType, TexturePackInfo, UBlockPos, resource_pack_type,
    };
    use serde::Serialize;

    fn encrypted_session_before_packs() -> (GameClientSession, BatchCodec) {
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

        // 5. Encrypted PlayStatus(LoginSuccess) enters pack negotiation.
        let login_success = server_batch
            .encode_batch(&[&PlayStatus::LoginSuccess.encode()])
            .unwrap();
        let c_out4 = client
            .handle_game_payload_events(&login_success, 1_700_000_002)
            .unwrap();
        assert_eq!(c_out4.events, vec![GameSessionEvent::LoginSuccess]);
        assert_eq!(client.phase(), GameSessionPhase::NegotiatingPacks);
        (client, server_batch)
    }

    fn pack_info(uuid_byte: u8, version: &str, size: u64) -> TexturePackInfo {
        TexturePackInfo {
            uuid: [uuid_byte; 16],
            version: version.into(),
            size,
            content_key: String::new(),
            sub_pack_name: String::new(),
            content_identity: String::new(),
            has_scripts: false,
            addon_pack: false,
            rtx_enabled: false,
            download_url: String::new(),
        }
    }

    fn pack_sha256(bytes: &[u8]) -> [u8; 32] {
        let digest = Sha256::digest(bytes);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&digest);
        hash
    }

    fn resource_packs_info(packs: Vec<TexturePackInfo>, required: bool) -> ResourcePacksInfo {
        ResourcePacksInfo {
            texture_pack_required: required,
            has_addons: false,
            has_scripts: false,
            world_template_uuid: [0; 16],
            world_template_version: String::new(),
            texture_packs: packs,
        }
    }

    fn begin_single_pack_download(
        client: &mut GameClientSession,
        server_batch: &mut BatchCodec,
        pack_id_byte: u8,
        size: u64,
    ) -> String {
        let info = resource_packs_info(vec![pack_info(pack_id_byte, "1.0.0", size)], false);
        let batch = server_batch
            .encode_batch(&[&info.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&batch, 1_700_000_010)
            .unwrap();
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        let response = ResourcePackClientResponse::decode(&rx[0]).unwrap();
        assert_eq!(response.response, ResourcePackResponseStatus::SendPacks);
        Uuid::from_bytes([pack_id_byte; 16]).to_string()
    }

    #[test]
    fn full_loopback_handshake_to_playing_state() {
        let (mut client, mut server_batch) = encrypted_session_before_packs();

        // 5. Encrypted ResourcePacksInfo with no packs -> HaveAllPacks
        let s3 = server_batch
            .encode_batch(&[&resource_packs_info(vec![], false).encode().unwrap()])
            .unwrap();
        let c_out4 = client
            .handle_game_payload_events(&s3, 1_700_000_003)
            .unwrap();
        assert_eq!(
            c_out4.events,
            vec![GameSessionEvent::ResourcePacksInfo {
                texture_pack_required: false,
                pack_count: 0
            }]
        );
        let s_rx4 = server_batch.decode_batch(&c_out4.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&s_rx4[0]).unwrap(),
            ResourcePackClientResponse {
                response: ResourcePackResponseStatus::HaveAllPacks,
                packs_to_download: vec![],
            }
        );

        // 6. ResourcePackStack -> Completed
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

        // 7. Full StartGame (dynamic runtime ID 777) -> RequestChunkRadius(8, 16)
        let expected_sg = StartGame {
            entity_unique_id: -77,
            entity_runtime_id: 777,
            player_game_mode: 0,
            player_position: [0.0, 64.0, 0.0],
            pitch: 0.0,
            yaw: 0.0,
            ..Default::default()
        };
        let sg = expected_sg.encode().unwrap();
        let s5 = server_batch.encode_batch(&[&sg]).unwrap();
        let c_out6 = client
            .handle_game_payload_events(&s5, 1_700_000_004)
            .unwrap();
        assert_eq!(
            c_out6.events,
            vec![GameSessionEvent::StartGame(Box::new(expected_sg))]
        );
        let s_rx6 = server_batch.decode_batch(&c_out6.outgoing[0]).unwrap();
        assert_eq!(
            RequestChunkRadius::decode(&s_rx6[0]).unwrap(),
            RequestChunkRadius {
                chunk_radius: 8,
                max_chunk_radius: 16
            }
        );

        // 8. ChunkRadiusUpdated + PlayerSpawn -> SetLocalPlayerAsInitialized(777)
        let s6 = server_batch
            .encode_batch(&[
                &ChunkRadiusUpdated { chunk_radius: 8 }.encode(),
                &PlayStatus::PlayerSpawn.encode(),
            ])
            .unwrap();
        let c_out7 = client.handle_game_payload(&s6, 1_700_000_005).unwrap();
        assert_eq!(client.phase(), GameSessionPhase::Playing);
        let s_rx7 = server_batch.decode_batch(&c_out7[0]).unwrap();
        assert_eq!(
            SetLocalPlayerAsInitialized::decode(&s_rx7[0])
                .unwrap()
                .entity_runtime_id,
            777
        );

        // 9. Chunks stream in Playing phase and are buffered for the caller
        // (`M2-001`): bounded queue drained via take_chunks.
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
        let outcome = client
            .handle_game_payload_events(&s7, 1_700_000_006)
            .unwrap();
        assert!(outcome.events.is_empty(), "chunks carry no session event");
        assert_eq!(client.pending_chunks(), 1);
        assert_eq!(client.pending_chunk_bytes(), 2);
        let drained = client.take_chunks();
        assert_eq!(client.pending_chunks(), 0);
        assert_eq!(client.pending_chunk_bytes(), 0);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].position, [5, -3]);
        assert_eq!(drained[0].raw_payload, vec![0xAB, 0xCD]);

        // 10. Aggregate payload byte budget is enforced before enqueueing and
        // resets when drained.
        client.chunk_bytes = MAX_PENDING_CHUNK_BYTES - 1;
        let overflow = LevelChunk {
            position: [6, -3],
            dimension: 0,
            sub_chunk_count: 1,
            highest_sub_chunk: None,
            cache_enabled: false,
            blob_hashes: Vec::new(),
            raw_payload: vec![0xAA, 0xBB],
        };
        let s8 = server_batch.encode_batch(&[&overflow.encode()]).unwrap();
        assert_eq!(
            client.handle_game_payload_events(&s8, 1_700_000_007),
            Err(SessionError::ChunkQueueBytesExceeded {
                pending_bytes: MAX_PENDING_CHUNK_BYTES - 1,
                incoming_bytes: 2,
                limit: MAX_PENDING_CHUNK_BYTES,
            })
        );
        assert_eq!(client.pending_chunks(), 0);
        assert_eq!(client.pending_chunk_bytes(), MAX_PENDING_CHUNK_BYTES - 1);
        client.chunk_bytes = 0;
        let s9 = server_batch.encode_batch(&[&overflow.encode()]).unwrap();
        let accepted = client
            .handle_game_payload_events(&s9, 1_700_000_008)
            .unwrap();
        assert!(accepted.events.is_empty());
        assert_eq!(client.pending_chunks(), 1);
        assert_eq!(client.pending_chunk_bytes(), 2);
        let drained = client.take_chunks();
        assert_eq!(drained.len(), 1);
        assert_eq!(client.pending_chunk_bytes(), 0);

        // 11. Verified M3/M4 server events are decoded in Playing phase.
        let time = SetTime { time: 4321 };
        let update = UpdateBlock {
            position: UBlockPos::new(1, 64, -2),
            new_block_runtime_id: 99,
            flags: 3,
            layer: 0,
        };
        let correction = CorrectPlayerMovePrediction {
            prediction_type: 0,
            position: [1.0, 65.0, 2.0],
            delta: [0.0, 0.0, 0.0],
            vehicle_rotation: None,
            vehicle_angular_velocity: None,
            on_ground: true,
            tick: 7,
        };
        let text = TextPacket {
            text_type: TextType::Raw,
            needs_translation: false,
            source_name: String::new(),
            message: "hello".into(),
            parameters: Vec::new(),
            xuid: String::new(),
            platform_chat_id: String::new(),
            filtered_message: String::new(),
        };
        let container_open = ContainerOpen {
            window_id: 2,
            container_type: 0,
            container_position: UBlockPos::new(1, 64, -2),
            container_entity_unique_id: -1,
        };
        let container_close = ContainerClose {
            window_id: 2,
            container_type: 0,
            server_side: true,
        };
        let title = SetTitle {
            action_type: 2,
            text: "Title".into(),
            fade_in_duration: 10,
            remain_duration: 40,
            fade_out_duration: 10,
            xuid: String::new(),
            platform_online_id: String::new(),
            filtered_message: String::new(),
        };
        let form = ModalFormRequest {
            form_id: 7,
            form_data: "{\"type\":\"form\"}".into(),
        };
        let toast = ToastRequest {
            title: "T".into(),
            message: "M".into(),
        };
        let set_data = ContainerSetData {
            window_id: 2,
            property: 1,
            value: 5,
        };
        let content = InventoryContent {
            window_id: 0,
            items: vec![ItemStackWrapper::new(0, ItemStack::null())],
            container_name: FullContainerName::new(ContainerUiId::INVENTORY),
            storage: ItemStackWrapper::new(0, ItemStack::null()),
        };
        let output = CommandOutput {
            origin: CommandOrigin {
                origin: bol_protocol::command_origin::PLAYER,
                uuid: [0; 16],
                request_id: "req".into(),
                player_unique_id: 0,
            },
            output_type: bol_protocol::command_output_type::LAST_OUTPUT,
            success_count: 1,
            output_messages: vec![CommandOutputMessage {
                success: true,
                message: "ok".into(),
                parameters: vec![],
            }],
            data_set: String::new(),
        };
        let batch = server_batch
            .encode_batch(&[
                &time.encode(),
                &update.encode(),
                &correction.encode(),
                &text.encode().unwrap(),
                &container_open.encode(),
                &container_close.encode(),
                &title.encode().unwrap(),
                &form.encode().unwrap(),
                &toast.encode().unwrap(),
                &set_data.encode(),
                &content.encode().unwrap(),
                &output.encode().unwrap(),
            ])
            .unwrap();
        let outcome = client
            .handle_game_payload_events(&batch, 1_700_000_009)
            .unwrap();
        assert_eq!(outcome.events.len(), 12);
        assert_eq!(outcome.events[0], GameSessionEvent::SetTime(4321));
        assert_eq!(
            outcome.events[1],
            GameSessionEvent::UpdateBlock(Box::new(update))
        );
        assert_eq!(
            outcome.events[2],
            GameSessionEvent::CorrectPlayerMovePrediction(Box::new(correction))
        );
        assert_eq!(outcome.events[3], GameSessionEvent::Text(Box::new(text)));
        assert_eq!(
            outcome.events[4],
            GameSessionEvent::ContainerOpen(container_open)
        );
        assert_eq!(
            outcome.events[5],
            GameSessionEvent::ContainerClose(container_close)
        );
        assert_eq!(
            outcome.events[6],
            GameSessionEvent::SetTitle(Box::new(title))
        );
        assert_eq!(
            outcome.events[7],
            GameSessionEvent::ModalFormRequest(Box::new(form))
        );
        assert_eq!(
            outcome.events[8],
            GameSessionEvent::ToastRequest(Box::new(toast))
        );
        assert_eq!(
            outcome.events[9],
            GameSessionEvent::ContainerSetData(set_data)
        );
        assert_eq!(
            outcome.events[10],
            GameSessionEvent::InventoryContent(Box::new(content))
        );
        assert_eq!(
            outcome.events[11],
            GameSessionEvent::CommandOutput(Box::new(output))
        );
    }

    #[test]
    fn move_player_is_surfaced_once_spawning() {
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let movement = MovePlayer {
            entity_runtime_id: 7,
            position: [1.0, 65.62, 2.0],
            pitch: 0.0,
            yaw: 90.0,
            head_yaw: 90.0,
            mode: bol_protocol::MovePlayerMode::Teleport,
            on_ground: true,
            ridden_entity_runtime_id: 0,
            teleport_cause: 1,
            teleport_source_entity_type: 0,
            tick: 3,
        };
        let batch = server_batch.encode_batch(&[&movement.encode()]).unwrap();
        client.phase = GameSessionPhase::Spawning;
        let outcome = client
            .handle_game_payload_events(&batch, 1_700_000_100)
            .unwrap();
        assert_eq!(
            outcome.events,
            vec![GameSessionEvent::MovePlayer(Box::new(movement))]
        );
    }

    #[test]
    fn gameplay_events_are_ignored_before_spawning_or_playing() {
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        assert_eq!(client.phase(), GameSessionPhase::NegotiatingPacks);
        let batch = server_batch
            .encode_batch(&[&SetTime { time: 10 }.encode()])
            .unwrap();
        let outcome = client
            .handle_game_payload_events(&batch, 1_700_000_100)
            .unwrap();
        assert!(outcome.events.is_empty());
        assert_eq!(client.phase(), GameSessionPhase::NegotiatingPacks);
    }

    #[test]
    fn resource_pack_download_transfers_chunks_verifies_sha256_and_emits_events() {
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let bytes_a: Vec<u8> = vec![0x50, 0x4B, 0x03, 0x04, 0x00, 0xFF, 0xAA, 0xBB, 0xCC, 0xDD];
        let bytes_b: Vec<u8> = vec![0xDE, 0xAD, 0xBE];
        let id_a = Uuid::from_bytes([1; 16]).to_string();
        let id_b = Uuid::from_bytes([2; 16]).to_string();

        // Advertise two packs -> SendPacks with UUID_Version identifiers.
        let info = resource_packs_info(
            vec![
                pack_info(1, "1.2.3", bytes_a.len() as u64),
                pack_info(2, "2.0.0", bytes_b.len() as u64),
            ],
            true,
        );
        let s = server_batch
            .encode_batch(&[&info.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_020)
            .unwrap();
        assert_eq!(
            out.events,
            vec![GameSessionEvent::ResourcePacksInfo {
                texture_pack_required: true,
                pack_count: 2
            }]
        );
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&rx[0]).unwrap(),
            ResourcePackClientResponse {
                response: ResourcePackResponseStatus::SendPacks,
                packs_to_download: vec![format!("{id_a}_1.2.3"), format!("{id_b}_2.0.0")],
            }
        );

        // Both DataInfos arrive in one batch; only pack A starts downloading.
        let data_info_a = ResourcePackDataInfo {
            pack_id: id_a.clone(),
            max_chunk_size: 4,
            chunk_count: 3,
            compressed_pack_size: bytes_a.len() as i64,
            sha256: pack_sha256(&bytes_a),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let data_info_b = ResourcePackDataInfo {
            pack_id: id_b.clone(),
            max_chunk_size: 1024,
            chunk_count: 1,
            compressed_pack_size: bytes_b.len() as i64,
            sha256: pack_sha256(&bytes_b),
            is_premium: false,
            pack_type: resource_pack_type::ADDON,
        };
        let s = server_batch
            .encode_batch(&[
                &data_info_a.encode().unwrap(),
                &data_info_b.encode().unwrap(),
            ])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_021)
            .unwrap();
        assert!(out.events.is_empty());
        assert_eq!(out.outgoing.len(), 1);
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackChunkRequest::decode(&rx[0]).unwrap(),
            ResourcePackChunkRequest {
                pack_id: id_a.clone(),
                chunk_index: 0
            }
        );

        // Chunk 0 of A -> requests chunk 1.
        let chunk = ResourcePackChunkData {
            pack_id: id_a.clone(),
            chunk_index: 0,
            offset: 0,
            data: bytes_a[..4].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_022)
            .unwrap();
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackChunkRequest::decode(&rx[0]).unwrap(),
            ResourcePackChunkRequest {
                pack_id: id_a.clone(),
                chunk_index: 1
            }
        );

        // Chunk 1 of A -> requests chunk 2.
        let chunk = ResourcePackChunkData {
            pack_id: id_a.clone(),
            chunk_index: 1,
            offset: 4,
            data: bytes_a[4..8].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_023)
            .unwrap();
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackChunkRequest::decode(&rx[0]).unwrap(),
            ResourcePackChunkRequest {
                pack_id: id_a.clone(),
                chunk_index: 2
            }
        );

        // Final chunk of A verifies SHA-256, stores the archive, and starts B.
        let chunk = ResourcePackChunkData {
            pack_id: id_a.clone(),
            chunk_index: 2,
            offset: 8,
            data: bytes_a[8..].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_024)
            .unwrap();
        assert_eq!(
            out.events,
            vec![GameSessionEvent::ResourcePackDownloaded {
                pack_id: id_a.clone(),
                size: bytes_a.len()
            }]
        );
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackChunkRequest::decode(&rx[0]).unwrap(),
            ResourcePackChunkRequest {
                pack_id: id_b.clone(),
                chunk_index: 0
            }
        );
        assert_eq!(client.downloaded_resource_packs().len(), 1);
        assert_eq!(client.downloaded_resource_packs()[0].data, bytes_a);
        assert_eq!(client.downloaded_resource_packs()[0].pack_id, id_a);
        assert_eq!(client.downloaded_resource_packs()[0].version, "1.2.3");
        assert_eq!(
            client.downloaded_resource_packs()[0].pack_type,
            resource_pack_type::RESOURCES
        );

        // Final chunk of B -> ResourcePackDownloaded + HaveAllPacks.
        let chunk = ResourcePackChunkData {
            pack_id: id_b.clone(),
            chunk_index: 0,
            offset: 0,
            data: bytes_b.clone(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_025)
            .unwrap();
        assert_eq!(
            out.events,
            vec![GameSessionEvent::ResourcePackDownloaded {
                pack_id: id_b.clone(),
                size: bytes_b.len()
            }]
        );
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&rx[0]).unwrap(),
            ResourcePackClientResponse {
                response: ResourcePackResponseStatus::HaveAllPacks,
                packs_to_download: vec![],
            }
        );

        // ResourcePackStack -> Completed and Spawning.
        let stack = ResourcePackStack {
            texture_pack_required: false,
            behaviour_packs: vec![],
            texture_packs: vec![],
            base_game_version: "1.21.51".into(),
            experiments: vec![],
            experiments_previously_toggled: false,
            include_editor_packs: false,
        };
        let s = server_batch.encode_batch(&[&stack.encode()]).unwrap();
        let out = client
            .handle_game_payload_events(&s, 1_700_000_026)
            .unwrap();
        assert_eq!(
            out.events,
            vec![GameSessionEvent::ResourcePackStack { pack_count: 0 }]
        );
        let rx = server_batch.decode_batch(&out.outgoing[0]).unwrap();
        assert_eq!(
            ResourcePackClientResponse::decode(&rx[0]).unwrap(),
            ResourcePackClientResponse {
                response: ResourcePackResponseStatus::Completed,
                packs_to_download: vec![],
            }
        );
        assert_eq!(client.phase(), GameSessionPhase::Spawning);

        let packs = client.take_downloaded_resource_packs();
        assert_eq!(packs.len(), 2);
        assert_eq!(packs[0].data, bytes_a);
        assert_eq!(packs[1].data, bytes_b);
        assert_eq!(packs[1].pack_id, id_b);
        assert_eq!(packs[1].version, "2.0.0");
        assert_eq!(packs[1].pack_type, resource_pack_type::ADDON);
        assert!(client.downloaded_resource_packs().is_empty());
    }

    #[test]
    fn resource_pack_download_rejects_integrity_and_framing_violations() {
        let bytes: Vec<u8> = vec![1, 2, 3, 4, 5, 6, 7, 8];

        // SHA-256 mismatch after the final chunk.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 4);
        let di = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 1,
            compressed_pack_size: 4,
            sha256: [0xAA; 32],
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch.encode_batch(&[&di.encode().unwrap()]).unwrap();
        client.handle_game_payload(&s, 1_700_000_030).unwrap();
        let chunk = ResourcePackChunkData {
            pack_id: id.clone(),
            chunk_index: 0,
            offset: 0,
            data: bytes[..4].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_031).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("SHA-256 mismatch")),
            "unexpected error: {err:?}"
        );

        // Wrong chunk index.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 8);
        let di = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 2,
            compressed_pack_size: 8,
            sha256: pack_sha256(&bytes),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch.encode_batch(&[&di.encode().unwrap()]).unwrap();
        client.handle_game_payload(&s, 1_700_000_032).unwrap();
        let chunk = ResourcePackChunkData {
            pack_id: id.clone(),
            chunk_index: 1,
            offset: 0,
            data: bytes[4..].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_033).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("unexpected chunk index")),
            "unexpected error: {err:?}"
        );

        // Wrong chunk offset.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 8);
        let di = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 2,
            compressed_pack_size: 8,
            sha256: pack_sha256(&bytes),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch.encode_batch(&[&di.encode().unwrap()]).unwrap();
        client.handle_game_payload(&s, 1_700_000_034).unwrap();
        let chunk = ResourcePackChunkData {
            pack_id: id.clone(),
            chunk_index: 0,
            offset: 4,
            data: bytes[..4].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_035).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("unexpected chunk offset")),
            "unexpected error: {err:?}"
        );

        // Short non-final chunk.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 8);
        let di = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 2,
            compressed_pack_size: 8,
            sha256: pack_sha256(&bytes),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch.encode_batch(&[&di.encode().unwrap()]).unwrap();
        client.handle_game_payload(&s, 1_700_000_036).unwrap();
        let chunk = ResourcePackChunkData {
            pack_id: id.clone(),
            chunk_index: 0,
            offset: 0,
            data: bytes[..3].to_vec(),
        };
        let s = server_batch
            .encode_batch(&[&chunk.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_037).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("short non-final chunk")),
            "unexpected error: {err:?}"
        );

        // Inconsistent chunk_count / max_chunk_size metadata.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 8);
        let di = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 1,
            compressed_pack_size: 8,
            sha256: pack_sha256(&bytes),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch.encode_batch(&[&di.encode().unwrap()]).unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_038).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("chunk count inconsistent")),
            "unexpected error: {err:?}"
        );

        // Unknown pack and duplicate DataInfo.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let id = begin_single_pack_download(&mut client, &mut server_batch, 3, 4);
        let unknown = ResourcePackDataInfo {
            pack_id: Uuid::from_bytes([9; 16]).to_string(),
            max_chunk_size: 4,
            chunk_count: 1,
            compressed_pack_size: 4,
            sha256: pack_sha256(&bytes[..4]),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch
            .encode_batch(&[&unknown.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_039).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("unknown resource pack")),
            "unexpected error: {err:?}"
        );

        let valid = ResourcePackDataInfo {
            pack_id: id.clone(),
            max_chunk_size: 4,
            chunk_count: 1,
            compressed_pack_size: 4,
            sha256: pack_sha256(&bytes[..4]),
            is_premium: false,
            pack_type: resource_pack_type::RESOURCES,
        };
        let s = server_batch
            .encode_batch(&[&valid.encode().unwrap()])
            .unwrap();
        client.handle_game_payload(&s, 1_700_000_040).unwrap();
        let duplicate = server_batch
            .encode_batch(&[&valid.encode().unwrap()])
            .unwrap();
        let err = client
            .handle_game_payload(&duplicate, 1_700_000_041)
            .unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("duplicate data info")),
            "unexpected error: {err:?}"
        );

        // Advertised pack size above session download limit.
        let (mut client, mut server_batch) = encrypted_session_before_packs();
        let huge = resource_packs_info(
            vec![pack_info(4, "1.0.0", MAX_RESOURCE_PACK_DOWNLOAD_BYTES + 1)],
            false,
        );
        let s = server_batch
            .encode_batch(&[&huge.encode().unwrap()])
            .unwrap();
        let err = client.handle_game_payload(&s, 1_700_000_042).unwrap_err();
        assert!(
            matches!(err, SessionError::ResourcePack(ref msg) if msg.contains("download size limit")),
            "unexpected error: {err:?}"
        );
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
