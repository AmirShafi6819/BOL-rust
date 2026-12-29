//! Version compatibility isolation for Minecraft Bedrock `1.21.50` and `1.21.51`.
//!
//! Both versions share network protocol version `766` and RakNet protocol `11`.
//! Version-specific differences (such as game version strings sent in `Login`
//! JWTs and RakNet MOTD replies) are isolated here rather than scattered.

use std::fmt;

/// Network protocol version shared by Minecraft Bedrock `1.21.50` and `1.21.51`.
pub const PROTOCOL_VERSION_766: i32 = 766;

/// RakNet transport protocol version used by Minecraft Bedrock `1.21.50` / `1.21.51`.
pub const RAKNET_PROTOCOL_VERSION_11: u8 = 11;

/// Supported target release for BOL-rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetVersion {
    /// Minecraft Bedrock Edition `1.21.51` (primary reference target).
    V1_21_51,
    /// Minecraft Bedrock Edition `1.21.50` (compatibility target).
    V1_21_50,
}

impl TargetVersion {
    /// Default primary reference version (`1.21.51`).
    pub const PRIMARY: Self = Self::V1_21_51;

    /// Returns the Bedrock network protocol version (`766` for both targets).
    #[must_use]
    pub const fn protocol_version(self) -> i32 {
        match self {
            Self::V1_21_51 | Self::V1_21_50 => PROTOCOL_VERSION_766,
        }
    }

    /// Returns the RakNet transport protocol version (`11` for both targets).
    #[must_use]
    pub const fn raknet_version(self) -> u8 {
        match self {
            Self::V1_21_51 | Self::V1_21_50 => RAKNET_PROTOCOL_VERSION_11,
        }
    }

    /// Returns the canonical version string (e.g. `"1.21.51"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V1_21_51 => "1.21.51",
            Self::V1_21_50 => "1.21.50",
        }
    }

    /// Whether `ItemData` is transmitted inside `StartGame` (`true` for protocol `766`;
    /// the migration to standalone `ItemRegistryPacket` occurred in `1.21.60` / `776`).
    #[must_use]
    pub const fn item_data_in_start_game(self) -> bool {
        true
    }

    /// Whether the login flow uses the legacy Mojang P-384 JWT chain (`true` for `766`;
    /// OpenID/PlayFab envelopes arrived in `1.21.90+` / `818+`).
    #[must_use]
    pub const fn uses_legacy_jwt_chain(self) -> bool {
        true
    }
}

impl fmt::Display for TargetVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_targets_share_protocol_766_and_raknet_11() {
        assert_eq!(TargetVersion::V1_21_51.protocol_version(), 766);
        assert_eq!(TargetVersion::V1_21_50.protocol_version(), 766);
        assert_eq!(TargetVersion::V1_21_51.raknet_version(), 11);
        assert_eq!(TargetVersion::V1_21_50.raknet_version(), 11);
        assert!(TargetVersion::V1_21_51.item_data_in_start_game());
        assert!(TargetVersion::V1_21_50.uses_legacy_jwt_chain());
        assert_eq!(TargetVersion::PRIMARY.as_str(), "1.21.51");
        assert_eq!(TargetVersion::V1_21_50.to_string(), "1.21.50");
    }
}
