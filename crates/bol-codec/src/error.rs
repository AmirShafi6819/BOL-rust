//! Structured codec errors for untrusted network and disk inputs.

use std::fmt;

/// Result alias for codec operations.
pub type Result<T> = std::result::Result<T, CodecError>;

/// Errors produced when decoding or validating Bedrock wire data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Not enough remaining bytes to satisfy a read.
    UnexpectedEof {
        /// Bytes requested.
        needed: usize,
        /// Bytes actually available.
        remaining: usize,
    },
    /// A variable-length integer exceeded its maximum bit width.
    VarIntTooLong,
    /// A decoded UTF-8 string contained invalid byte sequences.
    InvalidUtf8,
    /// A declared length exceeded a configured safety limit.
    LengthLimitExceeded {
        /// Declared length.
        actual: usize,
        /// Configured upper bound.
        limit: usize,
    },
    /// Missing `0xFE` game-packet wrapper byte.
    InvalidWrapperByte(u8),
    /// Unknown compression algorithm header byte.
    UnknownCompression(u8),
    /// A `u16`/`u32` packet header field exceeded its valid bit range.
    InvalidPacketHeader(u32),
    /// Unexpected trailing bytes remained where exact consumption was required.
    TrailingBytes(usize),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof { needed, remaining } => {
                write!(
                    f,
                    "unexpected EOF: needed {needed} bytes, {remaining} remaining"
                )
            }
            Self::VarIntTooLong => f.write_str("variable-length integer exceeds maximum width"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 string"),
            Self::LengthLimitExceeded { actual, limit } => {
                write!(f, "length {actual} exceeds safety limit {limit}")
            }
            Self::InvalidWrapperByte(b) => {
                write!(f, "expected 0xFE game packet wrapper, got 0x{b:02X}")
            }
            Self::UnknownCompression(b) => {
                write!(f, "unknown compression algorithm byte 0x{b:02X}")
            }
            Self::InvalidPacketHeader(h) => write!(f, "invalid packet header 0x{h:X}"),
            Self::TrailingBytes(n) => write!(f, "{n} unexpected trailing bytes"),
        }
    }
}

impl std::error::Error for CodecError {}
