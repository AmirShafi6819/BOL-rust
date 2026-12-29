//! Legitimate Microsoft Live Connect -> Xbox Live -> Minecraft Bedrock (`766`)
//! authentication constants, credential types, and XSTS error mapping (`RES-004`).
//!
//! HTTP transport and Linux `keyring`/`secret-service` persistence will layer
//! cleanly on top once async HTTP/TLS crates are added to `bol-auth`.

use zeroize::Zeroizing;

/// Microsoft Live Connect OAuth2 device-code initiation endpoint.
pub const AUTH_ENDPOINT_LIVE_CONNECT: &str = "https://login.live.com/oauth20_connect.srf";
/// Microsoft Live Connect OAuth2 token / refresh endpoint.
pub const AUTH_ENDPOINT_LIVE_TOKEN: &str = "https://login.live.com/oauth20_token.srf";
/// Xbox Live User authentication endpoint.
pub const AUTH_ENDPOINT_XBL_USER: &str = "https://user.auth.xboxlive.com/user/authenticate";
/// Xbox Live Device authentication endpoint (requires P-256 ProofKey & HTTP Signature).
pub const AUTH_ENDPOINT_XBL_DEVICE: &str = "https://device.auth.xboxlive.com/device/authenticate";
/// Xbox Live XSTS authorization endpoint (relying party `https://multiplayer.minecraft.net/`).
pub const AUTH_ENDPOINT_XSTS: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
/// Minecraft Bedrock legacy JWT chain endpoint (protocol `766`, `1.21.50` / `1.21.51`).
pub const AUTH_ENDPOINT_MC_BEDROCK: &str = "https://multiplayer.minecraft.net/authentication";

/// Explicit authentication mode selector (never silently falls back from Microsoft to Offline).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthMode {
    /// Offline self-signed username mode (`online-mode=false` servers ONLY).
    Offline,
    /// Legitimate Microsoft / Xbox Live authenticated mode.
    MicrosoftOnline,
}

/// Verified XSTS `XErr` error codes (`RES-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum XstsError {
    /// `2148916233`: Microsoft account has no Xbox profile/Gamertag created yet.
    NoXboxProfile,
    /// `2148916235`: Xbox Live is unavailable in this country/region.
    RegionUnavailable,
    /// `2148916238`: Child/minor account must be added to a Microsoft Family group.
    ChildAccountNeedsFamily,
    /// Unrecognized `XErr` value.
    Other(u64),
}

impl XstsError {
    /// Maps a numeric Xbox XSTS `XErr` code to a typed error.
    #[must_use]
    pub const fn from_code(code: u64) -> Self {
        match code {
            2_148_916_233 => Self::NoXboxProfile,
            2_148_916_235 => Self::RegionUnavailable,
            2_148_916_238 => Self::ChildAccountNeedsFamily,
            other => Self::Other(other),
        }
    }
}

/// Redacted container holding live Bedrock auth chain material in memory.
pub struct MinecraftAuthCredentials {
    /// Auth mode that produced these credentials.
    pub mode: AuthMode,
    /// Mojang-signed or self-signed JSON chain (`{"chain":[...]}`).
    pub chain_json: Zeroizing<String>,
    /// Compact `clientData` JWT.
    pub client_data_jwt: Zeroizing<String>,
}

impl std::fmt::Debug for MinecraftAuthCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MinecraftAuthCredentials")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xsts_error_codes_map_accurately() {
        assert_eq!(
            XstsError::from_code(2_148_916_233),
            XstsError::NoXboxProfile
        );
        assert_eq!(
            XstsError::from_code(2_148_916_235),
            XstsError::RegionUnavailable
        );
        assert_eq!(
            XstsError::from_code(2_148_916_238),
            XstsError::ChildAccountNeedsFamily
        );
        assert_eq!(XstsError::from_code(12345), XstsError::Other(12345));
    }
}
