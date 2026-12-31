//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`)
//! `CommandRequest` (`0x4D`) and `CommandOutput` (`0x4F`) codecs.
//!
//! Layouts are pinned against `Sandertv/gophertunnel@e181313e71`
//! (`minecraft/protocol/command.go`, `protocol/packet/command_request.go`,
//! `protocol/packet/command_output.go`, and `protocol/reader.go` UUID byte
//! order).

use crate::post_login::{read_mc_uuid, write_mc_uuid};
use crate::world_events::{ensure_eof, read_expected_header, write_header};
use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter};

/// `CommandRequest` packet ID (`0x4D` / `77`, C->S).
pub const COMMAND_REQUEST_ID: u16 = 0x4D;
/// `CommandOutput` packet ID (`0x4F` / `79`, S->C).
pub const COMMAND_OUTPUT_ID: u16 = 0x4F;

/// Maximum command line / field byte length.
pub const MAX_COMMAND_STRING_BYTES: usize = 32 * 1024;
/// Maximum output messages in one `CommandOutput`.
pub const MAX_COMMAND_OUTPUT_MESSAGES: usize = 256;
/// Maximum parameters per output message.
pub const MAX_COMMAND_OUTPUT_PARAMETERS: usize = 64;

/// `CommandOrigin` origin type constants (`uint32`).
pub mod command_origin {
    /// Player chat/command bar (`0`).
    pub const PLAYER: u32 = 0;
    /// Command block (`1`).
    pub const BLOCK: u32 = 1;
    /// Minecart command block (`2`).
    pub const MINECART_BLOCK: u32 = 2;
    /// Server dev console (`3`).
    pub const DEV_CONSOLE: u32 = 3;
    /// Test origin (`4`).
    pub const TEST: u32 = 4;
    /// Automation player (`5`).
    pub const AUTOMATION_PLAYER: u32 = 5;
    /// Client automation (`6`).
    pub const CLIENT_AUTOMATION: u32 = 6;
    /// Dedicated server (`7`).
    pub const DEDICATED_SERVER: u32 = 7;
    /// Entity origin (`8`).
    pub const ENTITY: u32 = 8;
    /// Virtual origin (`9`).
    pub const VIRTUAL: u32 = 9;
    /// Game argument (`10`).
    pub const GAME_ARGUMENT: u32 = 10;
    /// Entity server (`11`).
    pub const ENTITY_SERVER: u32 = 11;
    /// Precompiled command (`12`).
    pub const PRECOMPILED: u32 = 12;
    /// Game director entity server (`13`).
    pub const GAME_DIRECTOR_ENTITY_SERVER: u32 = 13;
    /// Script origin (`14`).
    pub const SCRIPT: u32 = 14;
    /// Command executor (`15`).
    pub const EXECUTOR: u32 = 15;
}

/// `CommandOutput` output type constants.
pub mod command_output_type {
    /// No output (`0`).
    pub const NONE: u8 = 0;
    /// Last output only (`1`).
    pub const LAST_OUTPUT: u8 = 1;
    /// Silent (`2`).
    pub const SILENT: u8 = 2;
    /// All output (`3`).
    pub const ALL_OUTPUT: u8 = 3;
    /// Data set output (`4`).
    pub const DATA_SET: u8 = 4;
}

fn write_bounded_string(w: &mut ByteWriter, s: &str, what: &'static str) -> Result<()> {
    if s.len() > MAX_COMMAND_STRING_BYTES {
        return Err(ProtocolError::InvalidPacketPayload(what));
    }
    let len = u32::try_from(s.len())
        .map_err(|_| ProtocolError::InvalidPacketPayload("command string length overflow"))?;
    w.write_var_u32(len);
    w.write_bytes(s.as_bytes());
    Ok(())
}

fn read_bounded_string(r: &mut ByteReader<'_>, what: &'static str) -> Result<String> {
    let len = r.read_var_u32()? as usize;
    if len > MAX_COMMAND_STRING_BYTES {
        return Err(ProtocolError::InvalidPacketPayload(what));
    }
    let bytes = r.read_slice(len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ProtocolError::InvalidPacketPayload("command string is not valid UTF-8"))
}

fn read_count(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<usize> {
    let raw = r.read_var_u32()? as usize;
    if raw > max {
        return Err(ProtocolError::InvalidPacketPayload(what));
    }
    Ok(raw)
}

/// `CommandOrigin` block shared by `CommandRequest` and `CommandOutput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOrigin {
    /// Origin type (see [`command_origin`]).
    pub origin: u32,
    /// Origin UUID in RFC 4122 byte order.
    pub uuid: [u8; 16],
    /// Request ID string.
    pub request_id: String,
    /// Player unique ID (wire-present only for [`command_origin::DEV_CONSOLE`]
    /// and [`command_origin::TEST`]).
    pub player_unique_id: i64,
}

impl CommandOrigin {
    /// Encodes this origin block.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_var_u32(self.origin);
        write_mc_uuid(w, self.uuid);
        write_bounded_string(w, &self.request_id, "command request id too long")?;
        if self.origin == command_origin::DEV_CONSOLE || self.origin == command_origin::TEST {
            w.write_var_i64(self.player_unique_id);
        }
        Ok(())
    }

    /// Decodes an origin block.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let origin = r.read_var_u32()?;
        let uuid = read_mc_uuid(r)?;
        let request_id = read_bounded_string(r, "invalid command request id")?;
        let player_unique_id =
            if origin == command_origin::DEV_CONSOLE || origin == command_origin::TEST {
                r.read_var_i64()?
            } else {
                0
            };
        Ok(Self {
            origin,
            uuid,
            request_id,
            player_unique_id,
        })
    }
}

/// `CommandRequest` (`0x4D`, C->S, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    /// Raw command line without the leading slash.
    pub command_line: String,
    /// Command origin.
    pub origin: CommandOrigin,
    /// Internal request flag.
    pub internal: bool,
    /// Command version (`VarInt32`).
    pub version: i32,
}

impl CommandRequest {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = write_header(COMMAND_REQUEST_ID);
        write_bounded_string(&mut w, &self.command_line, "command line too long")?;
        self.origin.encode(&mut w)?;
        w.write_bool(self.internal);
        w.write_var_i32(self.version);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, COMMAND_REQUEST_ID)?;
        let command_line = read_bounded_string(&mut r, "invalid command line")?;
        let origin = CommandOrigin::decode(&mut r)?;
        let internal = r.read_bool()?;
        let version = r.read_var_i32()?;
        ensure_eof(&r)?;
        Ok(Self {
            command_line,
            origin,
            internal,
            version,
        })
    }
}

/// One message in a `CommandOutput` packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutputMessage {
    /// Whether the command succeeded.
    pub success: bool,
    /// Message text or translation key.
    pub message: String,
    /// Translation parameters.
    pub parameters: Vec<String>,
}

/// `CommandOutput` (`0x4F`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// Command origin echoed from the request.
    pub origin: CommandOrigin,
    /// Output type (see [`command_output_type`]).
    pub output_type: u8,
    /// Successful execution count.
    pub success_count: u32,
    /// Output messages.
    pub output_messages: Vec<CommandOutputMessage>,
    /// Data set string (present only when `output_type == DATA_SET`).
    pub data_set: String,
}

impl CommandOutput {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.output_messages.len() > MAX_COMMAND_OUTPUT_MESSAGES {
            return Err(ProtocolError::InvalidPacketPayload(
                "too many command output messages",
            ));
        }
        let mut w = write_header(COMMAND_OUTPUT_ID);
        self.origin.encode(&mut w)?;
        w.write_u8(self.output_type);
        w.write_var_u32(self.success_count);
        w.write_var_u32(self.output_messages.len() as u32);
        for message in &self.output_messages {
            if message.parameters.len() > MAX_COMMAND_OUTPUT_PARAMETERS {
                return Err(ProtocolError::InvalidPacketPayload(
                    "too many command output parameters",
                ));
            }
            w.write_bool(message.success);
            write_bounded_string(&mut w, &message.message, "command message too long")?;
            w.write_var_u32(message.parameters.len() as u32);
            for parameter in &message.parameters {
                write_bounded_string(&mut w, parameter, "command parameter too long")?;
            }
        }
        if self.output_type == command_output_type::DATA_SET {
            write_bounded_string(&mut w, &self.data_set, "command data set too long")?;
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, COMMAND_OUTPUT_ID)?;
        let origin = CommandOrigin::decode(&mut r)?;
        let output_type = r.read_u8()?;
        let success_count = r.read_var_u32()?;
        let count = read_count(
            &mut r,
            MAX_COMMAND_OUTPUT_MESSAGES,
            "too many command output messages",
        )?;
        let mut output_messages = Vec::with_capacity(count);
        for _ in 0..count {
            let success = r.read_bool()?;
            let message = read_bounded_string(&mut r, "invalid command message")?;
            let parameter_count = read_count(
                &mut r,
                MAX_COMMAND_OUTPUT_PARAMETERS,
                "too many command output parameters",
            )?;
            let mut parameters = Vec::with_capacity(parameter_count);
            for _ in 0..parameter_count {
                parameters.push(read_bounded_string(&mut r, "invalid command parameter")?);
            }
            output_messages.push(CommandOutputMessage {
                success,
                message,
                parameters,
            });
        }
        let data_set = if output_type == command_output_type::DATA_SET {
            read_bounded_string(&mut r, "invalid command data set")?
        } else {
            String::new()
        };
        ensure_eof(&r)?;
        Ok(Self {
            origin,
            output_type,
            success_count,
            output_messages,
            data_set,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player_origin() -> CommandOrigin {
        CommandOrigin {
            origin: command_origin::PLAYER,
            uuid: [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD,
                0xEE, 0xFF,
            ],
            request_id: "req-1".to_owned(),
            player_unique_id: 0,
        }
    }

    #[test]
    fn command_request_wire_layout_and_roundtrip() {
        let request = CommandRequest {
            command_line: "tp 1 2 3".to_owned(),
            origin: player_origin(),
            internal: false,
            version: 1,
        };
        let bytes = request.encode().unwrap();
        let mut expected = vec![0x4D];
        expected.push(8); // command line length
        expected.extend_from_slice(b"tp 1 2 3");
        expected.push(0); // origin player
        // UUID wire order swaps both 8-byte halves.
        expected.extend_from_slice(&[
            0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00, 0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA,
            0x99, 0x88,
        ]);
        expected.push(5); // "req-1"
        expected.extend_from_slice(b"req-1");
        expected.extend_from_slice(&[0x00, 0x02]); // internal false, VarInt32(1) = 0x02
        assert_eq!(bytes, expected);
        assert_eq!(CommandRequest::decode(&bytes).unwrap(), request);
    }

    #[test]
    fn command_output_roundtrip_with_and_without_data_set() {
        let output = CommandOutput {
            origin: CommandOrigin {
                origin: command_origin::DEV_CONSOLE,
                uuid: [7; 16],
                request_id: "dev".to_owned(),
                player_unique_id: -99,
            },
            output_type: command_output_type::ALL_OUTPUT,
            success_count: 1,
            output_messages: vec![CommandOutputMessage {
                success: true,
                message: "commands.tp.success".to_owned(),
                parameters: vec!["1".to_owned(), "2".to_owned()],
            }],
            data_set: String::new(),
        };
        let bytes = output.encode().unwrap();
        assert_eq!(bytes[0], 0x4F);
        assert_eq!(CommandOutput::decode(&bytes).unwrap(), output);

        let data_output = CommandOutput {
            origin: player_origin(),
            output_type: command_output_type::DATA_SET,
            success_count: 4,
            output_messages: Vec::new(),
            data_set: "value".to_owned(),
        };
        let bytes = data_output.encode().unwrap();
        assert_eq!(CommandOutput::decode(&bytes).unwrap(), data_output);
    }

    #[test]
    fn malformed_command_packets_are_rejected() {
        assert!(CommandRequest::decode(&[0x4F]).is_err());
        assert!(CommandOutput::decode(&[0x4D]).is_err());
        // Trailing byte.
        let request = CommandRequest {
            command_line: "say hi".to_owned(),
            origin: player_origin(),
            internal: true,
            version: 0,
        };
        let mut bytes = request.encode().unwrap();
        bytes.push(0);
        assert!(CommandRequest::decode(&bytes).is_err());
        // Oversized output message count.
        let mut w = write_header(COMMAND_OUTPUT_ID);
        player_origin().encode(&mut w).unwrap();
        w.write_u8(command_output_type::ALL_OUTPUT);
        w.write_var_u32(0);
        w.write_var_u32((MAX_COMMAND_OUTPUT_MESSAGES + 1) as u32);
        assert!(CommandOutput::decode(&w.into_bytes()).is_err());
    }
}
