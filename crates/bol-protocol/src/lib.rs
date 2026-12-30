//! Minecraft Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) framing,
//! raw DEFLATE (RFC 1951) compression, `AES-256-CTR` + SHA-256 transport
//! encryption, and verified handshake, login, post-login, input, world-event,
//! actor, and gameplay/UI packet codecs.

pub mod actor;
pub mod batch;
pub mod compression;
pub mod encryption;
pub mod gameplay_ui;
pub mod input;
pub mod packets;
pub mod post_login;
pub mod start_game;
pub mod world_events;

pub use actor::{
    ANIMATE_ID, Animate, MOVE_ACTOR_ABSOLUTE_ID, MoveActorAbsolute, REMOVE_ACTOR_ID, RemoveActor,
    SET_ACTOR_MOTION_ID, SetActorMotion, animate_action, move_actor_flag,
};
pub use batch::BatchCodec;
pub use compression::{
    DEFAULT_MAX_DECOMPRESSED_BYTES, compress_raw_deflate, decompress_raw_deflate,
};
pub use encryption::{BedrockCipher, CHECKSUM_LEN, derive_session_key};
pub use gameplay_ui::{
    CONTAINER_CLOSE_ID, CONTAINER_OPEN_ID, ContainerClose, ContainerOpen, MODAL_FORM_REQUEST_ID,
    MODAL_FORM_RESPONSE_ID, MOVE_PLAYER_ID, ModalFormRequest, ModalFormResponse, MovePlayer,
    MovePlayerMode, PLAYER_ACTION_ID, PlayerAction, SET_TITLE_ID, SetTitle, TEXT_ID,
    TOAST_REQUEST_ID, TextPacket, TextType, ToastRequest, player_action,
};
pub use input::{
    INPUT_FLAGS_BIT_LEN, InputFlags65, PLAYER_AUTH_INPUT_ID, PlayerAuthInput, START_GAME_ID,
    StartGamePrefix, input_flag,
};
pub use packets::{
    CLIENT_TO_SERVER_HANDSHAKE_ID, ClientToServerHandshake, DISCONNECT_ID, Disconnect, LOGIN_ID,
    Login, NETWORK_SETTINGS_ID, NetworkSettings, PLAY_STATUS_ID, PlayStatus,
    REQUEST_NETWORK_SETTINGS_ID, RequestNetworkSettings, SERVER_TO_CLIENT_HANDSHAKE_ID,
    ServerToClientHandshake,
};
pub use post_login::{
    CHUNK_RADIUS_UPDATED_ID, CORRECT_PLAYER_MOVE_PREDICTION_ID, ChunkRadiusUpdated,
    CorrectPlayerMovePrediction, ExperimentData, LEVEL_CHUNK_ID, LevelChunk,
    MAX_RESOURCE_PACK_CHUNK_BYTES, NETWORK_CHUNK_PUBLISHER_UPDATE_ID, NetworkChunkPublisherUpdate,
    REQUEST_CHUNK_RADIUS_ID, RESOURCE_PACK_CHUNK_DATA_ID, RESOURCE_PACK_CHUNK_REQUEST_ID,
    RESOURCE_PACK_CLIENT_RESPONSE_ID, RESOURCE_PACK_DATA_INFO_ID, RESOURCE_PACK_STACK_ID,
    RESOURCE_PACKS_INFO_ID, RequestChunkRadius, ResourcePackChunkData, ResourcePackChunkRequest,
    ResourcePackClientResponse, ResourcePackDataInfo, ResourcePackResponseStatus,
    ResourcePackStack, ResourcePacksInfo, SET_LOCAL_PLAYER_AS_INITIALIZED_ID,
    SUBCHUNK_REQUEST_MODE_LIMITED, SUBCHUNK_REQUEST_MODE_LIMITLESS, SetLocalPlayerAsInitialized,
    StackResourcePack, TexturePackInfo, resource_pack_type,
};
pub use start_game::{
    BlockPaletteEntry, EducationUriResource, Experiment, Experiments, GameRule, GameRuleValue,
    ItemTypeEntry, LevelSettings, NetworkPermissions, PlayerMovementSettings, SpawnSettings,
    StartGame, chat_restriction_level, editor_world_type, education_edition_offer, game_mode,
    game_rule_type, generator_type, player_permissions, server_auth_movement_mode,
    spawn_biome_type,
};
pub use world_events::{
    LEVEL_EVENT_ID, LevelEvent, PLAY_SOUND_ID, PlaySound, SET_TIME_ID, SPAWN_PARTICLE_EFFECT_ID,
    STOP_SOUND_ID, SetTime, SpawnParticleEffect, StopSound, UBlockPos, UPDATE_BLOCK_ID,
    UpdateBlock, update_block_flag,
};

use bol_codec::CodecError;
use std::fmt;

/// Result alias for protocol operations.
pub type Result<T> = std::result::Result<T, ProtocolError>;

/// Errors produced by Bedrock protocol framing, compression, crypto, or codecs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// Underlying wire codec error.
    Codec(CodecError),
    /// Compression or decompression failure (or zip-bomb limit exceeded).
    Compression(String),
    /// Unsupported compression algorithm (`Snappy` not yet enabled, or unknown wire ID).
    UnsupportedCompression(u16),
    /// Invalid state transition on `BatchCodec`.
    InvalidStateTransition(&'static str),
    /// Encrypted batch shorter than the 8-byte checksum trailer (or missing comp byte).
    InvalidEncryptedFrame,
    /// Trailing 8-byte SHA-256 checksum verification failed.
    ChecksumMismatch,
    /// Unknown `PlayStatus` enum value.
    UnknownPlayStatus(i32),
    /// Unknown `Text` packet type byte.
    UnknownTextType(u8),
    /// Unknown `MovePlayer` mode byte.
    UnknownMoveMode(u8),
    /// Invalid or oversized packet payload.
    InvalidPacketPayload(&'static str),
    /// Unexpected packet ID for the requested decoder.
    UnexpectedPacketId {
        /// Expected packet ID.
        expected: u16,
        /// Actual decoded packet ID.
        actual: u16,
    },
    /// Invalid `Login` `ConnectionRequest` inner payload.
    InvalidLoginPayload(&'static str),
}

impl From<CodecError> for ProtocolError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::Compression(msg) => write!(f, "compression error: {msg}"),
            Self::UnsupportedCompression(b) => {
                write!(f, "unsupported compression algorithm 0x{b:04X}")
            }
            Self::InvalidStateTransition(msg) => write!(f, "invalid protocol state: {msg}"),
            Self::InvalidEncryptedFrame => f.write_str("invalid or truncated encrypted batch"),
            Self::ChecksumMismatch => f.write_str("encrypted batch SHA-256 checksum mismatch"),
            Self::UnknownPlayStatus(v) => write!(f, "unknown PlayStatus value {v}"),
            Self::UnknownTextType(v) => write!(f, "unknown TextType value {v}"),
            Self::UnknownMoveMode(v) => write!(f, "unknown MovePlayerMode value {v}"),
            Self::InvalidPacketPayload(msg) => write!(f, "invalid packet payload: {msg}"),
            Self::UnexpectedPacketId { expected, actual } => {
                write!(f, "expected packet id 0x{expected:X}, got 0x{actual:X}")
            }
            Self::InvalidLoginPayload(msg) => write!(f, "invalid Login payload: {msg}"),
        }
    }
}

impl std::error::Error for ProtocolError {}
