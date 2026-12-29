//! Explicit offline username-based login builder (**valid ONLY for `online-mode=false` servers**).
//!
//! Never use this as a silent fallback when Microsoft/Xbox Live authentication fails.

use crate::Result;
use crate::jwt::sign_es384_jwt;
use crate::keys::SessionKeyPair;
use bol_core::TargetVersion;
use serde::Serialize;
use uuid::Uuid;

/// Parameters for building a self-signed offline login payload.
#[derive(Debug, Clone)]
pub struct OfflineLoginRequest<'a> {
    /// Chosen player display name.
    pub username: &'a str,
    /// Target Bedrock version (`1.21.51` or `1.21.50`).
    pub version: TargetVersion,
    /// Target server address string (`host:port`).
    pub server_address: &'a str,
    /// Language code (e.g. `"en_US"`).
    pub language_code: &'a str,
    /// Stable client/device UUID.
    pub device_id: Uuid,
    /// Random per-session ID.
    pub client_random_id: i64,
}

/// Generated offline login JWT chain and `clientData` JWT.
#[derive(Clone)]
pub struct OfflineLoginBundle {
    /// Serialized `{"chain":["<self-signed-jwt>"]}` JSON string.
    pub chain_json: String,
    /// Compact `clientData` JWT signed by the same session keypair.
    pub client_data_jwt: String,
}

impl std::fmt::Debug for OfflineLoginBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineLoginBundle").finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct ChainWrapper {
    chain: Vec<String>,
}

#[derive(Serialize)]
struct OfflineExtraData<'a> {
    #[serde(rename = "displayName")]
    display_name: &'a str,
    identity: String,
    #[serde(rename = "XUID")]
    xuid: &'static str,
}

#[derive(Serialize)]
struct OfflineChainClaims<'a> {
    #[serde(rename = "certificateAuthority")]
    certificate_authority: bool,
    nbf: i64,
    exp: i64,
    #[serde(rename = "identityPublicKey")]
    identity_public_key: String,
    #[serde(rename = "extraData")]
    extra_data: OfflineExtraData<'a>,
}

#[derive(Serialize)]
struct ClientDataClaims<'a> {
    #[serde(rename = "ClientRandomId")]
    client_random_id: i64,
    #[serde(rename = "CurrentInputMode")]
    current_input_mode: i32,
    #[serde(rename = "DefaultInputMode")]
    default_input_mode: i32,
    #[serde(rename = "DeviceId")]
    device_id: String,
    #[serde(rename = "DeviceModel")]
    device_model: &'static str,
    #[serde(rename = "DeviceOS")]
    device_os: i32,
    #[serde(rename = "GameVersion")]
    game_version: &'a str,
    #[serde(rename = "GuiScale")]
    gui_scale: i32,
    #[serde(rename = "LanguageCode")]
    language_code: &'a str,
    #[serde(rename = "SelfSignedId")]
    self_signed_id: String,
    #[serde(rename = "ServerAddress")]
    server_address: &'a str,
    #[serde(rename = "UIProfile")]
    ui_profile: i32,
}

/// Builds a self-signed ES384 login bundle for `online-mode=false` servers.
pub fn build_offline_login(
    keypair: &SessionKeyPair,
    req: &OfflineLoginRequest<'_>,
    now_unix_secs: i64,
) -> Result<OfflineLoginBundle> {
    let spki = keypair.public_key_spki_b64()?;
    let offline_uuid = Uuid::new_v3(
        &Uuid::NAMESPACE_OID,
        format!("OfflinePlayer:{}", req.username).as_bytes(),
    );
    let claims = OfflineChainClaims {
        certificate_authority: true,
        nbf: now_unix_secs - 60,
        exp: now_unix_secs + 86_400,
        identity_public_key: spki,
        extra_data: OfflineExtraData {
            display_name: req.username,
            identity: offline_uuid.to_string(),
            xuid: "",
        },
    };
    let identity_jwt = sign_es384_jwt(keypair, &claims)?;
    let chain_json = serde_json::to_string(&ChainWrapper {
        chain: vec![identity_jwt],
    })
    .map_err(|e| crate::AuthError::Json(e.to_string()))?;

    let client_claims = ClientDataClaims {
        client_random_id: req.client_random_id,
        current_input_mode: 1, // Keyboard & Mouse
        default_input_mode: 1,
        device_id: req.device_id.simple().to_string(),
        device_model: "BOL-rust Linux",
        device_os: 7, // Windows 10/Desktop enum value used for widest server compat (see UNK-010)
        game_version: req.version.as_str(),
        gui_scale: 0,
        language_code: req.language_code,
        self_signed_id: offline_uuid.to_string(),
        server_address: req.server_address,
        ui_profile: 0, // Classic
    };
    let client_data_jwt = sign_es384_jwt(keypair, &client_claims)?;
    Ok(OfflineLoginBundle {
        chain_json,
        client_data_jwt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthError;
    use crate::jwt::validate_mojang_chain;

    #[test]
    fn offline_chain_verifies_self_signed_but_rejected_as_mojang_root() {
        let kp = SessionKeyPair::generate().unwrap();
        let bundle = build_offline_login(
            &kp,
            &OfflineLoginRequest {
                username: "BolTester",
                version: TargetVersion::V1_21_51,
                server_address: "127.0.0.1:19132",
                language_code: "en_US",
                device_id: Uuid::new_v4(),
                client_random_id: 42,
            },
            1_700_000_000,
        )
        .unwrap();

        #[derive(serde::Deserialize)]
        struct CW {
            chain: Vec<String>,
        }
        let cw: CW = serde_json::from_str(&bundle.chain_json).unwrap();
        let id = validate_mojang_chain(&cw.chain, false).unwrap();
        assert_eq!(id.display_name, "BolTester");
        assert!(!id.mojang_verified);
        assert_eq!(
            validate_mojang_chain(&cw.chain, true),
            Err(AuthError::UntrustedChainRoot)
        );
    }
}
