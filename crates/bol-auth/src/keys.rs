//! NIST P-384 (`secp384r1`) session keypair, SPKI DER Base64 encoding (120 bytes),
//! ES384 raw `r||s` (96-byte) signing, and ECDH 48-byte big-endian shared secret derivation.

use crate::{AuthError, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use p384::ecdh::diffie_hellman;
use p384::ecdsa::signature::{Signer, Verifier};
use p384::ecdsa::{Signature, SigningKey, VerifyingKey};
use p384::pkcs8::{DecodePublicKey, EncodePublicKey};
use p384::{PublicKey, SecretKey};
use zeroize::Zeroizing;

/// Ephemeral P-384 session identity keypair retained for both Login JWT signing
/// and post-login ECDH transport key exchange (`ServerToClientHandshake`).
#[derive(Clone)]
pub struct SessionKeyPair {
    secret: SecretKey,
}

impl std::fmt::Debug for SessionKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionKeyPair").finish_non_exhaustive()
    }
}

impl SessionKeyPair {
    /// Generates a fresh cryptographically random P-384 session keypair.
    pub fn generate() -> Result<Self> {
        let mut scalar_bytes = Zeroizing::new([0u8; 48]);
        loop {
            getrandom::fill(scalar_bytes.as_mut())
                .map_err(|_| AuthError::Rng("OS entropy source failed"))?;
            if let Ok(secret) = SecretKey::from_slice(scalar_bytes.as_ref()) {
                return Ok(Self { secret });
            }
        }
    }

    /// Returns the public key encoded as Base64 X.509 SPKI DER (120 bytes raw).
    pub fn public_key_spki_b64(&self) -> Result<String> {
        encode_spki_b64(&self.secret.public_key())
    }

    /// Signs `message` with ECDSA P-384 (`ES384`), returning fixed-width IEEE P1363 `r || s` (`96` bytes).
    #[must_use]
    pub fn sign_es384(&self, message: &[u8]) -> [u8; 96] {
        let signing = SigningKey::from(&self.secret);
        let sig: Signature = signing.sign(message);
        let mut out = [0u8; 96];
        out.copy_from_slice(&sig.to_bytes());
        out
    }

    /// Performs P-384 ECDH against a peer's Base64 SPKI DER public key, returning
    /// the 48-byte big-endian X coordinate (wrapped in [`Zeroizing`]).
    pub fn ecdh_shared_secret(&self, peer_spki_b64: &str) -> Result<Zeroizing<[u8; 48]>> {
        let peer_pub = decode_spki_b64(peer_spki_b64)?;
        let shared = diffie_hellman(self.secret.to_nonzero_scalar(), peer_pub.as_affine());
        let mut out = Zeroizing::new([0u8; 48]);
        out.copy_from_slice(shared.raw_secret_bytes());
        Ok(out)
    }
}

/// Encodes a P-384 public key as Base64 standard X.509 SPKI DER (120 bytes raw).
pub fn encode_spki_b64(pub_key: &PublicKey) -> Result<String> {
    let der = pub_key
        .to_public_key_der()
        .map_err(|_| AuthError::InvalidPublicKey("failed to encode SPKI DER"))?;
    Ok(STANDARD.encode(der.as_bytes()))
}

/// Decodes a Base64 standard X.509 SPKI DER P-384 public key.
pub fn decode_spki_b64(spki_b64: &str) -> Result<PublicKey> {
    let der = STANDARD
        .decode(spki_b64)
        .map_err(|_| AuthError::Base64("invalid SPKI Base64"))?;
    PublicKey::from_public_key_der(&der)
        .map_err(|_| AuthError::InvalidPublicKey("invalid P-384 SPKI DER"))
}

/// Verifies an IEEE P1363 raw `r || s` (96-byte) ES384 signature against a P-384 public key.
pub fn verify_es384_raw(pub_key: &PublicKey, message: &[u8], sig_bytes: &[u8]) -> Result<()> {
    let sig = Signature::from_slice(sig_bytes).map_err(|_| AuthError::InvalidSignature)?;
    let verifier = VerifyingKey::from(pub_key);
    verifier
        .verify(message, &sig)
        .map_err(|_| AuthError::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keygen_spki_ecdh_and_es384_roundtrip() {
        let alice = SessionKeyPair::generate().unwrap();
        let bob = SessionKeyPair::generate().unwrap();

        let alice_spki = alice.public_key_spki_b64().unwrap();
        let bob_spki = bob.public_key_spki_b64().unwrap();
        assert_eq!(STANDARD.decode(&alice_spki).unwrap().len(), 120);

        let s1 = alice.ecdh_shared_secret(&bob_spki).unwrap();
        let s2 = bob.ecdh_shared_secret(&alice_spki).unwrap();
        assert_eq!(&*s1, &*s2);

        let msg = b"bol-rust-es384-test";
        let sig = alice.sign_es384(msg);
        let pub_key = decode_spki_b64(&alice_spki).unwrap();
        verify_es384_raw(&pub_key, msg, &sig).unwrap();
    }
}
