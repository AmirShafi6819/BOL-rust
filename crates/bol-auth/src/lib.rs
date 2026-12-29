//! Authentication and cryptographic identity for Minecraft Bedrock Edition
//! `1.21.50` / `1.21.51` (protocol `766`, legacy Mojang P-384 JWT chain).
//!
//! - Uses **NIST P-384 (`secp384r1`)** SPKI DER (120 bytes) and **ES384** raw `r||s` (96 bytes).
//! - Separates **offline username-only mode** (valid ONLY on `online-mode=false` servers)
//!   from **legitimate Microsoft/Xbox Live authentication**.
//! - Never bypasses authentication, DRM, or licensing checks.

pub mod jwt;
pub mod keys;
pub mod microsoft;
pub mod offline;

pub use jwt::{
    JWT_CLOCK_SKEW_SECS, JwtHeader, LEGACY_MOJANG_ROOT_KEY_B64, MAX_CHAIN_LEN, MOJANG_ROOT_KEY_B64,
    VerifiedIdentity, decode_jwt_parts, sign_es384_jwt, validate_mojang_chain,
    validate_mojang_chain_at, verify_es384_jwt,
};
pub use keys::{SessionKeyPair, decode_spki_b64, encode_spki_b64};
pub use microsoft::{
    AUTH_ENDPOINT_LIVE_CONNECT, AUTH_ENDPOINT_LIVE_TOKEN, AUTH_ENDPOINT_MC_BEDROCK,
    AUTH_ENDPOINT_XBL_DEVICE, AUTH_ENDPOINT_XBL_USER, AUTH_ENDPOINT_XSTS, AuthMode,
    MinecraftAuthCredentials, XstsError,
};
pub use offline::{OfflineLoginRequest, build_offline_login};

use std::fmt;

/// Result alias for authentication operations.
pub type Result<T> = std::result::Result<T, AuthError>;

/// Errors produced by key parsing, JWT validation, or auth flows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// Invalid Base64 or Base64URL encoding.
    Base64(&'static str),
    /// Invalid SPKI DER P-384 public key.
    InvalidPublicKey(&'static str),
    /// Invalid JWT structure or algorithm (expected `ES384`).
    InvalidJwt(&'static str),
    /// ES384 signature verification failed.
    InvalidSignature,
    /// Chain did not anchor to a verified Mojang P-384 root public key.
    UntrustedChainRoot,
    /// JSON serialization or deserialization error.
    Json(String),
    /// Random number generation failed.
    Rng(&'static str),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base64(msg) => write!(f, "base64 error: {msg}"),
            Self::InvalidPublicKey(msg) => write!(f, "invalid P-384 public key: {msg}"),
            Self::InvalidJwt(msg) => write!(f, "invalid JWT: {msg}"),
            Self::InvalidSignature => f.write_str("ES384 signature verification failed"),
            Self::UntrustedChainRoot => f.write_str("JWT chain is not anchored to Mojang root key"),
            Self::Json(msg) => write!(f, "JSON error: {msg}"),
            Self::Rng(msg) => write!(f, "RNG error: {msg}"),
        }
    }
}

impl std::error::Error for AuthError {}
