//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) handshake,
//! login, play-status, and disconnect packet codecs (`VER-001`).

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, CompressionAlgorithm, PacketHeader};

/// `RequestNetworkSettings` packet ID (`0xC1` / `193`).
pub const REQUEST_NETWORK_SETTINGS_ID: u16 = 0xC1;
/// `NetworkSettings` packet ID (`0x8F` / `143`).
pub const NETWORK_SETTINGS_ID: u16 = 0x8F;
/// `Login` packet ID (`0x01` / `1`).
pub const LOGIN_ID: u16 = 0x01;
/// `PlayStatus` packet ID (`0x02` / `2`).
pub const PLAY_STATUS_ID: u16 = 0x02;
/// `ServerToClientHandshake` packet ID (`0x03` / `3`).
pub const SERVER_TO_CLIENT_HANDSHAKE_ID: u16 = 0x03;
/// `ClientToServerHandshake` packet ID (`0x04` / `4`).
pub const CLIENT_TO_SERVER_HANDSHAKE_ID: u16 = 0x04;
/// `Disconnect` packet ID (`0x05` / `5`).
pub const DISCONNECT_ID: u16 = 0x05;

const MAX_JWT_LEN: usize = 512 * 1024;
const MAX_MESSAGE_LEN: usize = 32 * 1024;

fn write_header(packet_id: u16) -> ByteWriter {
    let mut w = ByteWriter::new();
    PacketHeader::simple(packet_id)
        .expect("valid packet id")
        .encode(&mut w);
    w
}

fn read_expected_header<'a>(bytes: &'a [u8], expected: u16) -> Result<ByteReader<'a>> {
    let mut r = ByteReader::new(bytes);
    let hdr = PacketHeader::decode(&mut r)?;
    if hdr.packet_id != expected {
        return Err(ProtocolError::UnexpectedPacketId {
            expected,
            actual: hdr.packet_id,
        });
    }
    Ok(r)
}

/// `RequestNetworkSettings` (`0xC1`, C->S, sent uncompressed without compression byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestNetworkSettings {
    /// Client network protocol version (`766`, encoded `i32 BE`).
    pub client_protocol: i32,
}

impl RequestNetworkSettings {
    /// Encodes this packet including its `VarUInt32` packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(REQUEST_NETWORK_SETTINGS_ID);
        w.write_i32_be(self.client_protocol);
        w.into_bytes()
    }

    /// Decodes this packet from a single batch entry.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, REQUEST_NETWORK_SETTINGS_ID)?;
        let client_protocol = r.read_i32_be()?;
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in RequestNetworkSettings",
            ));
        }
        Ok(Self { client_protocol })
    }
}

/// `NetworkSettings` (`0x8F`, S->C, sent uncompressed without compression byte).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkSettings {
    /// Minimum batch size to compress (`0` disables, `1` compresses all).
    pub compression_threshold: u16,
    /// Compression algorithm (`0` = raw deflate, `1` = snappy, `0xFFFF` = none).
    pub compression_algorithm: u16,
    /// Whether client throttling is enabled.
    pub client_throttle: bool,
    /// Client throttle threshold.
    pub client_throttle_threshold: u8,
    /// Client throttle scalar (`f32 LE`).
    pub client_throttle_scalar: f32,
}

impl NetworkSettings {
    /// Converts the wire `u16` compression algorithm to [`CompressionAlgorithm`].
    pub const fn algorithm(&self) -> Result<CompressionAlgorithm> {
        match self.compression_algorithm {
            0x0000 => Ok(CompressionAlgorithm::Deflate),
            0x0001 => Ok(CompressionAlgorithm::Snappy),
            0xFFFF => Ok(CompressionAlgorithm::None),
            other => Err(ProtocolError::UnsupportedCompression(other)),
        }
    }

    /// Encodes this packet including its `VarUInt32` packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(NETWORK_SETTINGS_ID);
        w.write_u16_le(self.compression_threshold);
        w.write_u16_le(self.compression_algorithm);
        w.write_bool(self.client_throttle);
        w.write_u8(self.client_throttle_threshold);
        w.write_f32_le(self.client_throttle_scalar);
        w.into_bytes()
    }

    /// Decodes this packet from a single batch entry.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, NETWORK_SETTINGS_ID)?;
        let settings = Self {
            compression_threshold: r.read_u16_le()?,
            compression_algorithm: r.read_u16_le()?,
            client_throttle: r.read_bool()?,
            client_throttle_threshold: r.read_u8()?,
            client_throttle_scalar: r.read_f32_le()?,
        };
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in NetworkSettings",
            ));
        }
        Ok(settings)
    }
}

/// `Login` (`0x01`, C->S, protocol `766` legacy JWT chain + clientData JWT).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    /// Client protocol version (`766`, encoded `i32 BE`).
    pub client_protocol: i32,
    /// JSON identity chain string (`{"chain":[...]}`).
    pub chain_json: String,
    /// Compact `clientData` JWT string.
    pub client_data_jwt: String,
}

impl Login {
    /// Encodes this packet including its `VarUInt32` packet header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut inner =
            ByteWriter::with_capacity(8 + self.chain_json.len() + self.client_data_jwt.len());
        inner.write_i32_le(self.chain_json.len() as i32);
        inner.write_bytes(self.chain_json.as_bytes());
        inner.write_i32_le(self.client_data_jwt.len() as i32);
        inner.write_bytes(self.client_data_jwt.as_bytes());

        let mut w = write_header(LOGIN_ID);
        w.write_i32_be(self.client_protocol);
        w.write_var_u32(inner.len() as u32);
        w.write_bytes(inner.as_bytes());
        w.into_bytes()
    }

    /// Decodes this packet from a single batch entry.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, LOGIN_ID)?;
        let client_protocol = r.read_i32_be()?;
        let req_len = r.read_var_u32()? as usize;
        if req_len > MAX_JWT_LEN * 2 + 8 {
            return Err(ProtocolError::InvalidLoginPayload(
                "connection request too large",
            ));
        }
        let req_bytes = r.read_slice(req_len)?;
        let mut ir = ByteReader::new(req_bytes);

        let chain_len = ir.read_i32_le()?;
        if chain_len < 0 || chain_len as usize > MAX_JWT_LEN {
            return Err(ProtocolError::InvalidLoginPayload("invalid chain_len"));
        }
        let chain_bytes = ir.read_slice(chain_len as usize)?;
        let chain_json = std::str::from_utf8(chain_bytes)
            .map_err(|_| ProtocolError::InvalidLoginPayload("chain_json invalid UTF-8"))?
            .to_owned();

        let tok_len = ir.read_i32_le()?;
        if tok_len < 0 || tok_len as usize > MAX_JWT_LEN {
            return Err(ProtocolError::InvalidLoginPayload("invalid raw_token_len"));
        }
        let tok_bytes = ir.read_slice(tok_len as usize)?;
        let client_data_jwt = std::str::from_utf8(tok_bytes)
            .map_err(|_| ProtocolError::InvalidLoginPayload("client_data_jwt invalid UTF-8"))?
            .to_owned();
        if !ir.is_empty() || !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in Login",
            ));
        }
        Ok(Self {
            client_protocol,
            chain_json,
            client_data_jwt,
        })
    }
}

/// Mojang canonical `PlayStatus` (`0x02`) enum values (`VER-001` v766 `enums.html`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum PlayStatus {
    /// `0` — Login accepted.
    LoginSuccess = 0,
    /// `1` — Client protocol outdated.
    LoginFailedClientOld = 1,
    /// `2` — Server protocol outdated.
    LoginFailedServerOld = 2,
    /// `3` — Player ready to spawn into world.
    PlayerSpawn = 3,
    /// `4` — Invalid tenant.
    LoginFailedInvalidTenant = 4,
    /// `5` — Education client connecting to vanilla server.
    LoginFailedEditionMismatchEduToVanilla = 5,
    /// `6` — Vanilla client connecting to Education server.
    LoginFailedEditionMismatchVanillaToEdu = 6,
    /// `7` — Sub-client server full.
    LoginFailedServerFullSubClient = 7,
    /// `8` — Editor client connecting to vanilla server.
    LoginFailedEditorMismatchEditorToVanilla = 8,
    /// `9` — Vanilla client connecting to Editor server.
    LoginFailedEditorMismatchVanillaToEditor = 9,
}

impl PlayStatus {
    /// Encodes `PlayStatus` (`0x02`).
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut w = write_header(PLAY_STATUS_ID);
        w.write_i32_be(self as i32);
        w.into_bytes()
    }

    /// Decodes `PlayStatus` (`0x02`).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, PLAY_STATUS_ID)?;
        let status = match r.read_i32_be()? {
            0 => Self::LoginSuccess,
            1 => Self::LoginFailedClientOld,
            2 => Self::LoginFailedServerOld,
            3 => Self::PlayerSpawn,
            4 => Self::LoginFailedInvalidTenant,
            5 => Self::LoginFailedEditionMismatchEduToVanilla,
            6 => Self::LoginFailedEditionMismatchVanillaToEdu,
            7 => Self::LoginFailedServerFullSubClient,
            8 => Self::LoginFailedEditorMismatchEditorToVanilla,
            9 => Self::LoginFailedEditorMismatchVanillaToEditor,
            other => return Err(ProtocolError::UnknownPlayStatus(other)),
        };
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in PlayStatus",
            ));
        }
        Ok(status)
    }
}

/// `ServerToClientHandshake` (`0x03`, S->C, last plaintext packet before encryption).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerToClientHandshake {
    /// Server-signed ES384 JWT containing `x5u` public key header and `salt` claim.
    pub jwt: String,
}

impl ServerToClientHandshake {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(SERVER_TO_CLIENT_HANDSHAKE_ID);
        w.write_string_var(&self.jwt);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SERVER_TO_CLIENT_HANDSHAKE_ID)?;
        let jwt = r.read_string_var(MAX_JWT_LEN)?.to_owned();
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in ServerToClientHandshake",
            ));
        }
        Ok(Self { jwt })
    }
}

/// `ClientToServerHandshake` (`0x04`, C->S, empty body, first encrypted packet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientToServerHandshake;

impl ClientToServerHandshake {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        write_header(CLIENT_TO_SERVER_HANDSHAKE_ID).into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let r = read_expected_header(bytes, CLIENT_TO_SERVER_HANDSHAKE_ID)?;
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in ClientToServerHandshake",
            ));
        }
        Ok(Self)
    }
}

/// `Disconnect` (`0x05`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disconnect {
    /// Disconnect reason enum (`VarInt32` ZigZag).
    pub reason: i32,
    /// When `true`, `message` and `filtered_message` are omitted on the wire.
    pub hide_disconnection_screen: bool,
    /// Display message (present iff `!hide_disconnection_screen`).
    pub message: String,
    /// Filtered message (present iff `!hide_disconnection_screen`).
    pub filtered_message: String,
}

impl Disconnect {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(DISCONNECT_ID);
        w.write_var_i32(self.reason);
        w.write_bool(self.hide_disconnection_screen);
        if !self.hide_disconnection_screen {
            w.write_string_var(&self.message);
            w.write_string_var(&self.filtered_message);
        }
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, DISCONNECT_ID)?;
        let reason = r.read_var_i32()?;
        let hide_disconnection_screen = r.read_bool()?;
        let (message, filtered_message) = if !hide_disconnection_screen {
            (
                r.read_string_var(MAX_MESSAGE_LEN)?.to_owned(),
                r.read_string_var(MAX_MESSAGE_LEN)?.to_owned(),
            )
        } else {
            (String::new(), String::new())
        };
        if !r.is_empty() {
            return Err(ProtocolError::InvalidLoginPayload(
                "trailing bytes in Disconnect",
            ));
        }
        Ok(Self {
            reason,
            hide_disconnection_screen,
            message,
            filtered_message,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_and_login_packets_roundtrip() {
        let rns = RequestNetworkSettings {
            client_protocol: 766,
        };
        assert_eq!(RequestNetworkSettings::decode(&rns.encode()).unwrap(), rns);

        let ns = NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: 0,
            client_throttle: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        };
        let ns_dec = NetworkSettings::decode(&ns.encode()).unwrap();
        assert_eq!(ns_dec.algorithm().unwrap(), CompressionAlgorithm::Deflate);

        let login = Login {
            client_protocol: 766,
            chain_json: r#"{"chain":["a.b.c"]}"#.into(),
            client_data_jwt: "x.y.z".into(),
        };
        assert_eq!(Login::decode(&login.encode()).unwrap(), login);

        assert_eq!(
            PlayStatus::decode(&PlayStatus::PlayerSpawn.encode()).unwrap(),
            PlayStatus::PlayerSpawn
        );

        let s2c = ServerToClientHandshake {
            jwt: "hdr.body.sig".into(),
        };
        assert_eq!(ServerToClientHandshake::decode(&s2c.encode()).unwrap(), s2c);
        assert_eq!(
            ClientToServerHandshake::decode(&ClientToServerHandshake.encode()).unwrap(),
            ClientToServerHandshake
        );

        let d_shown = Disconnect {
            reason: 1,
            hide_disconnection_screen: false,
            message: "bye".into(),
            filtered_message: "bye".into(),
        };
        assert_eq!(Disconnect::decode(&d_shown.encode()).unwrap(), d_shown);

        let d_hidden = Disconnect {
            reason: 2,
            hide_disconnection_screen: true,
            message: String::new(),
            filtered_message: String::new(),
        };
        assert_eq!(Disconnect::decode(&d_hidden.encode()).unwrap(), d_hidden);
    }

    #[test]
    fn handshake_packets_reject_trailing_bytes() {
        let mut bytes = RequestNetworkSettings {
            client_protocol: 766,
        }
        .encode();
        bytes.push(0);
        assert!(RequestNetworkSettings::decode(&bytes).is_err());

        let mut bytes = NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: 0,
            client_throttle: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        }
        .encode();
        bytes.push(0);
        assert!(NetworkSettings::decode(&bytes).is_err());

        let login = Login {
            client_protocol: 766,
            chain_json: "{}".into(),
            client_data_jwt: "a.b.c".into(),
        };
        let mut bytes = login.encode();
        bytes.push(0);
        assert!(Login::decode(&bytes).is_err());

        let mut inner = ByteWriter::new();
        inner.write_i32_le(2);
        inner.write_bytes(b"{}");
        inner.write_i32_le(5);
        inner.write_bytes(b"a.b.c");
        inner.write_u8(0);
        let mut w = ByteWriter::new();
        PacketHeader::simple(LOGIN_ID).unwrap().encode(&mut w);
        w.write_i32_be(766);
        w.write_var_u32(inner.len() as u32);
        w.write_bytes(inner.as_bytes());
        assert!(Login::decode(w.as_bytes()).is_err());

        let mut bytes = PlayStatus::PlayerSpawn.encode();
        bytes.push(0);
        assert!(PlayStatus::decode(&bytes).is_err());

        let mut bytes = ServerToClientHandshake {
            jwt: "hdr.body.sig".into(),
        }
        .encode();
        bytes.push(0);
        assert!(ServerToClientHandshake::decode(&bytes).is_err());

        let mut bytes = ClientToServerHandshake.encode();
        bytes.push(0);
        assert!(ClientToServerHandshake::decode(&bytes).is_err());

        let mut bytes = Disconnect {
            reason: 1,
            hide_disconnection_screen: true,
            message: String::new(),
            filtered_message: String::new(),
        }
        .encode();
        bytes.push(0);
        assert!(Disconnect::decode(&bytes).is_err());
    }
}
