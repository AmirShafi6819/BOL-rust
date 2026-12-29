//! Safe, bounds-checked Bedrock wire serialization primitives, variable-length
//! integers (unsigned LEB128 and ZigZag), game-packet batch framing (`0xFE`),
//! and 10-bit packet header bitfields.

pub mod error;
pub mod framing;
pub mod reader;
pub mod writer;

pub use error::{CodecError, Result};
pub use framing::{
    CompressionAlgorithm, GAME_PACKET_WRAPPER, PacketHeader, decode_raw_batch, encode_raw_batch,
    strip_game_wrapper, wrap_game_payload,
};
pub use reader::ByteReader;
pub use writer::ByteWriter;
