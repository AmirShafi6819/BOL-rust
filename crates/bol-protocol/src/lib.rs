//! Minecraft Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) framing,
//! raw DEFLATE (RFC 1951) compression, `AES-256-CTR` + SHA-256 transport
//! encryption, and verified handshake/login/disconnect packets (`VER-001`).

pub mod batch;
pub mod compression;
pub mod encryption;
pub mod input;
pub mod inventory;
pub mod packets;
pub mod post_login;

pub use batch::BatchCodec;
pub use compression::{
    DEFAULT_MAX_DECOMPRESSED_BYTES, compress_raw_deflate, decompress_raw_deflate,
};
pub use encryption::{BedrockCipher, CHECKSUM_LEN, derive_session_key};
pub use input::{
    INPUT_FLAGS_BIT_LEN, InputFlags65, PLAYER_AUTH_INPUT_ID, PlayerAuthInput, START_GAME_ID,
    StartGamePrefix, input_flag,
};
pub use inventory::{
    ContainerUiId, FullContainerName, INVENTORY_CONTENT_ID, INVENTORY_SLOT_ID,
    ITEM_STACK_REQUEST_ID, ITEM_STACK_RESPONSE_ERROR, ITEM_STACK_RESPONSE_ID,
    ITEM_STACK_RESPONSE_OK, InventoryContent, InventorySlot, ItemDescriptor, ItemDescriptorType,
    ItemStack, ItemStackRequest, ItemStackRequestAction, ItemStackRequestPacket,
    ItemStackRequestSlotInfo, ItemStackResponse, ItemStackResponseContainerInfo,
    ItemStackResponsePacket, ItemStackResponseSlotInfo, ItemStackWrapper, MAX_ACTIONS_PER_REQUEST,
    MAX_DEPRECATED_RESULTS, MAX_FILTER_STRINGS, MAX_INVENTORY_STACKS, MAX_INVENTORY_STRING_BYTES,
    MAX_ITEM_EXTRA_DATA_BYTES, MAX_ITEM_STACK_REQUESTS, RecipeIngredient,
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
    NETWORK_CHUNK_PUBLISHER_UPDATE_ID, NetworkChunkPublisherUpdate, REQUEST_CHUNK_RADIUS_ID,
    RESOURCE_PACK_CLIENT_RESPONSE_ID, RESOURCE_PACK_STACK_ID, RESOURCE_PACKS_INFO_ID,
    RequestChunkRadius, ResourcePackClientResponse, ResourcePackResponseStatus, ResourcePackStack,
    ResourcePacksInfo, SET_LOCAL_PLAYER_AS_INITIALIZED_ID, SUBCHUNK_REQUEST_MODE_LIMITED,
    SUBCHUNK_REQUEST_MODE_LIMITLESS, SetLocalPlayerAsInitialized, StackResourcePack,
    TexturePackInfo,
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
    /// Unexpected packet ID for the requested decoder.
    UnexpectedPacketId {
        /// Expected packet ID.
        expected: u16,
        /// Actual decoded packet ID.
        actual: u16,
    },
    /// Invalid `Login` `ConnectionRequest` inner payload.
    InvalidLoginPayload(&'static str),
    /// Invalid inventory or item-stack payload.
    InvalidInventoryPayload(&'static str),
    /// Unknown `ItemStackRequestAction` type ID.
    UnknownItemStackRequestAction(u8),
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
            Self::UnexpectedPacketId { expected, actual } => {
                write!(f, "expected packet id 0x{expected:X}, got 0x{actual:X}")
            }
            Self::InvalidLoginPayload(msg) => write!(f, "invalid Login payload: {msg}"),
            Self::InvalidInventoryPayload(msg) => write!(f, "invalid inventory payload: {msg}"),
            Self::UnknownItemStackRequestAction(id) => {
                write!(f, "unknown ItemStackRequest action type {id}")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}
