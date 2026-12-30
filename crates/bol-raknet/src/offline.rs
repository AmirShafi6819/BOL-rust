//! RakNet offline (unframed) handshake packets and tolerant MOTD parsing.

use crate::address::SystemAddress;
use crate::{RakNetError, Result};
use bol_codec::{ByteReader, ByteWriter};

/// Standard 16-byte RakNet offline magic sequence.
pub const RAKNET_MAGIC: [u8; 16] = [
    0x00, 0xFF, 0xFF, 0x00, 0xFE, 0xFE, 0xFE, 0xFE, 0xFD, 0xFD, 0xFD, 0xFD, 0x12, 0x34, 0x56, 0x78,
];

/// Default Bedrock IPv4 UDP port.
pub const DEFAULT_IPV4_PORT: u16 = 19132;

/// Default Bedrock IPv6 UDP port.
pub const DEFAULT_IPV6_PORT: u16 = 19133;

/// Standard descending MTU discovery probe ladder (IPv6 link min is `1280`).
pub const MTU_PROBE_LADDER: [u16; 3] = [1492, 1200, 576];

/// Parsed `;`-delimited Bedrock `UnconnectedPong` MOTD string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMotd {
    /// Edition tag (e.g. `"MCPE"`).
    pub edition: String,
    /// Primary MOTD line.
    pub motd_line1: String,
    /// Bedrock network protocol version (e.g. `766`).
    pub protocol_version: Option<i32>,
    /// Human-readable version string (e.g. `"1.21.51"`).
    pub version_name: String,
    /// Online player count.
    pub player_count: Option<u32>,
    /// Maximum player count.
    pub max_players: Option<u32>,
    /// Server unique identifier string.
    pub server_uid: String,
    /// Secondary MOTD / world name.
    pub motd_line2: String,
    /// Game mode name (e.g. `"Survival"`).
    pub game_mode: String,
    /// Numeric game mode.
    pub game_mode_numeric: Option<u8>,
    /// Advertised IPv4 port.
    pub port_v4: Option<u16>,
    /// Advertised IPv6 port.
    pub port_v6: Option<u16>,
}

impl ServerMotd {
    /// Parses a Bedrock MOTD string tolerantly (handles missing trailing fields).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let parts: Vec<&str> = raw.split(';').collect();
        let field = |idx: usize| parts.get(idx).copied().unwrap_or("").to_owned();
        Self {
            edition: field(0),
            motd_line1: field(1),
            protocol_version: parts.get(2).and_then(|s| s.parse().ok()),
            version_name: field(3),
            player_count: parts.get(4).and_then(|s| s.parse().ok()),
            max_players: parts.get(5).and_then(|s| s.parse().ok()),
            server_uid: field(6),
            motd_line2: field(7),
            game_mode: field(8),
            game_mode_numeric: parts.get(9).and_then(|s| s.parse().ok()),
            port_v4: parts.get(10).and_then(|s| s.parse().ok()),
            port_v6: parts.get(11).and_then(|s| s.parse().ok()),
        }
    }
}

/// Offline unframed RakNet control packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflinePacket {
    /// `0x01` Unconnected Ping (C->S).
    UnconnectedPing {
        /// Client monotonic timestamp (BE).
        client_timestamp: u64,
        /// Client GUID (BE).
        client_guid: u64,
    },
    /// `0x1C` Unconnected Pong (S->C).
    UnconnectedPong {
        /// Echoed client timestamp (BE).
        client_timestamp: u64,
        /// Server GUID (BE).
        server_guid: u64,
        /// Raw UTF-8 MOTD string.
        motd: String,
    },
    /// `0x05` Open Connection Request 1 (C->S, padded to probed MTU).
    OpenConnectionRequest1 {
        /// RakNet protocol version (`11`).
        protocol_version: u8,
        /// Zero-padding byte count.
        padding_len: usize,
    },
    /// `0x06` Open Connection Reply 1 (S->C).
    OpenConnectionReply1 {
        /// Server GUID (BE).
        server_guid: u64,
        /// Security flag; when true the server expects a cookie in `0x07`.
        use_security: bool,
        /// Per-connection RakNet security cookie (present on the wire only when `use_security`).
        cookie: Option<u32>,
        /// Accepted MTU size (BE).
        mtu: u16,
    },
    /// `0x07` Open Connection Request 2 (C->S).
    OpenConnectionRequest2 {
        /// Target server address.
        server_address: SystemAddress,
        /// Negotiated MTU (BE).
        mtu: u16,
        /// Client GUID (BE).
        client_guid: u64,
        /// Echoed RakNet security cookie (present on the wire only when the server enabled security).
        cookie: Option<u32>,
    },
    /// `0x08` Open Connection Reply 2 (S->C).
    OpenConnectionReply2 {
        /// Server GUID (BE).
        server_guid: u64,
        /// Client external address seen by server.
        client_address: SystemAddress,
        /// Final negotiated MTU (BE).
        mtu: u16,
        /// Whether RakNet-level encryption is enabled (`false` for Bedrock).
        encryption_enabled: bool,
    },
    /// `0x19` Incompatible Protocol Version (S->C).
    IncompatibleProtocolVersion {
        /// Server's supported RakNet version.
        server_protocol: u8,
        /// Server GUID (BE).
        server_guid: u64,
    },
}

fn read_magic(r: &mut ByteReader<'_>) -> Result<()> {
    let m = r.read_array::<16>()?;
    if m != RAKNET_MAGIC {
        return Err(RakNetError::InvalidMagic);
    }
    Ok(())
}

impl OfflinePacket {
    /// Encodes an offline packet into wire bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::new();
        match self {
            Self::UnconnectedPing {
                client_timestamp,
                client_guid,
            } => {
                w.write_u8(0x01);
                w.write_u64_be(*client_timestamp);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_u64_be(*client_guid);
            }
            Self::UnconnectedPong {
                client_timestamp,
                server_guid,
                motd,
            } => {
                w.write_u8(0x1C);
                w.write_u64_be(*client_timestamp);
                w.write_u64_be(*server_guid);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_string_u16_be(motd);
            }
            Self::OpenConnectionRequest1 {
                protocol_version,
                padding_len,
            } => {
                w.write_u8(0x05);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_u8(*protocol_version);
                w.write_bytes(&vec![0u8; *padding_len]);
            }
            Self::OpenConnectionReply1 {
                server_guid,
                use_security,
                cookie,
                mtu,
            } => {
                w.write_u8(0x06);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_u64_be(*server_guid);
                w.write_bool(*use_security);
                if *use_security {
                    w.write_u32_be(cookie.unwrap_or(0));
                }
                w.write_u16_be(*mtu);
            }
            Self::OpenConnectionRequest2 {
                server_address,
                mtu,
                client_guid,
                cookie,
            } => {
                w.write_u8(0x07);
                w.write_bytes(&RAKNET_MAGIC);
                if let Some(cookie) = cookie {
                    w.write_u32_be(*cookie);
                    // RakNet security prefix is 5 bytes: uint32 cookie plus a
                    // reserved zero byte (go-raknet `cookieOffset += 5`).
                    w.write_u8(0);
                }
                server_address.encode(&mut w);
                w.write_u16_be(*mtu);
                w.write_u64_be(*client_guid);
            }
            Self::OpenConnectionReply2 {
                server_guid,
                client_address,
                mtu,
                encryption_enabled,
            } => {
                w.write_u8(0x08);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_u64_be(*server_guid);
                client_address.encode(&mut w);
                w.write_u16_be(*mtu);
                w.write_bool(*encryption_enabled);
            }
            Self::IncompatibleProtocolVersion {
                server_protocol,
                server_guid,
            } => {
                w.write_u8(0x19);
                w.write_u8(*server_protocol);
                w.write_bytes(&RAKNET_MAGIC);
                w.write_u64_be(*server_guid);
            }
        }
        w.into_bytes()
    }

    /// Decodes an offline RakNet packet, validating the 16-byte magic sequence.
    ///
    /// `OpenConnectionRequest2` is decoded without a cookie; server-side callers
    /// that issued a security cookie must use [`Self::decode_ocr2`] instead.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_ocr2(bytes, false)
    }

    /// Decodes an offline RakNet packet, interpreting a `0x07` payload as
    /// carrying a security cookie when `server_has_security` is true.
    pub fn decode_ocr2(bytes: &[u8], server_has_security: bool) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let id = r.read_u8()?;
        match id {
            0x01 => {
                let client_timestamp = r.read_u64_be()?;
                read_magic(&mut r)?;
                let client_guid = r.read_u64_be()?;
                Ok(Self::UnconnectedPing {
                    client_timestamp,
                    client_guid,
                })
            }
            0x1C => {
                let client_timestamp = r.read_u64_be()?;
                let server_guid = r.read_u64_be()?;
                read_magic(&mut r)?;
                let motd = r.read_string_u16_be()?.to_owned();
                Ok(Self::UnconnectedPong {
                    client_timestamp,
                    server_guid,
                    motd,
                })
            }
            0x05 => {
                read_magic(&mut r)?;
                let protocol_version = r.read_u8()?;
                let padding_len = r.remaining();
                Ok(Self::OpenConnectionRequest1 {
                    protocol_version,
                    padding_len,
                })
            }
            0x06 => {
                read_magic(&mut r)?;
                let server_guid = r.read_u64_be()?;
                let use_security = r.read_bool()?;
                let cookie = if use_security {
                    Some(r.read_u32_be()?)
                } else {
                    None
                };
                let mtu = r.read_u16_be()?;
                Ok(Self::OpenConnectionReply1 {
                    server_guid,
                    use_security,
                    cookie,
                    mtu,
                })
            }
            0x07 => {
                read_magic(&mut r)?;
                let cookie = if server_has_security {
                    let cookie = r.read_u32_be()?;
                    // Reserved security byte (always 0 in reference clients).
                    let _reserved = r.read_u8()?;
                    Some(cookie)
                } else {
                    None
                };
                let server_address = SystemAddress::decode(&mut r)?;
                let mtu = r.read_u16_be()?;
                let client_guid = r.read_u64_be()?;
                Ok(Self::OpenConnectionRequest2 {
                    server_address,
                    mtu,
                    client_guid,
                    cookie,
                })
            }
            0x08 => {
                read_magic(&mut r)?;
                let server_guid = r.read_u64_be()?;
                let client_address = SystemAddress::decode(&mut r)?;
                let mtu = r.read_u16_be()?;
                let encryption_enabled = r.read_bool()?;
                Ok(Self::OpenConnectionReply2 {
                    server_guid,
                    client_address,
                    mtu,
                    encryption_enabled,
                })
            }
            0x19 => {
                let server_protocol = r.read_u8()?;
                read_magic(&mut r)?;
                let server_guid = r.read_u64_be()?;
                Ok(Self::IncompatibleProtocolVersion {
                    server_protocol,
                    server_guid,
                })
            }
            other => Err(RakNetError::UnknownPacketId(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motd_parses_full_and_truncated_replies() {
        let motd =
            ServerMotd::parse("MCPE;BOL Test;766;1.21.51;3;20;999;World;Survival;1;19132;19133;");
        assert_eq!(motd.edition, "MCPE");
        assert_eq!(motd.protocol_version, Some(766));
        assert_eq!(motd.version_name, "1.21.51");
        assert_eq!(motd.port_v4, Some(19132));
        assert_eq!(motd.port_v6, Some(19133));

        let short = ServerMotd::parse("MCPE;Minimal;766;1.21.50");
        assert_eq!(short.version_name, "1.21.50");
        assert_eq!(short.port_v6, None);
    }

    #[test]
    fn offline_handshake_roundtrip_and_bad_magic() {
        let pkts = vec![
            OfflinePacket::UnconnectedPing {
                client_timestamp: 1234,
                client_guid: 5678,
            },
            OfflinePacket::UnconnectedPong {
                client_timestamp: 1234,
                server_guid: 99,
                motd: "MCPE;Srv;766;1.21.51;0;10;99;Lvl;Survival;1;19132;19133;".into(),
            },
            OfflinePacket::OpenConnectionRequest1 {
                protocol_version: 11,
                padding_len: 100,
            },
            OfflinePacket::OpenConnectionReply1 {
                server_guid: 99,
                use_security: false,
                cookie: None,
                mtu: 1400,
            },
            OfflinePacket::OpenConnectionRequest2 {
                server_address: SystemAddress("127.0.0.1:19132".parse().unwrap()),
                mtu: 1400,
                client_guid: 5678,
                cookie: None,
            },
            OfflinePacket::OpenConnectionReply2 {
                server_guid: 99,
                client_address: SystemAddress("[::1]:54321".parse().unwrap()),
                mtu: 1400,
                encryption_enabled: false,
            },
            OfflinePacket::IncompatibleProtocolVersion {
                server_protocol: 11,
                server_guid: 99,
            },
        ];
        for p in pkts {
            let bytes = p.encode();
            assert_eq!(OfflinePacket::decode(&bytes).unwrap(), p);
        }

        let mut bad = OfflinePacket::OpenConnectionRequest1 {
            protocol_version: 11,
            padding_len: 8,
        }
        .encode();
        bad[3] ^= 0xFF;
        assert_eq!(OfflinePacket::decode(&bad), Err(RakNetError::InvalidMagic));
    }

    #[test]
    fn secure_reply1_and_ocr2_roundtrip_with_cookie() {
        // Real server reply shape: magic + guid + use_security(+bool) + cookie + mtu.
        let mut reply = vec![0x06];
        reply.extend_from_slice(&RAKNET_MAGIC);
        reply.extend_from_slice(&99u64.to_be_bytes());
        reply.push(1);
        reply.extend_from_slice(&0x8EAD_DE1Au32.to_be_bytes());
        reply.extend_from_slice(&1228u16.to_be_bytes());
        assert_eq!(reply.len(), 32);
        let decoded = OfflinePacket::decode(&reply).unwrap();
        assert_eq!(
            decoded,
            OfflinePacket::OpenConnectionReply1 {
                server_guid: 99,
                use_security: true,
                cookie: Some(0x8EAD_DE1A),
                mtu: 1228,
            }
        );

        let ocr2 = OfflinePacket::OpenConnectionRequest2 {
            server_address: SystemAddress("127.0.0.1:19132".parse().unwrap()),
            mtu: 1228,
            client_guid: 5678,
            cookie: Some(0x8EAD_DE1A),
        };
        let bytes = ocr2.encode();
        // id(1) + magic(16) + cookie(4) + reserved(1) + addr(1+4+2) + mtu(2) + guid(8)
        assert_eq!(bytes.len(), 39);
        assert_eq!(bytes[17..21], 0x8EAD_DE1Au32.to_be_bytes());
        assert_eq!(bytes[21], 0);
        assert_eq!(OfflinePacket::decode_ocr2(&bytes, true).unwrap(), ocr2);
    }
}
