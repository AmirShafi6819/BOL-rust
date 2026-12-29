//! Thin synchronous dual-stack IPv4/IPv6 UDP helper for DNS resolution,
//! LAN/server MOTD ping (`0x01`/`0x1C`), and driving [`ClientSession`].

use crate::offline::{OfflinePacket, ServerMotd};
use crate::{RakNetError, Result};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Resolves a `host:port` string supporting IPv4, IPv6, and DNS hostnames.
pub fn resolve_server(addr: &str) -> std::io::Result<Vec<SocketAddr>> {
    Ok(addr.to_socket_addrs()?.collect())
}

/// Binds an ephemeral local UDP socket matching the address family of `target`.
pub fn bind_for_target(target: SocketAddr) -> std::io::Result<UdpSocket> {
    let bind_addr: SocketAddr = if target.is_ipv6() {
        "[::]:0".parse().expect("valid IPv6 bind")
    } else {
        "0.0.0.0:0".parse().expect("valid IPv4 bind")
    };
    UdpSocket::bind(bind_addr)
}

/// Sends a RakNet `UnconnectedPing` (`0x01`) and returns the parsed server MOTD on reply.
pub fn ping_server(
    target: SocketAddr,
    client_guid: u64,
    timeout: Duration,
) -> std::io::Result<Result<ServerMotd>> {
    let socket = bind_for_target(target)?;
    socket.set_read_timeout(Some(timeout))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let ping = OfflinePacket::UnconnectedPing {
        client_timestamp: ts,
        client_guid,
    }
    .encode();
    socket.send_to(&ping, target)?;
    let mut buf = [0u8; 2048];
    let (n, src) = socket.recv_from(&mut buf)?;
    if src != target {
        return Ok(Err(RakNetError::UnknownPacketId(buf[0])));
    }
    Ok(match OfflinePacket::decode(&buf[..n]) {
        Ok(OfflinePacket::UnconnectedPong { motd, .. }) => Ok(ServerMotd::parse(&motd)),
        Ok(_) => Err(RakNetError::UnknownPacketId(buf[0])),
        Err(e) => Err(e),
    })
}
