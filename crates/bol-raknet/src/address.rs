//! RakNet `SystemAddress` codec handling Bedrock's IPv4 bitwise-inversion and
//! IPv6 Windows `AF_INET6` (`23 LE`) wire quirks.

use crate::{RakNetError, Result};
use bol_codec::{ByteReader, ByteWriter};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

/// RakNet Windows `AF_INET6` family value (`23`, encoded little-endian).
pub const RAKNET_AF_INET6_WINDOWS: u16 = 23;

/// Linux `AF_INET6` family value accepted tolerantly during decode.
pub const RAKNET_AF_INET6_LINUX: u16 = 10;

/// RakNet encoded network endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SystemAddress(pub SocketAddr);

impl SystemAddress {
    /// Encodes a `SystemAddress` using Bedrock-compatible wire conventions.
    pub fn encode(&self, w: &mut ByteWriter) {
        match self.0 {
            SocketAddr::V4(v4) => {
                w.write_u8(4);
                for octet in v4.ip().octets() {
                    w.write_u8(!octet);
                }
                w.write_u16_be(v4.port());
            }
            SocketAddr::V6(v6) => {
                w.write_u8(6);
                w.write_u16_le(RAKNET_AF_INET6_WINDOWS);
                w.write_u16_be(v6.port());
                w.write_u32_be(v6.flowinfo());
                w.write_bytes(&v6.ip().octets());
                w.write_u32_be(v6.scope_id());
            }
        }
    }

    /// Decodes a `SystemAddress` from `r`.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let version = r.read_u8()?;
        match version {
            4 => {
                let raw = r.read_array::<4>()?;
                let ip = Ipv4Addr::new(!raw[0], !raw[1], !raw[2], !raw[3]);
                let port = r.read_u16_be()?;
                Ok(Self(SocketAddr::V4(SocketAddrV4::new(ip, port))))
            }
            6 => {
                let family = r.read_u16_le()?;
                if family != RAKNET_AF_INET6_WINDOWS && family != RAKNET_AF_INET6_LINUX {
                    return Err(RakNetError::InvalidAddressVersion(version));
                }
                let port = r.read_u16_be()?;
                let flowinfo = r.read_u32_be()?;
                let octets = r.read_array::<16>()?;
                let scope_id = r.read_u32_be()?;
                Ok(Self(SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::from(octets),
                    port,
                    flowinfo,
                    scope_id,
                ))))
            }
            other => Err(RakNetError::InvalidAddressVersion(other)),
        }
    }
}

/// Decodes a connected-control packet's internal address list, tolerating both
/// standard RakNet (`10` slots) and Bedrock/PocketMine (`20` slots).
pub fn decode_internal_addresses(r: &mut ByteReader<'_>) -> Result<Vec<SystemAddress>> {
    let mut out = Vec::with_capacity(20);
    // The trailing two timestamps occupy exactly 16 bytes.
    while r.remaining() > 16 {
        out.push(SystemAddress::decode(r)?);
        if out.len() > 20 {
            return Err(RakNetError::InvalidInternalAddressCount);
        }
    }
    if r.remaining() != 16 || (out.len() != 10 && out.len() != 20) {
        return Err(RakNetError::InvalidInternalAddressCount);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_and_ipv6_system_address_roundtrip() {
        let v4 = SystemAddress("127.0.0.1:19132".parse().unwrap());
        let v6 = SystemAddress("[::1]:19133".parse().unwrap());
        let mut w = ByteWriter::new();
        v4.encode(&mut w);
        v6.encode(&mut w);
        // Verify IPv4 inversion on wire: !127 == 128.
        assert_eq!(w.as_bytes()[0], 4);
        assert_eq!(w.as_bytes()[1], !127);

        let mut r = ByteReader::new(w.as_bytes());
        assert_eq!(SystemAddress::decode(&mut r).unwrap(), v4);
        assert_eq!(SystemAddress::decode(&mut r).unwrap(), v6);
        assert!(r.is_empty());
    }

    #[test]
    fn internal_addresses_support_both_10_and_20_slots() {
        for count in [10usize, 20usize] {
            let mut w = ByteWriter::new();
            for _ in 0..count {
                SystemAddress("255.255.255.255:0".parse().unwrap()).encode(&mut w);
            }
            w.write_u64_be(111);
            w.write_u64_be(222);
            let mut r = ByteReader::new(w.as_bytes());
            let addrs = decode_internal_addresses(&mut r).unwrap();
            assert_eq!(addrs.len(), count);
            assert_eq!(r.read_u64_be().unwrap(), 111);
            assert_eq!(r.read_u64_be().unwrap(), 222);
        }
    }
}
