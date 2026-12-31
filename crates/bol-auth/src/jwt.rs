//! ES384 compact JWT signing, verification, and Mojang P-384 root chain validation.

use crate::keys::{SessionKeyPair, decode_spki_b64, verify_es384_raw};
use crate::{AuthError, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

/// Verified current Mojang P-384 root public key (`RES-004`, 120-byte SPKI DER).
pub const MOJANG_ROOT_KEY_B64: &str = "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAECRXueJeTDqNRRgJi/vlRufByu/2G0i2Ebt6YMar5QX/R0DIIyrJMcUpruK4QveTfJSTp3Shlq4Gk34cD/4GUWwkv0DVuzeuB+tXija7HBxii03NHDbPAD0AKnLr2wdAp";

/// Verified legacy Mojang P-384 root public key (`RES-004`, 120-byte SPKI DER).
pub const LEGACY_MOJANG_ROOT_KEY_B64: &str = "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE8ELkixyLcwlZryUQcu1TvPOmI2B7vX83ndnWRUaXm74wFfa5f/lwQNTfrLVHa2PmenpGI6JhIMUJaWZrjmMj90NoKNFSNBuKdm8rYiXsfaz3K36x/1U26HpG0ZxK/V1V";

/// Bedrock JWT protected header (`alg: "ES384"`, `x5u: "<SPKI DER Base64>"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwtHeader {
    /// JWS algorithm identifier (must be `"ES384"`).
    pub alg: String,
    /// Base64 SPKI DER P-384 public key identifying the signer.
    pub x5u: String,
}

/// Verified identity extracted from the terminal link of a Bedrock JWT chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedIdentity {
    /// Terminal session P-384 public key (SPKI DER Base64).
    pub identity_public_key: String,
    /// Display name / Gamertag.
    pub display_name: String,
    /// Player UUID string.
    pub identity_uuid: String,
    /// Numeric XUID string (empty in offline mode).
    pub xuid: String,
    /// Whether the chain anchored to a verified Mojang root key.
    pub mojang_verified: bool,
}

/// Maximum number of JWT links accepted in a Bedrock identity chain.
pub const MAX_CHAIN_LEN: usize = 8;

/// Allowed clock-skew grace window (seconds) when checking `nbf`/`exp` claims.
pub const JWT_CLOCK_SKEW_SECS: i64 = 300;

#[derive(Debug, Deserialize)]
struct ChainClaims {
    #[serde(rename = "certificateAuthority", default)]
    certificate_authority: bool,
    nbf: Option<i64>,
    exp: Option<i64>,
    #[serde(rename = "identityPublicKey")]
    identity_public_key: String,
    #[serde(rename = "extraData")]
    extra_data: Option<ExtraData>,
}

#[derive(Debug, Deserialize)]
struct ExtraData {
    #[serde(rename = "displayName", default)]
    display_name: String,
    #[serde(default)]
    identity: String,
    #[serde(rename = "XUID", default)]
    xuid: String,
}

/// Signs any serializable JSON payload as an `ES384` compact JWT using `keypair`.
pub fn sign_es384_jwt<T: Serialize>(keypair: &SessionKeyPair, claims: &T) -> Result<String> {
    let header = JwtHeader {
        alg: "ES384".to_owned(),
        x5u: keypair.public_key_spki_b64()?,
    };
    let h_json = serde_json::to_vec(&header).map_err(|e| AuthError::Json(e.to_string()))?;
    let p_json = serde_json::to_vec(claims).map_err(|e| AuthError::Json(e.to_string()))?;
    let h_b64 = URL_SAFE_NO_PAD.encode(h_json);
    let p_b64 = URL_SAFE_NO_PAD.encode(p_json);
    let signing_input = format!("{h_b64}.{p_b64}");
    let sig = keypair.sign_es384(signing_input.as_bytes());
    let s_b64 = URL_SAFE_NO_PAD.encode(sig);
    Ok(format!("{signing_input}.{s_b64}"))
}

/// Splits and Base64URL-decodes a compact JWT without verifying its signature.
pub fn decode_jwt_parts(token: &str) -> Result<(JwtHeader, Vec<u8>, Vec<u8>)> {
    let mut parts = token.split('.');
    let (Some(h_b64), Some(p_b64), Some(s_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(AuthError::InvalidJwt("expected 3 dot-separated segments"));
    };
    let h_bytes = URL_SAFE_NO_PAD
        .decode(h_b64)
        .map_err(|_| AuthError::Base64("invalid JWT header base64url"))?;
    let p_bytes = URL_SAFE_NO_PAD
        .decode(p_b64)
        .map_err(|_| AuthError::Base64("invalid JWT payload base64url"))?;
    let s_bytes = URL_SAFE_NO_PAD
        .decode(s_b64)
        .map_err(|_| AuthError::Base64("invalid JWT signature base64url"))?;
    let header: JwtHeader =
        serde_json::from_slice(&h_bytes).map_err(|e| AuthError::Json(e.to_string()))?;
    if header.alg != "ES384" {
        return Err(AuthError::InvalidJwt("only ES384 algorithm is accepted"));
    }
    Ok((header, p_bytes, s_bytes))
}

/// Verifies a compact `ES384` JWT signature against its embedded `x5u` public key
/// (and optionally enforces `expected_key_b64`).
pub fn verify_es384_jwt(
    token: &str,
    expected_key_b64: Option<&str>,
) -> Result<(JwtHeader, Vec<u8>)> {
    let (header, payload, sig) = decode_jwt_parts(token)?;
    if let Some(expected) = expected_key_b64
        && header.x5u != expected
    {
        return Err(AuthError::InvalidSignature);
    }
    let pub_key = decode_spki_b64(&header.x5u)?;
    let last_dot = token
        .rfind('.')
        .ok_or(AuthError::InvalidJwt("missing signature separator"))?;
    verify_es384_raw(&pub_key, &token.as_bytes()[..last_dot], &sig)?;
    Ok((header, payload))
}

/// Validates a Bedrock JWT chain, verifying every link's signature, chain length,
/// CA flag, optional `nbf`/`exp` timestamps, and (when `require_mojang_root` is `true`)
/// strict anchoring to one of the two verified Mojang P-384 root keys.
///
/// Pre-root `extraData` is **never** trusted: once a root-signed link is encountered,
/// any prior `extraData` is discarded, and re-anchoring to root more than once is rejected.
pub fn validate_mojang_chain_at(
    chain: &[String],
    require_mojang_root: bool,
    now_unix_secs: Option<i64>,
) -> Result<VerifiedIdentity> {
    validate_chain_against_roots_at(
        chain,
        &[MOJANG_ROOT_KEY_B64, LEGACY_MOJANG_ROOT_KEY_B64],
        require_mojang_root,
        now_unix_secs,
    )
}

/// Shared chain validator parameterised by trusted root SPKI Base64 keys.
///
/// Production callers use the pinned Mojang roots via
/// [`validate_mojang_chain_at`]; `online.rs` passes the same roots and unit
/// tests substitute an ephemeral root key.
pub(crate) fn validate_chain_against_roots_at(
    chain: &[String],
    trusted_roots: &[&str],
    require_mojang_root: bool,
    now_unix_secs: Option<i64>,
) -> Result<VerifiedIdentity> {
    if chain.is_empty() || chain.len() > MAX_CHAIN_LEN {
        return Err(AuthError::InvalidJwt("invalid identity chain length"));
    }
    let mut expected_key: Option<String> = None;
    let mut mojang_verified = false;
    let mut last_extra: Option<ExtraData> = None;
    let mut last_identity_key = String::new();

    for (idx, token) in chain.iter().enumerate() {
        let is_last = idx + 1 == chain.len();
        let (header, payload) = verify_es384_jwt(token, expected_key.as_deref())?;
        let is_root_signer = trusted_roots.iter().any(|root| header.x5u == *root);
        if is_root_signer {
            if mojang_verified {
                return Err(AuthError::InvalidJwt("duplicate Mojang root anchor"));
            }
            // Security invariant: discard any attacker-controlled extraData from pre-root links.
            last_extra = None;
            mojang_verified = true;
        }
        let claims: ChainClaims =
            serde_json::from_slice(&payload).map_err(|e| AuthError::Json(e.to_string()))?;
        if !is_last && !claims.certificate_authority {
            return Err(AuthError::InvalidJwt(
                "non-terminal chain link missing certificateAuthority=true",
            ));
        }
        if let Some(now) = now_unix_secs {
            if let Some(nbf) = claims.nbf
                && now.saturating_add(JWT_CLOCK_SKEW_SECS) < nbf
            {
                return Err(AuthError::InvalidJwt("JWT not yet valid (nbf)"));
            }
            if let Some(exp) = claims.exp
                && now.saturating_sub(JWT_CLOCK_SKEW_SECS) >= exp
            {
                return Err(AuthError::InvalidJwt("JWT expired (exp)"));
            }
        }
        expected_key = Some(claims.identity_public_key.clone());
        last_identity_key = claims.identity_public_key;
        if (!require_mojang_root || mojang_verified) && claims.extra_data.is_some() {
            last_extra = claims.extra_data;
        }
    }

    if require_mojang_root && !mojang_verified {
        return Err(AuthError::UntrustedChainRoot);
    }
    decode_spki_b64(&last_identity_key)?;
    let extra = last_extra.ok_or(AuthError::InvalidJwt("missing extraData in chain"))?;
    Ok(VerifiedIdentity {
        identity_public_key: last_identity_key,
        display_name: extra.display_name,
        identity_uuid: extra.identity,
        xuid: extra.xuid,
        mojang_verified,
    })
}

/// Validates a Bedrock JWT chain without wall-clock `nbf`/`exp` enforcement.
pub fn validate_mojang_chain(
    chain: &[String],
    require_mojang_root: bool,
) -> Result<VerifiedIdentity> {
    validate_mojang_chain_at(chain, require_mojang_root, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mojang_root_keys_decode_as_valid_p384_spki() {
        decode_spki_b64(MOJANG_ROOT_KEY_B64).unwrap();
        decode_spki_b64(LEGACY_MOJANG_ROOT_KEY_B64).unwrap();
    }

    #[test]
    fn rejects_forged_pre_root_chain_spoofing_identity() {
        #[derive(Serialize)]
        struct SpoofClaims<'a> {
            #[serde(rename = "certificateAuthority")]
            ca: bool,
            #[serde(rename = "identityPublicKey")]
            pk: &'a str,
            #[serde(rename = "extraData")]
            extra: SpoofExtra<'a>,
        }
        #[derive(Serialize)]
        struct SpoofExtra<'a> {
            #[serde(rename = "displayName")]
            display_name: &'a str,
            identity: &'a str,
            #[serde(rename = "XUID")]
            xuid: &'a str,
        }
        let attacker = SessionKeyPair::generate().unwrap();
        let link0 = sign_es384_jwt(
            &attacker,
            &SpoofClaims {
                ca: true,
                pk: MOJANG_ROOT_KEY_B64,
                extra: SpoofExtra {
                    display_name: "AdminSpoof",
                    identity: "00000000-0000-0000-0000-000000000001",
                    xuid: "12345",
                },
            },
        )
        .unwrap();
        assert_eq!(
            validate_mojang_chain(&[link0], true),
            Err(AuthError::UntrustedChainRoot)
        );
    }

    #[test]
    fn extreme_clock_values_do_not_overflow_claim_checks() {
        #[derive(Serialize)]
        struct Claims<'a> {
            #[serde(rename = "certificateAuthority")]
            ca: bool,
            nbf: i64,
            exp: i64,
            #[serde(rename = "identityPublicKey")]
            pk: &'a str,
            #[serde(rename = "extraData")]
            extra: Extra<'a>,
        }
        #[derive(Serialize)]
        struct Extra<'a> {
            #[serde(rename = "displayName")]
            display_name: &'a str,
            identity: &'a str,
            #[serde(rename = "XUID")]
            xuid: &'a str,
        }
        let keypair = SessionKeyPair::generate().unwrap();
        let spki = keypair.public_key_spki_b64().unwrap();
        let link = sign_es384_jwt(
            &keypair,
            &Claims {
                ca: true,
                nbf: i64::MIN,
                exp: i64::MAX,
                pk: &spki,
                extra: Extra {
                    display_name: "ExtremeClock",
                    identity: "00000000-0000-0000-0000-000000000001",
                    xuid: "1",
                },
            },
        )
        .unwrap();
        for now in [i64::MIN, i64::MAX] {
            let identity =
                validate_chain_against_roots_at(std::slice::from_ref(&link), &[], false, Some(now))
                    .expect("extreme timestamps must not panic or reject valid window");
            assert_eq!(identity.display_name, "ExtremeClock");
        }
    }
}
