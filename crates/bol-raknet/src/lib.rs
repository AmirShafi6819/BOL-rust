//! Clean-room **Sans-I/O** RakNet v11 transport layer for Minecraft Bedrock
//! Edition `1.21.50` / `1.21.51`.
//!
//! Covers verified Bedrock wire quirks (`EV-002`, `EV-003`):
//! - Offline magic validation and MTU-padded `OpenConnectionRequest1` (`0x05`)
//! - Tolerant `UnconnectedPong` (`0x1C`) `;`-delimited MOTD parsing
//! - `SystemAddress` IPv4 bitwise-inverted octets & IPv6 `sin6_family = 23 LE`
//! - `FrameSet` (`0x80..=0x8F`), `u24 LE` wrap-safe sequence arithmetic, `u16 BE` bit-lengths
//! - Reliability modes `0..=7`, ordering channels `0..=31`
//! - ACK (`0xC0`) / NACK (`0xA0`) range coding with DoS expansion limits
//! - Bounded `SplitReassembler` with fragment, concurrent-group, and byte caps
//! - Connected control packets including `10` vs `20` internal-address detection

pub mod ack;
pub mod address;
pub mod connected;
pub mod frame;
pub mod offline;
pub mod session;
pub mod split;
pub mod udp;

pub use ack::{AckPacket, SeqRange};
pub use address::SystemAddress;
pub use connected::{ConnectedPacket, DATAGRAM_HEADER_SEND, DEFAULT_INTERNAL_ADDRESS_COUNT};
pub use frame::{Frame, FrameSet, Reliability, seq_diff_u24};
pub use offline::{
    DEFAULT_IPV4_PORT, DEFAULT_IPV6_PORT, MTU_PROBE_LADDER, OfflinePacket, RAKNET_MAGIC, ServerMotd,
};
pub use session::{ClientSession, SAFE_MTU_LADDER, SessionEvent, SessionState};
pub use split::{SplitLimits, SplitReassembler};
pub use udp::{bind_for_target, ping_server, resolve_server};

use bol_codec::CodecError;
use std::fmt;

/// Result alias for RakNet operations.
pub type Result<T> = std::result::Result<T, RakNetError>;

/// Errors produced by RakNet codecs or safety limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RakNetError {
    /// Underlying wire codec error.
    Codec(CodecError),
    /// Invalid or mismatched 16-byte offline magic.
    InvalidMagic,
    /// Unknown packet ID or datagram header byte.
    UnknownPacketId(u8),
    /// Invalid IP address version byte in `SystemAddress`.
    InvalidAddressVersion(u8),
    /// Ordering channel exceeded `0..=31`.
    InvalidOrderChannel(u8),
    /// ACK/NACK range was inverted (`min > max`) or expanded past limit.
    InvalidAckRange,
    /// Split packet violated fragment count, index, concurrency, or byte caps.
    InvalidSplit(&'static str),
    /// Frame body exceeded the maximum representable `u16` bit-length (`8191` bytes).
    InvalidFrameLength(usize),
    /// Connected internal address block did not match `10` or `20` entries.
    InvalidInternalAddressCount,
}

impl From<CodecError> for RakNetError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl fmt::Display for RakNetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::InvalidMagic => f.write_str("invalid RakNet magic bytes"),
            Self::UnknownPacketId(id) => write!(f, "unknown RakNet packet id 0x{id:02X}"),
            Self::InvalidAddressVersion(v) => write!(f, "invalid SystemAddress version {v}"),
            Self::InvalidOrderChannel(c) => write!(f, "invalid order channel {c} (max 31)"),
            Self::InvalidAckRange => f.write_str("invalid or excessive ACK/NACK range"),
            Self::InvalidSplit(msg) => write!(f, "invalid split fragment: {msg}"),
            Self::InvalidFrameLength(len) => {
                write!(f, "frame body length {len} exceeds u16 bit-length limit")
            }
            Self::InvalidInternalAddressCount => {
                f.write_str("expected 10 or 20 internal addresses in connected control packet")
            }
        }
    }
}

impl std::error::Error for RakNetError {}
