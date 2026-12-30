//! P-256 (`secp256r1`) Xbox Live `ProofKey` JWK and Xbox request signing.
//!
//! The full Xbox Live authentication sequence requires an ES256 proof key in
//! the device/user/title/XSTS payloads and an Xbox `Signature` header over a
//! Windows FILETIME-dated canonical request buffer.

use crate::{AuthError, Result};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde::Serialize;
use std::fmt;
use zeroize::Zeroizing;

/// Seconds between the Unix epoch (1970-01-01) and the Windows FILETIME epoch
/// (1601-01-01).
const FILETIME_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
/// Windows FILETIME ticks per second (100 ns resolution).
const FILETIME_TICKS_PER_SEC: u64 = 10_000_000;
/// Xbox request signature policy version.
const SIGNATURE_POLICY_VERSION: u32 = 1;

/// Public JWK submitted as `ProofKey` in Xbox Live requests.
///
/// This is intentionally not secret; it is embedded in signed request bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofKeyJwk {
    /// Key type (`"EC"`).
    pub kty: &'static str,
    /// Curve (`"P-256"`).
    pub crv: &'static str,
    /// Base64URL unpadded 32-byte X coordinate.
    pub x: String,
    /// Base64URL unpadded 32-byte Y coordinate.
    pub y: String,
    /// Algorithm (`"ES256"`).
    pub alg: &'static str,
    /// Key use (`"sig"`).
    #[serde(rename = "use")]
    pub use_: &'static str,
}

/// Ephemeral P-256 proof key used for one Xbox Live authentication run.
pub struct ProofKey {
    signing: SigningKey,
}

impl fmt::Debug for ProofKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProofKey").finish_non_exhaustive()
    }
}

impl ProofKey {
    /// Generates a fresh random P-256 keypair using OS entropy.
    pub fn generate() -> Result<Self> {
        loop {
            let mut scalar = Zeroizing::new([0u8; 32]);
            getrandom::fill(scalar.as_mut())
                .map_err(|_| AuthError::Rng("OS entropy source failed"))?;
            if let Ok(signing) = SigningKey::from_slice(scalar.as_ref()) {
                return Ok(Self { signing });
            }
        }
    }

    /// Returns the public JWK for embedding in Xbox Live request bodies.
    #[must_use]
    pub fn jwk(&self) -> ProofKeyJwk {
        let point = self.signing.verifying_key().to_sec1_point(false);
        let bytes = point.as_bytes();
        debug_assert_eq!(bytes.len(), 65);
        debug_assert_eq!(bytes[0], 0x04);
        ProofKeyJwk {
            kty: "EC",
            crv: "P-256",
            x: URL_SAFE_NO_PAD.encode(&bytes[1..33]),
            y: URL_SAFE_NO_PAD.encode(&bytes[33..65]),
            alg: "ES256",
            use_: "sig",
        }
    }

    /// Computes the base64 `Signature` header value for an Xbox Live `POST`.
    ///
    /// Buffer layout (big-endian):
    /// `u32(1) || u8(0) || u64(FILETIME) || u8(0) || "POST\0" ||
    /// path\0 || authorization_token\0 || body\0`.
    pub fn sign_request(
        &self,
        method: &str,
        path_and_query: &str,
        authorization_token: &str,
        body: &str,
        unix_secs: i64,
    ) -> Result<String> {
        let timestamp = windows_filetime(unix_secs)?;
        let mut signed = Zeroizing::new(Vec::with_capacity(
            4 + 1
                + 8
                + 1
                + method.len()
                + 1
                + path_and_query.len()
                + 1
                + authorization_token.len()
                + 1
                + body.len()
                + 1,
        ));
        signed.extend_from_slice(&SIGNATURE_POLICY_VERSION.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(&timestamp.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(method.as_bytes());
        signed.push(0);
        signed.extend_from_slice(path_and_query.as_bytes());
        signed.push(0);
        signed.extend_from_slice(authorization_token.as_bytes());
        signed.push(0);
        signed.extend_from_slice(body.as_bytes());
        signed.push(0);

        let signature: Signature = self.signing.sign(&signed);
        let signature_bytes = signature.to_bytes();
        let mut header = Vec::with_capacity(4 + 8 + signature_bytes.len());
        header.extend_from_slice(&SIGNATURE_POLICY_VERSION.to_be_bytes());
        header.extend_from_slice(&timestamp.to_be_bytes());
        header.extend_from_slice(&signature_bytes);
        Ok(STANDARD.encode(header))
    }
}

fn windows_filetime(unix_secs: i64) -> Result<u64> {
    if unix_secs < 0 {
        return Err(AuthError::InvalidResponse(
            "system clock is before the Unix epoch",
        ));
    }
    let unix_secs = u64::try_from(unix_secs)
        .map_err(|_| AuthError::InvalidResponse("system clock out of range"))?;
    unix_secs
        .checked_add(FILETIME_EPOCH_OFFSET_SECS)
        .and_then(|seconds| seconds.checked_mul(FILETIME_TICKS_PER_SEC))
        .ok_or(AuthError::InvalidResponse("system clock out of range"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier;

    #[test]
    fn jwk_has_unpadded_32_byte_coordinates() {
        let key = ProofKey::generate().unwrap();
        let jwk = key.jwk();
        assert_eq!(jwk.kty, "EC");
        assert_eq!(jwk.crv, "P-256");
        assert_eq!(jwk.alg, "ES256");
        assert_eq!(jwk.use_, "sig");
        assert_eq!(URL_SAFE_NO_PAD.decode(&jwk.x).unwrap().len(), 32);
        assert_eq!(URL_SAFE_NO_PAD.decode(&jwk.y).unwrap().len(), 32);
        let rendered = format!("{key:?}");
        assert!(!rendered.contains(&jwk.x));
    }

    #[test]
    fn signature_header_verifies_over_canonical_buffer() {
        let key = ProofKey::generate().unwrap();
        let jwk = key.jwk();
        let unix_secs = 1_700_000_000_i64;
        let body = r#"{"hello":"world"}"#;
        let header = key
            .sign_request("POST", "/user/authenticate", "", body, unix_secs)
            .unwrap();
        let raw = STANDARD.decode(&header).unwrap();
        assert_eq!(raw.len(), 4 + 8 + 64);
        assert_eq!(&raw[..4], &1_u32.to_be_bytes());
        let timestamp = u64::from_be_bytes(raw[4..12].try_into().unwrap());
        assert_eq!(
            timestamp,
            (unix_secs as u64 + FILETIME_EPOCH_OFFSET_SECS) * FILETIME_TICKS_PER_SEC
        );

        let mut signed = Vec::new();
        signed.extend_from_slice(&1_u32.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(&timestamp.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(b"POST\0/user/authenticate\0\0");
        signed.extend_from_slice(body.as_bytes());
        signed.push(0);

        let mut point = Vec::with_capacity(65);
        point.push(0x04);
        point.extend_from_slice(&URL_SAFE_NO_PAD.decode(&jwk.x).unwrap());
        point.extend_from_slice(&URL_SAFE_NO_PAD.decode(&jwk.y).unwrap());
        let verifying = VerifyingKey::from_sec1_bytes(&point).unwrap();
        let signature = Signature::from_slice(&raw[12..]).unwrap();
        verifying.verify(&signed, &signature).unwrap();
    }
}
