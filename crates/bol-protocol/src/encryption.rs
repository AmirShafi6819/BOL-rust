//! Bedrock Edition `1.21.50` / `1.21.51` transport encryption (`VER-001`).
//!
//! Verified against `gophertunnel` (`e181313e71`) and `PocketMine-MP` `EncryptionContext`:
//! - `key = SHA-256(salt || shared_secret_48b_be)`
//! - `IV = key[0..12] || [0x00, 0x00, 0x00, 0x02]`
//! - Continuous **`AES-256-CTR`** keystream per direction (NOT reset per batch)
//! - Trailing 8-byte checksum: `SHA-256(counter_u64_le || payload || key)[:8]`
//!   where `payload` **includes** the compression byte and **excludes** `0xFE`.
//! - Leading `0xFE` framing byte remains unencrypted outside the checksum.

use crate::{ProtocolError, Result};
use aes::Aes256;
use ctr::Ctr128BE;
use ctr::cipher::{KeyIvInit, StreamCipher};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Length of the trailing SHA-256 checksum on every encrypted Bedrock batch.
pub const CHECKSUM_LEN: usize = 8;

/// Derives the 32-byte symmetric AES-256-CTR key: `SHA-256(salt || shared_secret_48b_be)`.
#[must_use]
pub fn derive_session_key(salt: &[u8], shared_secret: &[u8; 48]) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(shared_secret);
    let digest = hasher.finalize();
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&digest);
    key
}

fn make_cipher(key: &[u8; 32]) -> Ctr128BE<Aes256> {
    let mut iv = [0u8; 16];
    iv[..12].copy_from_slice(&key[..12]);
    iv[12..16].copy_from_slice(&[0x00, 0x00, 0x00, 0x02]);
    Ctr128BE::<Aes256>::new(key.into(), &iv.into())
}

fn compute_checksum(counter: u64, payload: &[u8], key: &[u8; 32]) -> [u8; CHECKSUM_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(counter.to_le_bytes());
    hasher.update(payload);
    hasher.update(key);
    let digest = hasher.finalize();
    let mut out = [0u8; CHECKSUM_LEN];
    out.copy_from_slice(&digest[..CHECKSUM_LEN]);
    out
}

fn constant_time_eq_8(a: &[u8], b: &[u8; 8]) -> bool {
    if a.len() != 8 {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..8 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Bidirectional continuous AES-256-CTR transport cipher with per-batch SHA-256 checksums.
pub struct BedrockCipher {
    key: Zeroizing<[u8; 32]>,
    send_stream: Ctr128BE<Aes256>,
    recv_stream: Ctr128BE<Aes256>,
    send_counter: u64,
    recv_counter: u64,
}

impl std::fmt::Debug for BedrockCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BedrockCipher")
            .field("send_counter", &self.send_counter)
            .field("recv_counter", &self.recv_counter)
            .finish_non_exhaustive()
    }
}

impl BedrockCipher {
    /// Initializes independent send/receive AES-256-CTR streams starting at counter `0`.
    #[must_use]
    pub fn new(key: Zeroizing<[u8; 32]>) -> Self {
        let send_stream = make_cipher(&key);
        let recv_stream = make_cipher(&key);
        Self {
            key,
            send_stream,
            recv_stream,
            send_counter: 0,
            recv_counter: 0,
        }
    }

    /// Initializes directly from `salt` and the 48-byte big-endian P-384 ECDH X coordinate.
    #[must_use]
    pub fn from_ecdh(salt: &[u8], shared_secret: &[u8; 48]) -> Self {
        Self::new(derive_session_key(salt, shared_secret))
    }

    /// Appends the 8-byte SHA-256 checksum to `payload` (comp_byte || batch) and encrypts it.
    pub fn encrypt(&mut self, payload: &[u8]) -> Vec<u8> {
        let checksum = compute_checksum(self.send_counter, payload, &self.key);
        self.send_counter = self.send_counter.wrapping_add(1);
        let mut buf = Vec::with_capacity(payload.len() + CHECKSUM_LEN);
        buf.extend_from_slice(payload);
        buf.extend_from_slice(&checksum);
        self.send_stream.apply_keystream(&mut buf);
        buf
    }

    /// Decrypts `ciphertext` in place and verifies the trailing 8-byte SHA-256 checksum.
    ///
    /// Returns the decrypted plaintext (`comp_byte || batch`) without the checksum trailer.
    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        if ciphertext.len() < CHECKSUM_LEN + 1 {
            return Err(ProtocolError::InvalidEncryptedFrame);
        }
        let mut buf = ciphertext.to_vec();
        self.recv_stream.apply_keystream(&mut buf);
        let split = buf.len() - CHECKSUM_LEN;
        let expected = compute_checksum(self.recv_counter, &buf[..split], &self.key);
        self.recv_counter = self.recv_counter.wrapping_add(1);
        if !constant_time_eq_8(&buf[split..], &expected) {
            return Err(ProtocolError::ChecksumMismatch);
        }
        buf.truncate(split);
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_ctr_and_checksum_roundtrip() {
        let salt = b"0123456789abcdef";
        let secret = [0x42u8; 48];
        let mut tx = BedrockCipher::from_ecdh(salt, &secret);
        let mut rx = BedrockCipher::from_ecdh(salt, &secret);

        let p1 = b"\xFF\x01\x04"; // ClientToServerHandshake style
        let p2 = b"\x00\xDE\xAD\xBE\xEF";
        let c1 = tx.encrypt(p1);
        let c2 = tx.encrypt(p2);
        // Same plaintext encrypted twice MUST differ because keystream & counter advance.
        let c1_again = tx.encrypt(p1);
        assert_ne!(c1, c1_again);

        assert_eq!(rx.decrypt(&c1).unwrap(), p1);
        assert_eq!(rx.decrypt(&c2).unwrap(), p2);
        assert_eq!(rx.decrypt(&c1_again).unwrap(), p1);
    }

    #[test]
    fn tampered_ciphertext_fails_checksum() {
        let key = Zeroizing::new([0x11u8; 32]);
        let mut tx = BedrockCipher::new(key.clone());
        let mut rx = BedrockCipher::new(key);
        let mut ct = tx.encrypt(b"\xFFhello");
        ct[1] ^= 0x01;
        assert_eq!(rx.decrypt(&ct), Err(ProtocolError::ChecksumMismatch));
    }
}
