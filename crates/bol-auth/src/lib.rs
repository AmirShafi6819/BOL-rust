//! Authentication and cryptographic identity for Minecraft Bedrock Edition
//! `1.21.50` / `1.21.51` (protocol `766`, legacy Mojang P-384 JWT chain).
//!
//! - Uses **NIST P-384 (`secp384r1`)** SPKI DER (120 bytes) and **ES384** raw `r||s` (96 bytes).
//! - Separates **offline username-only mode** (valid ONLY on `online-mode=false` servers)
//!   from **legitimate Microsoft/Xbox Live authentication** (Live Connect device code
//!   -> P-256 ProofKey-signed Xbox Live device/user/title/XSTS -> `multiplayer.minecraft.net/authentication`).
//! - Never bypasses authentication, DRM, or licensing checks.
//! - Credential persistence goes through Linux Secret Service (`keyring` + pure-Rust
//!   `secret-service`/`zbus`); tokens are never written to plaintext files and
//!   `Debug` output redacts headers, bodies, and secrets.

mod client_data;
pub mod credential_store;
pub mod http;
pub mod jwt;
pub mod keys;
pub mod microsoft;
pub mod offline;
pub mod online;
pub mod proof_key;

pub use credential_store::{
    CREDENTIAL_SERVICE, CredentialStore, MemoryCredentialStore, SecretServiceStore,
};
pub use http::{HttpMethod, HttpRequest, HttpResponse, HttpTransport, UreqTransport};
pub use jwt::{
    JWT_CLOCK_SKEW_SECS, JwtHeader, LEGACY_MOJANG_ROOT_KEY_B64, MAX_CHAIN_LEN, MOJANG_ROOT_KEY_B64,
    VerifiedIdentity, decode_jwt_parts, sign_es384_jwt, validate_mojang_chain,
    validate_mojang_chain_at, verify_es384_jwt,
};
pub use keys::{SessionKeyPair, decode_spki_b64, encode_spki_b64};
pub use microsoft::{
    AUTH_ENDPOINT_LIVE_CONNECT, AUTH_ENDPOINT_LIVE_TOKEN, AUTH_ENDPOINT_MC_BEDROCK,
    AUTH_ENDPOINT_XBL_DEVICE, AUTH_ENDPOINT_XBL_TITLE, AUTH_ENDPOINT_XBL_USER, AUTH_ENDPOINT_XSTS,
    AUTH_SCOPE, AuthEnvironment, AuthMode, AuthTitle, DeviceCodePrompt, MicrosoftAuthContext,
    MicrosoftAuthCredentials, MicrosoftAuthenticator, SystemEnvironment, XstsError,
};
pub use offline::{OfflineLoginBundle, OfflineLoginRequest, build_offline_login};
pub use online::{OnlineLoginRequest, build_online_login};
pub use proof_key::{ProofKey, ProofKeyJwk};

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
    /// HTTP transport, TLS, or protocol failure (contains no credentials).
    Http(String),
    /// Non-2xx HTTP status from an authentication endpoint without a structured error.
    HttpStatus {
        /// Logical step/endpoint description.
        step: &'static str,
        /// HTTP status code returned by the endpoint.
        status: u16,
    },
    /// Secure credential store operation failed.
    CredentialStore(String),
    /// OAuth / device-code error from Microsoft (`error`, `error_description`).
    OAuth {
        /// OAuth error code (e.g. `authorization_declined`, `expired_token`).
        code: String,
        /// Human-readable error description (possibly empty).
        description: String,
    },
    /// Device-code sign-in expired before authorization completed.
    DeviceCodeExpired,
    /// Sign-in was cancelled by the caller (for example, client shutdown).
    Cancelled,
    /// Xbox Live / XSTS request failed with an HTTP status and optional `XErr`.
    XboxLive {
        /// Logical step (e.g. `xsts/authorize`).
        step: &'static str,
        /// HTTP status code returned by Xbox Live.
        status: u16,
        /// Parsed `XErr` code, when present in header or body.
        xerr: Option<XstsError>,
    },
    /// Unexpected or malformed authentication server response.
    InvalidResponse(&'static str),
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
            Self::Http(msg) => write!(f, "HTTP error: {msg}"),
            Self::HttpStatus { step, status } => {
                write!(f, "{step} failed with HTTP status {status}")
            }
            Self::CredentialStore(msg) => write!(f, "credential store error: {msg}"),
            Self::OAuth { code, description } => {
                if description.is_empty() {
                    write!(f, "OAuth error: {code}")
                } else {
                    write!(f, "OAuth error: {code} ({description})")
                }
            }
            Self::DeviceCodeExpired => f.write_str("device-code sign-in expired before completion"),
            Self::Cancelled => f.write_str("authentication cancelled"),
            Self::XboxLive { step, status, xerr } => match xerr {
                Some(xerr) => write!(
                    f,
                    "Xbox Live {step} failed (HTTP {status}): {xerr} (XErr {})",
                    xerr.code()
                ),
                None => write!(f, "Xbox Live {step} failed (HTTP {status})"),
            },
            Self::InvalidResponse(msg) => write!(f, "invalid auth response: {msg}"),
        }
    }
}

impl std::error::Error for AuthError {}
