//! Online (Microsoft / Xbox Live) Bedrock login builder.
//!
//! Takes the two-link JWT chain returned by
//! `https://multiplayer.minecraft.net/authentication`, prepends the
//! client-signed certificate link (same layout as the vanilla client /
//! gophertunnel `login.Encode`), verifies the complete three-link chain
//! against the pinned Mojang P-384 roots, and signs `clientData` with the same
//! session P-384 keypair.

use crate::client_data::{ClientDataParams, build_client_data_jwt};
use crate::jwt::{
    LEGACY_MOJANG_ROOT_KEY_B64, MOJANG_ROOT_KEY_B64, decode_jwt_parts, sign_es384_jwt,
    validate_chain_against_roots_at,
};
use crate::keys::SessionKeyPair;
use crate::{AuthError, Result};
use bol_core::TargetVersion;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Valid window around `now` for the client-generated chain link (`±6 hours`,
/// matching gophertunnel `login.Encode`).
const CLIENT_LINK_HALF_LIFETIME_SECS: i64 = 6 * 60 * 60;

/// Parameters for building an online login payload from an authenticated chain.
pub struct OnlineLoginRequest<'a> {
    /// Raw JSON response body from `multiplayer.minecraft.net/authentication`
    /// (`{"chain":["<jwt>","<jwt>"]}`). Redacted in `Debug` output.
    pub chain_json: &'a str,
    /// Target Bedrock version (`1.21.51` or `1.21.50`).
    pub version: TargetVersion,
    /// Target server address string (`host:port`) for `clientData.ServerAddress`.
    pub server_address: &'a str,
    /// Language code (e.g. `"en_US"`).
    pub language_code: &'a str,
    /// Stable client/device UUID.
    pub device_id: Uuid,
    /// Random per-session ID.
    pub client_random_id: i64,
    /// Bedrock `DeviceOS` enum value; must match the Xbox auth title platform.
    pub device_os: i32,
    /// Expected protected `extraData.titleId` from the title authentication,
    /// when known (e.g. `"2047319603"` for Nintendo Switch).
    pub expected_title_id: Option<&'a str>,
    /// Current Unix timestamp in seconds (used for chain validation and the
    /// client-generated link validity window).
    pub now_unix_secs: i64,
}

impl std::fmt::Debug for OnlineLoginRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineLoginRequest")
            .field("chain_json", &"<redacted>")
            .field("version", &self.version)
            .field("server_address", &self.server_address)
            .field("language_code", &self.language_code)
            .field("device_id", &self.device_id)
            .field("client_random_id", &self.client_random_id)
            .field("device_os", &self.device_os)
            .field("expected_title_id", &self.expected_title_id)
            .field("now_unix_secs", &self.now_unix_secs)
            .finish()
    }
}

impl Clone for OnlineLoginRequest<'_> {
    fn clone(&self) -> Self {
        Self {
            chain_json: self.chain_json,
            version: self.version,
            server_address: self.server_address,
            language_code: self.language_code,
            device_id: self.device_id,
            client_random_id: self.client_random_id,
            device_os: self.device_os,
            expected_title_id: self.expected_title_id,
            now_unix_secs: self.now_unix_secs,
        }
    }
}

/// Generated online login JWT chain and `clientData` JWT.
#[derive(Clone)]
pub struct OnlineLoginBundle {
    /// Serialized `{"chain":["<client-link>","<mojang-link>","<identity-link>"]}`.
    pub chain_json: String,
    /// Compact `clientData` JWT signed by the same session keypair.
    pub client_data_jwt: String,
}

impl std::fmt::Debug for OnlineLoginBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineLoginBundle").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct AuthChainResponse {
    chain: Vec<String>,
}

#[derive(Serialize)]
struct ChainWrapper {
    chain: Vec<String>,
}

#[derive(Serialize)]
struct ClientIdentityLink<'a> {
    #[serde(rename = "identityPublicKey")]
    identity_public_key: &'a str,
    #[serde(rename = "certificateAuthority")]
    certificate_authority: bool,
    nbf: i64,
    exp: i64,
}

/// Builds a verified online login bundle anchored to the pinned Mojang roots.
pub fn build_online_login(
    keypair: &SessionKeyPair,
    req: &OnlineLoginRequest<'_>,
) -> Result<OnlineLoginBundle> {
    build_online_login_with_roots(
        keypair,
        req,
        &[MOJANG_ROOT_KEY_B64, LEGACY_MOJANG_ROOT_KEY_B64],
    )
}

pub(crate) fn build_online_login_with_roots(
    keypair: &SessionKeyPair,
    req: &OnlineLoginRequest<'_>,
    trusted_roots: &[&str],
) -> Result<OnlineLoginBundle> {
    let response: AuthChainResponse =
        serde_json::from_str(req.chain_json).map_err(|error| AuthError::Json(error.to_string()))?;
    if response.chain.len() != 2 {
        return Err(AuthError::InvalidResponse(
            "Bedrock auth chain must contain exactly 2 tokens",
        ));
    }
    let auth_chain = response.chain;

    // The first auth-chain link is signed by the Mojang root key; its `x5u`
    // becomes the `identityPublicKey` of our client-generated preamble link.
    let (first_header, _, _) = decode_jwt_parts(&auth_chain[0])?;
    let (_, second_payload, _) = decode_jwt_parts(&auth_chain[1])?;

    // Require the title-bound protected `extraData.titleId` from the final link.
    let second_claims: serde_json::Value = serde_json::from_slice(&second_payload)
        .map_err(|error| AuthError::Json(error.to_string()))?;
    let title_id = second_claims
        .get("extraData")
        .and_then(|extra| extra.get("titleId"))
        .and_then(|value| match value {
            serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
            serde_json::Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .ok_or(AuthError::InvalidResponse(
            "Bedrock auth chain missing extraData.titleId",
        ))?;
    if let Some(expected_title_id) = req.expected_title_id
        && title_id != expected_title_id
    {
        return Err(AuthError::InvalidResponse(
            "Bedrock auth chain titleId does not match configured auth title",
        ));
    }

    let client_link = sign_es384_jwt(
        keypair,
        &ClientIdentityLink {
            identity_public_key: &first_header.x5u,
            certificate_authority: true,
            nbf: req
                .now_unix_secs
                .saturating_sub(CLIENT_LINK_HALF_LIFETIME_SECS),
            exp: req
                .now_unix_secs
                .saturating_add(CLIENT_LINK_HALF_LIFETIME_SECS),
        },
    )?;
    let mut full_chain = Vec::with_capacity(3);
    full_chain.push(client_link);
    full_chain.extend(auth_chain);

    let verified =
        validate_chain_against_roots_at(&full_chain, trusted_roots, true, Some(req.now_unix_secs))?;
    if verified.identity_public_key != keypair.public_key_spki_b64()? {
        return Err(AuthError::InvalidJwt(
            "chain identityPublicKey does not match session keypair",
        ));
    }
    if verified.display_name.trim().is_empty() {
        return Err(AuthError::InvalidJwt(
            "authenticated chain has empty displayName",
        ));
    }
    let xuid: u64 = verified
        .xuid
        .parse()
        .map_err(|_| AuthError::InvalidJwt("authenticated chain XUID is not numeric"))?;
    if xuid == 0 {
        return Err(AuthError::InvalidJwt(
            "authenticated chain XUID must be non-zero",
        ));
    }
    let identity_uuid = Uuid::parse_str(&verified.identity_uuid)
        .map_err(|_| AuthError::InvalidJwt("authenticated chain identity is not a UUID"))?;
    if identity_uuid.is_nil() {
        return Err(AuthError::InvalidJwt(
            "authenticated chain identity UUID must not be nil",
        ));
    }

    let self_signed_id = Uuid::new_v4().to_string();
    let client_data_jwt = build_client_data_jwt(
        keypair,
        &ClientDataParams {
            device_id: req.device_id,
            client_random_id: req.client_random_id,
            device_os: req.device_os,
            game_version: req.version.as_str(),
            language_code: req.language_code,
            self_signed_id: &self_signed_id,
            server_address: req.server_address,
            third_party_name: Some(&verified.display_name),
        },
    )?;
    let chain_json = serde_json::to_string(&ChainWrapper { chain: full_chain })
        .map_err(|error| AuthError::Json(error.to_string()))?;
    Ok(OnlineLoginBundle {
        chain_json,
        client_data_jwt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jwt::verify_es384_jwt;
    use serde_json::json;

    struct SyntheticChain {
        root: SessionKeyPair,
        client: SessionKeyPair,
        chain_json: String,
        root_spki: String,
        client_spki: String,
        now: i64,
    }

    fn synthetic_chain(client: SessionKeyPair, title_id: Option<&str>) -> SyntheticChain {
        let now = 1_700_000_000_i64;
        let root = SessionKeyPair::generate().unwrap();
        let intermediate = SessionKeyPair::generate().unwrap();
        let root_spki = root.public_key_spki_b64().unwrap();
        let intermediate_spki = intermediate.public_key_spki_b64().unwrap();
        let client_spki = client.public_key_spki_b64().unwrap();
        let link0 = sign_es384_jwt(
            &root,
            &json!({
                "certificateAuthority": true,
                "identityPublicKey": intermediate_spki,
                "nbf": now - 60,
                "exp": now + 3600,
                "iss": "Mojang"
            }),
        )
        .unwrap();
        let mut extra = json!({
            "displayName": "OnlinePlayer",
            "identity": "11111111-2222-4333-8444-555555555555",
            "XUID": "2535427801234567"
        });
        if let Some(title_id) = title_id {
            extra["titleId"] = json!(title_id);
        }
        let link1 = sign_es384_jwt(
            &intermediate,
            &json!({
                "certificateAuthority": true,
                "identityPublicKey": client_spki,
                "extraData": extra,
                "nbf": now - 60,
                "exp": now + 3600,
                "iss": "Mojang"
            }),
        )
        .unwrap();
        let chain_json = serde_json::to_string(&json!({ "chain": [link0, link1] })).unwrap();
        SyntheticChain {
            root,
            client,
            chain_json,
            root_spki,
            client_spki,
            now,
        }
    }

    #[test]
    fn builds_verified_three_link_online_chain_and_client_data() {
        let client = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(client.clone(), Some("2047319603"));
        let req = OnlineLoginRequest {
            chain_json: &fixture.chain_json,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 12345,
            device_os: 12,
            expected_title_id: Some("2047319603"),
            now_unix_secs: fixture.now,
        };
        let bundle =
            build_online_login_with_roots(&fixture.client, &req, &[fixture.root_spki.as_str()])
                .unwrap();

        let chain: AuthChainResponse = serde_json::from_str(&bundle.chain_json).unwrap();
        assert_eq!(chain.chain.len(), 3);
        let (client_header, payload) = verify_es384_jwt(&chain.chain[0], None).unwrap();
        assert_eq!(client_header.x5u, fixture.client_spki);
        let client_claims: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(
            client_claims["identityPublicKey"], fixture.root_spki,
            "client link must point to the Mojang root chain link"
        );
        assert_eq!(client_claims["certificateAuthority"], true);
        assert_eq!(client_claims["nbf"], fixture.now - 6 * 3600);
        assert_eq!(client_claims["exp"], fixture.now + 6 * 3600);

        let verified = validate_chain_against_roots_at(
            &chain.chain,
            &[fixture.root_spki.as_str()],
            true,
            Some(fixture.now),
        )
        .unwrap();
        assert!(verified.mojang_verified);
        assert_eq!(verified.identity_public_key, fixture.client_spki);
        assert_eq!(verified.display_name, "OnlinePlayer");
        assert_eq!(verified.xuid, "2535427801234567");

        let (data_header, data_payload) =
            verify_es384_jwt(&bundle.client_data_jwt, Some(&fixture.client_spki)).unwrap();
        assert_eq!(data_header.x5u, fixture.client_spki);
        let data: serde_json::Value = serde_json::from_slice(&data_payload).unwrap();
        assert_eq!(data["DeviceOS"], 12);
        assert_eq!(data["GameVersion"], "1.21.51");
        assert_eq!(data["ServerAddress"], "127.0.0.1:19132");
        assert_eq!(data["ThirdPartyName"], "OnlinePlayer");
        assert_eq!(data["ClientRandomId"], 12345);
        let _ = fixture.root;
    }

    #[test]
    fn production_builder_rejects_chain_not_anchored_to_mojang_root() {
        let client = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(client.clone(), Some("2047319603"));
        let req = OnlineLoginRequest {
            chain_json: &fixture.chain_json,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
            device_os: 12,
            expected_title_id: Some("2047319603"),
            now_unix_secs: fixture.now,
        };
        assert_eq!(
            build_online_login(&client, &req).unwrap_err(),
            AuthError::UntrustedChainRoot
        );
    }

    #[test]
    fn rejects_missing_or_mismatched_title_id_and_malformed_chain() {
        let client = SessionKeyPair::generate().unwrap();
        let missing = synthetic_chain(client.clone(), None);
        let req = OnlineLoginRequest {
            chain_json: &missing.chain_json,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
            device_os: 12,
            expected_title_id: Some("2047319603"),
            now_unix_secs: missing.now,
        };
        assert_eq!(
            build_online_login_with_roots(&client, &req, &[missing.root_spki.as_str()])
                .unwrap_err(),
            AuthError::InvalidResponse("Bedrock auth chain missing extraData.titleId")
        );

        let mismatched = synthetic_chain(client.clone(), Some("896928775"));
        let req = OnlineLoginRequest {
            chain_json: &mismatched.chain_json,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
            device_os: 12,
            expected_title_id: Some("2047319603"),
            now_unix_secs: mismatched.now,
        };
        assert_eq!(
            build_online_login_with_roots(&client, &req, &[mismatched.root_spki.as_str()])
                .unwrap_err(),
            AuthError::InvalidResponse(
                "Bedrock auth chain titleId does not match configured auth title"
            )
        );

        let malformed = synthetic_chain(client.clone(), Some("2047319603"));
        let one_link = serde_json::to_string(&json!({
            "chain": [serde_json::from_str::<serde_json::Value>(&malformed.chain_json)
                .unwrap()["chain"][0].clone()]
        }))
        .unwrap();
        let req = OnlineLoginRequest {
            chain_json: &one_link,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
            device_os: 12,
            expected_title_id: None,
            now_unix_secs: malformed.now,
        };
        assert_eq!(
            build_online_login_with_roots(&client, &req, &[malformed.root_spki.as_str()])
                .unwrap_err(),
            AuthError::InvalidResponse("Bedrock auth chain must contain exactly 2 tokens")
        );
    }

    #[test]
    fn rejects_chain_bound_to_a_different_client_keypair() {
        let chain_client = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(chain_client, Some("2047319603"));
        let other_client = SessionKeyPair::generate().unwrap();
        let req = OnlineLoginRequest {
            chain_json: &fixture.chain_json,
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
            device_os: 12,
            expected_title_id: Some("2047319603"),
            now_unix_secs: fixture.now,
        };
        assert_eq!(
            build_online_login_with_roots(&other_client, &req, &[fixture.root_spki.as_str()])
                .unwrap_err(),
            AuthError::InvalidJwt("chain identityPublicKey does not match session keypair")
        );
    }

    #[test]
    fn extreme_clock_values_do_not_overflow_client_link_window() {
        let client = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(client.clone(), Some("2047319603"));
        for now in [i64::MIN, i64::MAX] {
            let req = OnlineLoginRequest {
                chain_json: &fixture.chain_json,
                version: TargetVersion::V1_21_51,
                server_address: "127.0.0.1:19132",
                language_code: "en_US",
                device_id: Uuid::new_v4(),
                client_random_id: 1,
                device_os: 12,
                expected_title_id: Some("2047319603"),
                now_unix_secs: now,
            };
            assert!(
                build_online_login_with_roots(&client, &req, &[fixture.root_spki.as_str()])
                    .is_err()
            );
        }
    }
}
