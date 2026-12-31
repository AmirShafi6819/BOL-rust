//! Stateful Bedrock batch encoder/decoder coordinating compression & encryption
//! transitions across the `NetworkSettings` and `ServerToClientHandshake` boundaries.

use crate::compression::{DEFAULT_MAX_DECOMPRESSED_BYTES, compress_batch, decompress_batch};
use crate::encryption::BedrockCipher;
use crate::{ProtocolError, Result};
use bol_codec::{
    CompressionAlgorithm, GAME_PACKET_WRAPPER, decode_raw_batch, encode_raw_batch,
    strip_game_wrapper, wrap_game_payload,
};

/// Maximum packets allowed in one batch.
pub const DEFAULT_MAX_BATCH_PACKETS: usize = 512;
/// Maximum size of a single packet inside a batch.
pub const DEFAULT_MAX_PACKET_BYTES: usize = 8 * 1024 * 1024;

/// Stateful batch framing codec matching Bedrock `1.21.50` / `1.21.51` transitions.
#[derive(Debug)]
pub struct BatchCodec {
    compression: Option<(CompressionAlgorithm, u16)>,
    cipher: Option<BedrockCipher>,
}

/// Checks per-packet and combined wire lengths before queueing or encoding.
pub fn validate_batch_limits(packets: &[impl AsRef<[u8]>]) -> Result<()> {
    if packets.len() > DEFAULT_MAX_BATCH_PACKETS {
        return Err(bol_codec::CodecError::LengthLimitExceeded {
            actual: packets.len(),
            limit: DEFAULT_MAX_BATCH_PACKETS,
        }
        .into());
    }
    let mut total = 0usize;
    for packet in packets {
        let packet = packet.as_ref();
        if packet.len() > DEFAULT_MAX_PACKET_BYTES {
            return Err(bol_codec::CodecError::LengthLimitExceeded {
                actual: packet.len(),
                limit: DEFAULT_MAX_PACKET_BYTES,
            }
            .into());
        }
        let bits = usize::BITS - packet.len().leading_zeros();
        let prefix = bits.max(1).div_ceil(7) as usize;
        total = total.saturating_add(prefix + packet.len());
        if total > DEFAULT_MAX_DECOMPRESSED_BYTES {
            return Err(bol_codec::CodecError::LengthLimitExceeded {
                actual: total,
                limit: DEFAULT_MAX_DECOMPRESSED_BYTES,
            }
            .into());
        }
    }
    Ok(())
}

impl Default for BatchCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl BatchCodec {
    /// Creates a new codec starting in plaintext, pre-`NetworkSettings` mode.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            compression: None,
            cipher: None,
        }
    }

    /// Enables compression header framing and compression after `NetworkSettings`.
    pub fn enable_compression(&mut self, alg: CompressionAlgorithm, threshold: u16) -> Result<()> {
        if self.compression.is_some() {
            return Err(ProtocolError::InvalidStateTransition(
                "compression already enabled",
            ));
        }
        self.compression = Some((alg, threshold));
        Ok(())
    }

    /// Enables continuous `AES-256-CTR` + SHA-256 checksum after `ServerToClientHandshake`.
    ///
    /// Rejects enabling before compression or re-enabling (which would reset CTR counter to 0).
    pub fn enable_encryption(&mut self, cipher: BedrockCipher) -> Result<()> {
        if self.compression.is_none() {
            return Err(ProtocolError::InvalidStateTransition(
                "encryption requires compression to be enabled first",
            ));
        }
        if self.cipher.is_some() {
            return Err(ProtocolError::InvalidStateTransition(
                "encryption already enabled",
            ));
        }
        self.cipher = Some(cipher);
        Ok(())
    }

    /// Encodes one or more serialized packets into a RakNet game payload (`0xFE...`).
    pub fn encode_batch(&mut self, packets: &[&[u8]]) -> Result<Vec<u8>> {
        validate_batch_limits(packets)?;
        let raw_batch = encode_raw_batch(packets);
        let payload = if let Some((alg, threshold)) = self.compression {
            let (chosen, bytes) = compress_batch(alg, threshold, &raw_batch)?;
            let mut framed = Vec::with_capacity(bytes.len() + 1);
            framed.push(chosen.as_byte());
            framed.extend_from_slice(&bytes);
            framed
        } else {
            raw_batch
        };

        if let Some(cipher) = &mut self.cipher {
            let ct = cipher.encrypt(&payload);
            let mut out = Vec::with_capacity(ct.len() + 1);
            out.push(GAME_PACKET_WRAPPER);
            out.extend_from_slice(&ct);
            Ok(out)
        } else {
            Ok(wrap_game_payload(None, &payload))
        }
    }

    /// Decodes a RakNet game payload (`0xFE...`) into individual owned packet buffers.
    pub fn decode_batch(&mut self, frame: &[u8]) -> Result<Vec<Vec<u8>>> {
        let decrypted_holder;
        let inner = if let Some(cipher) = &mut self.cipher {
            let (&first, rest) = frame
                .split_first()
                .ok_or(ProtocolError::InvalidEncryptedFrame)?;
            if first != GAME_PACKET_WRAPPER {
                return Err(bol_codec::CodecError::InvalidWrapperByte(first).into());
            }
            decrypted_holder = cipher.decrypt(rest)?;
            decrypted_holder.as_slice()
        } else {
            let (_, body) = strip_game_wrapper(frame, false)?;
            body
        };

        let decompressed;
        let raw_batch = if self.compression.is_some() {
            let (&alg_byte, compressed) = inner
                .split_first()
                .ok_or(ProtocolError::InvalidEncryptedFrame)?;
            let alg = CompressionAlgorithm::from_byte(alg_byte)?;
            decompressed = decompress_batch(alg, compressed, DEFAULT_MAX_DECOMPRESSED_BYTES)?;
            decompressed.as_slice()
        } else {
            if inner.len() > DEFAULT_MAX_DECOMPRESSED_BYTES {
                return Err(bol_codec::CodecError::LengthLimitExceeded {
                    actual: inner.len(),
                    limit: DEFAULT_MAX_DECOMPRESSED_BYTES,
                }
                .into());
            }
            inner
        };

        let slices = decode_raw_batch(
            raw_batch,
            DEFAULT_MAX_BATCH_PACKETS,
            DEFAULT_MAX_PACKET_BYTES,
        )?;
        Ok(slices.into_iter().map(<[u8]>::to_vec).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::{ClientToServerHandshake, Login, NetworkSettings, RequestNetworkSettings};
    use zeroize::Zeroizing;

    #[test]
    fn plaintext_budget_precedes_packet_parsing() {
        let mut frame = vec![0; DEFAULT_MAX_DECOMPRESSED_BYTES + 2];
        frame[0] = GAME_PACKET_WRAPPER;
        let err = BatchCodec::new().decode_batch(&frame).unwrap_err();
        assert!(
            err.to_string()
                .contains(&DEFAULT_MAX_DECOMPRESSED_BYTES.to_string())
        );
    }

    #[test]
    fn aggregate_limit_includes_framing() {
        let packet = vec![1; DEFAULT_MAX_DECOMPRESSED_BYTES / 2];
        assert!(BatchCodec::new().encode_batch(&[&packet, &packet]).is_err());
    }

    #[test]
    fn sender_and_receiver_share_packet_limits() {
        let mut c = BatchCodec::new();
        let packets = vec![&[1][..]; DEFAULT_MAX_BATCH_PACKETS + 1];
        assert!(c.encode_batch(&packets).is_err());
        let valid = c.encode_batch(&packets[1..]).unwrap();
        assert_eq!(
            c.decode_batch(&valid).unwrap().len(),
            DEFAULT_MAX_BATCH_PACKETS
        );
        assert!(
            c.encode_batch(&[&vec![0; DEFAULT_MAX_PACKET_BYTES + 1]])
                .is_err()
        );
    }

    #[test]
    fn full_protocol_state_transition_pipeline() {
        let mut client = BatchCodec::new();
        let mut server = BatchCodec::new();

        // 1. Pre-compression RequestNetworkSettings / NetworkSettings
        let rns = RequestNetworkSettings {
            client_protocol: 766,
        }
        .encode();
        let wire1 = client.encode_batch(&[&rns]).unwrap();
        let rx1 = server.decode_batch(&wire1).unwrap();
        assert_eq!(rx1, vec![rns]);

        let ns = NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: 0,
            client_throttle: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        }
        .encode();
        let wire2 = server.encode_batch(&[&ns]).unwrap();
        assert_eq!(client.decode_batch(&wire2).unwrap(), vec![ns]);

        // 2. Enable raw DEFLATE compression
        client
            .enable_compression(CompressionAlgorithm::Deflate, 1)
            .unwrap();
        server
            .enable_compression(CompressionAlgorithm::Deflate, 1)
            .unwrap();
        let login = Login {
            client_protocol: 766,
            chain_json: r#"{"chain":["a.b.c"]}"#.into(),
            client_data_jwt: "d.e.f".into(),
        }
        .encode();
        let wire3 = client.encode_batch(&[&login]).unwrap();
        assert_eq!(wire3[0], GAME_PACKET_WRAPPER);
        assert_eq!(wire3[1], CompressionAlgorithm::Deflate.as_byte());
        assert_eq!(server.decode_batch(&wire3).unwrap(), vec![login]);

        // 3. Enable AES-256-CTR + checksum encryption
        let key = Zeroizing::new([0x77u8; 32]);
        client
            .enable_encryption(BedrockCipher::new(key.clone()))
            .unwrap();
        server.enable_encryption(BedrockCipher::new(key)).unwrap();
        assert!(
            client
                .enable_encryption(BedrockCipher::new(Zeroizing::new([0u8; 32])))
                .is_err()
        );
        let c2s = ClientToServerHandshake.encode();
        let wire4 = client.encode_batch(&[&c2s]).unwrap();
        assert_eq!(wire4[0], GAME_PACKET_WRAPPER);
        assert_eq!(server.decode_batch(&wire4).unwrap(), vec![c2s]);
    }
}
