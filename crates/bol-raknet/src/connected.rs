//! Connected RakNet control packets verified against `sandertv/go-raknet`
//! (`0aa71904`) and `CloudburstMC/Network` (`025864f3`) (`VER-002`).

use crate::address::{SystemAddress, decode_internal_addresses};
use crate::{RakNetError, Result};
use bol_codec::{ByteReader, ByteWriter};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

/// Default send datagram header (`FLAG_VALID | FLAG_NEEDS_B_AND_AS` = `0x84`).
pub const DATAGRAM_HEADER_SEND: u8 = 0x84;

/// Default number of internal address slots emitted in `0x10`/`0x13` (accepted: `10` or `20`).
pub const DEFAULT_INTERNAL_ADDRESS_COUNT: usize = 20;

/// Returns a placeholder unspecified IPv4 `SystemAddress` (`255.255.255.255:0` on wire -> `0.0.0.0:0`).
#[must_use]
pub const fn unspecified_v4() -> SystemAddress {
    SystemAddress(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
}

/// Connected RakNet control packets transported inside `FrameSet` frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectedPacket {
    /// `0x00` Connected Ping (9 bytes fixed).
    ConnectedPing {
        /// Monotonic sender timestamp in ms (BE).
        ping_time: i64,
    },
    /// `0x03` Connected Pong (17 bytes fixed).
    ConnectedPong {
        /// Echoed ping timestamp in ms (BE).
        ping_time: i64,
        /// Responder timestamp in ms (BE).
        pong_time: i64,
    },
    /// `0x09` Connection Request (18 bytes fixed, C->S).
    ConnectionRequest {
        /// Client GUID (BE).
        client_guid: i64,
        /// Request timestamp in ms (BE).
        request_time: i64,
        /// Security flag (`false` for Bedrock).
        use_security: bool,
    },
    /// `0x10` Connection Request Accepted (S->C).
    ConnectionRequestAccepted {
        /// Client address observed by server.
        client_address: SystemAddress,
        /// System index (server writes `0`, clients ignore on decode).
        system_index: u16,
        /// Internal address slots (`10` or `20`).
        internal_addresses: Vec<SystemAddress>,
        /// Echoed `ConnectionRequest.request_time`.
        ping_time: i64,
        /// Server current timestamp in ms.
        pong_time: i64,
    },
    /// `0x13` New Incoming Connection (C->S).
    NewIncomingConnection {
        /// Remote server socket address.
        server_address: SystemAddress,
        /// Internal address slots (`10` or `20`).
        internal_addresses: Vec<SystemAddress>,
        /// Echoed `ConnectionRequestAccepted.pong_time`.
        ping_time: i64,
        /// Client current timestamp in ms.
        pong_time: i64,
    },
    /// `0x15` Disconnection Notification (1 byte fixed).
    DisconnectionNotification,
}

impl ConnectedPacket {
    /// Encodes a connected control packet into wire bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::new();
        match self {
            Self::ConnectedPing { ping_time } => {
                w.write_u8(0x00);
                w.write_u64_be(*ping_time as u64);
            }
            Self::ConnectedPong {
                ping_time,
                pong_time,
            } => {
                w.write_u8(0x03);
                w.write_u64_be(*ping_time as u64);
                w.write_u64_be(*pong_time as u64);
            }
            Self::ConnectionRequest {
                client_guid,
                request_time,
                use_security,
            } => {
                w.write_u8(0x09);
                w.write_u64_be(*client_guid as u64);
                w.write_u64_be(*request_time as u64);
                w.write_bool(*use_security);
            }
            Self::ConnectionRequestAccepted {
                client_address,
                system_index,
                internal_addresses,
                ping_time,
                pong_time,
            } => {
                w.write_u8(0x10);
                client_address.encode(&mut w);
                w.write_u16_be(*system_index);
                for addr in internal_addresses {
                    addr.encode(&mut w);
                }
                w.write_u64_be(*ping_time as u64);
                w.write_u64_be(*pong_time as u64);
            }
            Self::NewIncomingConnection {
                server_address,
                internal_addresses,
                ping_time,
                pong_time,
            } => {
                w.write_u8(0x13);
                server_address.encode(&mut w);
                for addr in internal_addresses {
                    addr.encode(&mut w);
                }
                w.write_u64_be(*ping_time as u64);
                w.write_u64_be(*pong_time as u64);
            }
            Self::DisconnectionNotification => {
                w.write_u8(0x15);
            }
        }
        w.into_bytes()
    }

    /// Decodes a connected control packet from frame payload bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = ByteReader::new(bytes);
        let id = r.read_u8()?;
        match id {
            0x00 => Ok(Self::ConnectedPing {
                ping_time: r.read_u64_be()? as i64,
            }),
            0x03 => Ok(Self::ConnectedPong {
                ping_time: r.read_u64_be()? as i64,
                pong_time: r.read_u64_be()? as i64,
            }),
            0x09 => Ok(Self::ConnectionRequest {
                client_guid: r.read_u64_be()? as i64,
                request_time: r.read_u64_be()? as i64,
                use_security: r.read_bool()?,
            }),
            0x10 => {
                let client_address = SystemAddress::decode(&mut r)?;
                let system_index = r.read_u16_be()?;
                let internal_addresses = decode_internal_addresses(&mut r)?;
                let ping_time = r.read_u64_be()? as i64;
                let pong_time = r.read_u64_be()? as i64;
                Ok(Self::ConnectionRequestAccepted {
                    client_address,
                    system_index,
                    internal_addresses,
                    ping_time,
                    pong_time,
                })
            }
            0x13 => {
                let server_address = SystemAddress::decode(&mut r)?;
                let internal_addresses = decode_internal_addresses(&mut r)?;
                let ping_time = r.read_u64_be()? as i64;
                let pong_time = r.read_u64_be()? as i64;
                Ok(Self::NewIncomingConnection {
                    server_address,
                    internal_addresses,
                    ping_time,
                    pong_time,
                })
            }
            0x15 => Ok(Self::DisconnectionNotification),
            other => Err(RakNetError::UnknownPacketId(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_control_packets_roundtrip() {
        let addrs10 = vec![unspecified_v4(); 10];
        let addrs20 = vec![unspecified_v4(); 20];
        let pkts = vec![
            ConnectedPacket::ConnectedPing { ping_time: 1000 },
            ConnectedPacket::ConnectedPong {
                ping_time: 1000,
                pong_time: 1012,
            },
            ConnectedPacket::ConnectionRequest {
                client_guid: -42,
                request_time: 500,
                use_security: false,
            },
            ConnectedPacket::ConnectionRequestAccepted {
                client_address: SystemAddress("127.0.0.1:50000".parse().unwrap()),
                system_index: 0,
                internal_addresses: addrs10,
                ping_time: 500,
                pong_time: 510,
            },
            ConnectedPacket::NewIncomingConnection {
                server_address: SystemAddress("127.0.0.1:19132".parse().unwrap()),
                internal_addresses: addrs20,
                ping_time: 510,
                pong_time: 515,
            },
            ConnectedPacket::DisconnectionNotification,
        ];
        assert_eq!(pkts[0].encode().len(), 9);
        assert_eq!(pkts[1].encode().len(), 17);
        assert_eq!(pkts[2].encode().len(), 18);
        assert_eq!(pkts[5].encode().len(), 1);
        for p in pkts {
            let bytes = p.encode();
            assert_eq!(ConnectedPacket::decode(&bytes).unwrap(), p);
        }
    }
}
