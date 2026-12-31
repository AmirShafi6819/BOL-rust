//! Shared `clientData` JWT builder used by both offline and online login.

use crate::Result;
use crate::jwt::sign_es384_jwt;
use crate::keys::SessionKeyPair;
use serde::Serialize;
use uuid::Uuid;

/// Inputs for the self-signed `clientData` JWT claims.
pub(crate) struct ClientDataParams<'a> {
    /// Stable device UUID.
    pub device_id: Uuid,
    /// Random per-session ID.
    pub client_random_id: i64,
    /// Numeric Bedrock `DeviceOS` enum value (must match the auth title online).
    pub device_os: i32,
    /// Game version string (`1.21.51` / `1.21.50`).
    pub game_version: &'a str,
    /// Language code (e.g. `en_US`).
    pub language_code: &'a str,
    /// Stable self-signed identity UUID.
    pub self_signed_id: &'a str,
    /// Server address `host:port`.
    pub server_address: &'a str,
    /// Authenticated Xbox gamertag (`ThirdPartyName`), present in online logins.
    pub third_party_name: Option<&'a str>,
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
    self_signed_id: &'a str,
    #[serde(rename = "ServerAddress")]
    server_address: &'a str,
    #[serde(rename = "ThirdPartyName", skip_serializing_if = "Option::is_none")]
    third_party_name: Option<&'a str>,
    #[serde(rename = "UIProfile")]
    ui_profile: i32,
}

/// Signs a compact ES384 `clientData` JWT with the session P-384 keypair.
pub(crate) fn build_client_data_jwt(
    keypair: &SessionKeyPair,
    params: &ClientDataParams<'_>,
) -> Result<String> {
    let claims = ClientDataClaims {
        client_random_id: params.client_random_id,
        current_input_mode: 1, // Keyboard & Mouse
        default_input_mode: 1,
        device_id: params.device_id.simple().to_string(),
        device_model: "BOL-rust Linux",
        device_os: params.device_os,
        game_version: params.game_version,
        gui_scale: 0,
        language_code: params.language_code,
        self_signed_id: params.self_signed_id,
        server_address: params.server_address,
        third_party_name: params.third_party_name,
        ui_profile: 0, // Classic
    };
    sign_es384_jwt(keypair, &claims)
}
