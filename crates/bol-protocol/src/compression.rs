//! Raw DEFLATE (RFC 1951) compression for Bedrock batch algorithm byte `0x00`.
//!
//! Verified in `VER-001` (`gophertunnel` `e181313e71` `flate`, `pmmp/PocketMine-MP`
//! `ZLIB_ENCODING_RAW`, Mojang v766 `3187c2b126`): **NO zlib header or Adler-32 trailer**.

use crate::{ProtocolError, Result};
use bol_codec::CompressionAlgorithm;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use std::io::{Read, Write};

/// Default maximum decompressed batch size (`16 MiB`, guards against zip bombs).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// Compresses `input` using raw DEFLATE (RFC 1951, level 6).
pub fn compress_raw_deflate(input: &[u8]) -> Result<Vec<u8>> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(input)
        .map_err(|e| ProtocolError::Compression(e.to_string()))?;
    enc.finish()
        .map_err(|e| ProtocolError::Compression(e.to_string()))
}

/// Decompresses a raw DEFLATE (RFC 1951) buffer enforcing `max_output_bytes`.
pub fn decompress_raw_deflate(input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
    let dec = DeflateDecoder::new(input);
    let mut out = Vec::new();
    let limit = max_output_bytes as u64;
    dec.take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| ProtocolError::Compression(e.to_string()))?;
    if out.len() > max_output_bytes {
        return Err(ProtocolError::Compression(format!(
            "decompressed batch exceeds {max_output_bytes} byte limit"
        )));
    }
    Ok(out)
}

/// Compresses a raw batch according to `alg` and `threshold`.
///
/// Returns `(selected_algorithm_byte, encoded_payload)`.
pub fn compress_batch(
    alg: CompressionAlgorithm,
    threshold: u16,
    raw_batch: &[u8],
) -> Result<(CompressionAlgorithm, Vec<u8>)> {
    if alg == CompressionAlgorithm::None
        || threshold == 0
        || raw_batch.len() < usize::from(threshold)
    {
        return Ok((CompressionAlgorithm::None, raw_batch.to_vec()));
    }
    match alg {
        CompressionAlgorithm::Deflate => Ok((
            CompressionAlgorithm::Deflate,
            compress_raw_deflate(raw_batch)?,
        )),
        CompressionAlgorithm::Snappy => Err(ProtocolError::UnsupportedCompression(u16::from(
            alg.as_byte(),
        ))),
        CompressionAlgorithm::None => Ok((CompressionAlgorithm::None, raw_batch.to_vec())),
    }
}

/// Decompresses a batch payload according to the wire compression header byte.
pub fn decompress_batch(
    alg: CompressionAlgorithm,
    payload: &[u8],
    max_output_bytes: usize,
) -> Result<Vec<u8>> {
    match alg {
        CompressionAlgorithm::None => {
            if payload.len() > max_output_bytes {
                return Err(ProtocolError::Compression(format!(
                    "uncompressed batch exceeds {max_output_bytes} byte limit"
                )));
            }
            Ok(payload.to_vec())
        }
        CompressionAlgorithm::Deflate => decompress_raw_deflate(payload, max_output_bytes),
        CompressionAlgorithm::Snappy => Err(ProtocolError::UnsupportedCompression(u16::from(
            alg.as_byte(),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_deflate_has_no_zlib_header_and_blocks_zip_bombs() {
        let data = b"hello bedrock protocol 766! ".repeat(200);
        let compressed = compress_raw_deflate(&data).unwrap();
        assert!(compressed.len() < data.len());
        let roundtrip =
            decompress_raw_deflate(&compressed, DEFAULT_MAX_DECOMPRESSED_BYTES).unwrap();
        assert_eq!(roundtrip, data);
        assert!(decompress_raw_deflate(&compressed, 64).is_err());

        // threshold == 0 disables compression per NetworkSettings spec.
        let (alg, out) = compress_batch(CompressionAlgorithm::Deflate, 0, &data).unwrap();
        assert_eq!(alg, CompressionAlgorithm::None);
        assert_eq!(out, data);
    }
}
