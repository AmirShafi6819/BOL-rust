//! Sans-I/O RakNet v11 client session state machine handling:
//! - Offline MTU discovery & handshake (`0x05..0x08`)
//! - Connected handshake (`0x09`, `0x10`, `0x13`)
//! - Reliable/ordered framing, fragmentation, bounded ACK/NACK & retransmission
//! - Clamped RTT estimation, unreliable `ConnectedPing`/`Pong`, and lifecycle timeouts
//!
//! Timing constants follow `VER-002` (`sandertv/go-raknet` & `CloudburstMC/Network`).
//! Hardened per `REV-002` (bounded buffers, NACK cooldown, state guards, MTU-chunked ACKs).

use crate::ack::{AckPacket, DEFAULT_MAX_ACK_EXPANDED, SeqRange};
use crate::address::SystemAddress;
use crate::connected::{
    ConnectedPacket, DATAGRAM_HEADER_SEND, DEFAULT_INTERNAL_ADDRESS_COUNT, unspecified_v4,
};
use crate::frame::{
    Frame, FrameSet, MAX_ORDER_CHANNELS, Reliability, SplitInfo, U24_MASK, seq_diff_u24,
};
use crate::offline::OfflinePacket;
use crate::split::{SplitLimits, SplitReassembler};
use crate::{RakNetError, Result};
use bol_codec::ByteWriter;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;

/// Safe default Bedrock MTU probe ladder (IPv4 & IPv6 tunnel-safe ceiling `1400`).
pub const SAFE_MTU_LADDER: [u16; 3] = [1400, 1200, 576];

const MAX_IN_FLIGHT_RELIABLE: usize = 512;
const MAX_PENDING_ACKS: usize = 4096;
const MAX_RECV_ORDER_BYTES: usize = 4 * 1024 * 1024;
const MAX_HANDSHAKE_MS: u64 = 10_000;
const MAX_RTT_MS: u64 = 10_000;
/// Floor for the retransmission timeout, so a sub-millisecond LAN round trip
/// cannot cause every unacknowledged datagram to be resent on the next tick.
const MIN_RTO_MS: u64 = 100;
/// Caps exponential retransmission backoff at `2^4` times the base timeout.
const MAX_BACKOFF_SHIFT: u32 = 4;
/// Bound on out-of-order reliable indices remembered for duplicate detection.
const MAX_TRACKED_RELIABLE: usize = 4096;

/// Computes the exact `OpenConnectionRequest1` (`0x05`) zero-padding byte count.
///
/// Header is `18 B` (`1 + 16 + 1`). IPv4 overhead is `28 B` (`20 + 8`);
/// IPv6 overhead is `48 B` (`40 + 8`).
#[must_use]
pub const fn open_conn_req1_padding(mtu: u16, is_ipv6: bool) -> usize {
    let overhead = if is_ipv6 { 48 } else { 28 };
    (mtu as usize).saturating_sub(overhead + 18)
}

/// High-level client session lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Awaiting `OpenConnectionReply1` (`0x06`).
    OpenConn1,
    /// Awaiting `OpenConnectionReply2` (`0x08`).
    OpenConn2,
    /// Awaiting `ConnectionRequestAccepted` (`0x10`).
    Connecting,
    /// Ready to exchange Bedrock game payloads (`0xFE`).
    Connected,
    /// Disconnected cleanly or due to timeout/protocol error.
    Disconnected,
}

/// Events emitted by [`ClientSession`] to the I/O driver / upper protocol layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Send a raw UDP datagram to the peer.
    SendDatagram(Vec<u8>),
    /// Connected handshake completed; upper layer may send `RequestNetworkSettings`.
    Connected {
        /// Negotiated MTU in bytes.
        mtu: u16,
    },
    /// Delivered reassembled Bedrock game payload (starts with `0xFE`).
    GamePayload(Vec<u8>),
    /// Session closed with reason.
    Disconnected(&'static str),
}

#[derive(Debug)]
struct SentDatagram {
    frames: Vec<Frame>,
    sent_ms: u64,
    /// Number of times these frames have already been retransmitted.
    attempts: u32,
}

/// Sans-I/O RakNet v11 client session.
#[derive(Debug)]
pub struct ClientSession {
    server_addr: SocketAddr,
    client_guid: i64,
    state: SessionState,
    mtu_index: usize,
    mtu_attempts: u8,
    negotiated_mtu: u16,
    security_cookie: Option<u32>,
    next_send_seq: u32,
    next_reliable_idx: u32,
    next_order_idx: [u32; 32],
    recv_next_order_idx: [u32; 32],
    recv_order_buf: [BTreeMap<u32, Vec<u8>>; 32],
    recv_order_bytes: usize,
    next_split_id: u16,
    pending_acks: Vec<u32>,
    sent_reliable: HashMap<u32, SentDatagram>,
    reassembler: SplitReassembler,
    /// Lowest reliable index not yet received.
    recv_reliable_base: u32,
    /// Reliable indices received ahead of `recv_reliable_base`.
    recv_reliable_ahead: BTreeSet<u32>,
    last_recv_ms: u64,
    handshake_start_ms: u64,
    last_handshake_ms: u64,
    last_ping_ms: u64,
    last_resend_check_ms: u64,
    rtt_ms: u64,
}

impl ClientSession {
    /// Creates a new Sans-I/O client session targeting `server_addr`.
    #[must_use]
    pub fn new(server_addr: SocketAddr, client_guid: i64, now_ms: u64) -> Self {
        Self {
            server_addr,
            client_guid,
            state: SessionState::OpenConn1,
            mtu_index: 0,
            mtu_attempts: 0,
            negotiated_mtu: SAFE_MTU_LADDER[0],
            security_cookie: None,
            next_send_seq: 0,
            next_reliable_idx: 0,
            next_order_idx: [0; 32],
            recv_next_order_idx: [0; 32],
            recv_order_buf: std::array::from_fn(|_| BTreeMap::new()),
            recv_order_bytes: 0,
            next_split_id: 0,
            pending_acks: Vec::new(),
            sent_reliable: HashMap::new(),
            reassembler: SplitReassembler::new(SplitLimits::default()),
            recv_reliable_base: 0,
            recv_reliable_ahead: BTreeSet::new(),
            last_recv_ms: now_ms,
            handshake_start_ms: now_ms,
            last_handshake_ms: 0,
            last_ping_ms: now_ms,
            last_resend_check_ms: now_ms,
            rtt_ms: 50,
        }
    }

    /// Returns the current lifecycle state.
    #[must_use]
    pub const fn state(&self) -> SessionState {
        self.state
    }

    /// Returns the current smoothed RTT estimate in milliseconds (clamped `1..=10_000`).
    #[must_use]
    pub const fn rtt_ms(&self) -> u64 {
        self.rtt_ms
    }

    /// Returns the negotiated MTU in bytes.
    #[must_use]
    pub const fn mtu(&self) -> u16 {
        self.negotiated_mtu
    }

    /// Starts the offline handshake (emits the first `OpenConnectionRequest1`).
    pub fn start(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        self.last_recv_ms = now_ms;
        self.handshake_start_ms = now_ms;
        self.send_ocr1(now_ms, out);
    }

    /// Advances timers (handshake retries, bounded ACK flush, retransmits, keepalive, timeouts).
    pub fn tick(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        if self.state == SessionState::Disconnected {
            return;
        }
        if matches!(
            self.state,
            SessionState::OpenConn1 | SessionState::OpenConn2 | SessionState::Connecting
        ) && now_ms.saturating_sub(self.handshake_start_ms) > MAX_HANDSHAKE_MS
        {
            self.close_local("handshake timeout", out);
            return;
        }
        let idle_timeout_ms = 5_000_u64.saturating_add(self.rtt_ms.saturating_mul(2));
        if self.state == SessionState::Connected
            && now_ms.saturating_sub(self.last_recv_ms) > idle_timeout_ms
        {
            self.close_local("idle timeout", out);
            return;
        }

        match self.state {
            SessionState::OpenConn1 if now_ms.saturating_sub(self.last_handshake_ms) >= 500 => {
                if self.mtu_attempts >= 4 {
                    self.mtu_attempts = 0;
                    self.mtu_index += 1;
                    if self.mtu_index >= SAFE_MTU_LADDER.len() {
                        self.close_local("handshake timeout", out);
                        return;
                    }
                }
                self.send_ocr1(now_ms, out);
            }
            SessionState::OpenConn2 if now_ms.saturating_sub(self.last_handshake_ms) >= 500 => {
                self.send_ocr2(now_ms, out);
            }
            SessionState::Connecting | SessionState::Connected => {
                self.flush_acks(out);
                self.reassembler.evict_stale(now_ms, 5_000);
                if now_ms.saturating_sub(self.last_resend_check_ms) >= 300 {
                    self.last_resend_check_ms = now_ms;
                    self.retransmit_overdue(now_ms, out);
                }
                if self.state == SessionState::Connected
                    && now_ms.saturating_sub(self.last_ping_ms) >= 500
                {
                    self.last_ping_ms = now_ms;
                    let ping = ConnectedPacket::ConnectedPing {
                        ping_time: now_ms as i64,
                    };
                    let frame = Frame {
                        reliability: Reliability::Unreliable,
                        reliable_index: None,
                        sequence_index: None,
                        order_index: None,
                        order_channel: None,
                        split: None,
                        body: ping.encode(),
                    };
                    let _ = self.send_frames(vec![frame], now_ms, out);
                }
            }
            _ => {}
        }
    }

    /// Feeds one received UDP datagram into the session state machine.
    pub fn handle_datagram(
        &mut self,
        datagram: &[u8],
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if datagram.is_empty() || self.state == SessionState::Disconnected {
            return Ok(());
        }
        let first = datagram[0];

        if (first & 0x80) == 0 {
            let res = self.handle_offline(datagram, now_ms, out);
            if res.is_ok() {
                self.last_recv_ms = now_ms;
            }
            return res;
        }
        if first == 0xC0 {
            let ack = AckPacket::decode(datagram, DEFAULT_MAX_ACK_EXPANDED)?;
            self.last_recv_ms = now_ms;
            for range in ack.ranges {
                for seq in range.min..=range.max {
                    // Karn's algorithm: an ACK for retransmitted data is
                    // ambiguous and must not feed the RTT estimate.
                    if let Some(sent) = self.sent_reliable.remove(&seq)
                        && sent.attempts == 0
                    {
                        let sample = now_ms.saturating_sub(sent.sent_ms).clamp(1, MAX_RTT_MS);
                        self.rtt_ms = (self.rtt_ms.saturating_mul(3).saturating_add(sample) / 4)
                            .clamp(1, MAX_RTT_MS);
                    }
                }
            }
            return Ok(());
        }
        if first == 0xA0 {
            let nack = AckPacket::decode(datagram, DEFAULT_MAX_ACK_EXPANDED)?;
            self.last_recv_ms = now_ms;
            // Enforce cooldown so spoofed/repeated NACKs cannot trigger retransmit storms.
            let min_cooldown = (self.rtt_ms / 2).max(15);
            let mut to_resend = Vec::new();
            for range in nack.ranges {
                for seq in range.min..=range.max {
                    let eligible = self
                        .sent_reliable
                        .get(&seq)
                        .is_some_and(|s| now_ms.saturating_sub(s.sent_ms) >= min_cooldown);
                    if eligible && let Some(sent) = self.sent_reliable.remove(&seq) {
                        to_resend.push((sent.frames, sent.attempts));
                    }
                }
            }
            for (frames, attempts) in to_resend {
                let _ = self.resend_frames(frames, attempts.saturating_add(1), now_ms, out);
            }
            return Ok(());
        }
        if (0x80..=0x8F).contains(&first) {
            let fs = FrameSet::decode(datagram)?;
            self.last_recv_ms = now_ms;
            if self.pending_acks.len() < MAX_PENDING_ACKS {
                self.pending_acks.push(fs.seq_num);
            }
            for frame in fs.frames {
                self.handle_frame(frame, now_ms, out)?;
            }
            return Ok(());
        }
        Err(RakNetError::UnknownPacketId(first))
    }

    /// Queues a Bedrock game payload (must begin with `0xFE`) on ordered channel `0`,
    /// splitting cleanly when exceeding the negotiated MTU (max `512` fragments).
    pub fn queue_game_payload(
        &mut self,
        payload: Vec<u8>,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if self.state != SessionState::Connected {
            return Err(RakNetError::InvalidSplit("session not connected"));
        }
        if payload.first() != Some(&0xFE) {
            return Err(RakNetError::InvalidSplit(
                "game payload must begin with 0xFE",
            ));
        }
        self.queue_reliable_ordered(0, payload, now_ms, out)
    }

    /// Sends a reliable `DisconnectionNotification` (`0x15`) and closes locally.
    pub fn disconnect(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        if self.state == SessionState::Disconnected {
            return;
        }
        if matches!(
            self.state,
            SessionState::Connecting | SessionState::Connected
        ) {
            let _ = self.queue_reliable_ordered(
                0,
                ConnectedPacket::DisconnectionNotification.encode(),
                now_ms,
                out,
            );
        }
        self.close_local("client disconnect", out);
    }

    fn close_local(&mut self, reason: &'static str, out: &mut Vec<SessionEvent>) {
        self.state = SessionState::Disconnected;
        self.reassembler.clear();
        for buf in &mut self.recv_order_buf {
            buf.clear();
        }
        self.recv_order_bytes = 0;
        self.sent_reliable.clear();
        self.pending_acks.clear();
        out.push(SessionEvent::Disconnected(reason));
    }

    fn send_ocr1(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        let mtu = SAFE_MTU_LADDER[self.mtu_index];
        self.mtu_attempts += 1;
        self.last_handshake_ms = now_ms;
        let pkt = OfflinePacket::OpenConnectionRequest1 {
            protocol_version: 11,
            padding_len: open_conn_req1_padding(mtu, self.server_addr.is_ipv6()),
        };
        out.push(SessionEvent::SendDatagram(pkt.encode()));
    }

    fn send_ocr2(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        self.last_handshake_ms = now_ms;
        let pkt = OfflinePacket::OpenConnectionRequest2 {
            server_address: SystemAddress(self.server_addr),
            mtu: self.negotiated_mtu,
            client_guid: self.client_guid as u64,
            cookie: self.security_cookie,
        };
        out.push(SessionEvent::SendDatagram(pkt.encode()));
    }

    fn handle_offline(
        &mut self,
        datagram: &[u8],
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if !matches!(
            self.state,
            SessionState::OpenConn1 | SessionState::OpenConn2
        ) {
            return Ok(());
        }
        match OfflinePacket::decode(datagram)? {
            OfflinePacket::OpenConnectionReply1 {
                mtu,
                use_security,
                cookie,
                ..
            } if self.state == SessionState::OpenConn1 => {
                // Modern Bedrock servers (RakNet v11 with security) return a
                // per-connection cookie that must be echoed in Request2.
                self.security_cookie = if use_security {
                    Some(cookie.unwrap_or(0))
                } else {
                    None
                };
                self.negotiated_mtu = mtu.clamp(576, 1492);
                self.state = SessionState::OpenConn2;
                self.send_ocr2(now_ms, out);
            }
            OfflinePacket::OpenConnectionReply2 { mtu, .. }
                if self.state == SessionState::OpenConn2 =>
            {
                self.negotiated_mtu = mtu.clamp(576, 1492);
                self.state = SessionState::Connecting;
                let req = ConnectedPacket::ConnectionRequest {
                    client_guid: self.client_guid,
                    request_time: now_ms as i64,
                    use_security: false,
                };
                self.queue_reliable_ordered(0, req.encode(), now_ms, out)?;
            }
            OfflinePacket::IncompatibleProtocolVersion { .. } => {
                self.close_local("incompatible RakNet version", out);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_frame(
        &mut self,
        frame: Frame,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if let Some(index) = frame.reliable_index
            && !self.accept_reliable(index)
        {
            return Ok(());
        }
        let payload = if let Some(split) = frame.split {
            match self.reassembler.push_at(split, frame.body, now_ms)? {
                Some(full) => full,
                None => return Ok(()),
            }
        } else {
            frame.body
        };

        if frame.reliability.is_ordered()
            && !frame.reliability.is_sequenced()
            && let (Some(oi), Some(ch)) = (frame.order_index, frame.order_channel)
        {
            let ch_idx = usize::from(ch);
            let expected = self.recv_next_order_idx[ch_idx];
            let diff = seq_diff_u24(oi, expected);
            if diff < 0 {
                return Ok(()); // Already delivered duplicate.
            }
            if diff > 0 {
                if !self.recv_order_buf[ch_idx].contains_key(&oi) {
                    let next_bytes = self
                        .recv_order_bytes
                        .checked_add(payload.len())
                        .ok_or(RakNetError::InvalidSplit("order buffer overflow"))?;
                    if self.recv_order_buf[ch_idx].len() >= 128 || next_bytes > MAX_RECV_ORDER_BYTES
                    {
                        self.close_local("ordered receive buffer exceeded", out);
                        return Err(RakNetError::InvalidSplit("order buffer limit exceeded"));
                    }
                    self.recv_order_bytes = next_bytes;
                    self.recv_order_buf[ch_idx].insert(oi, payload);
                }
                return Ok(());
            }
            self.deliver_payload(payload, now_ms, out)?;
            let mut next = expected.wrapping_add(1) & U24_MASK;
            while let Some(buffered) = self.recv_order_buf[ch_idx].remove(&next) {
                self.recv_order_bytes = self.recv_order_bytes.saturating_sub(buffered.len());
                self.deliver_payload(buffered, now_ms, out)?;
                next = next.wrapping_add(1) & U24_MASK;
            }
            self.recv_next_order_idx[ch_idx] = next;
            return Ok(());
        }
        self.deliver_payload(payload, now_ms, out)
    }

    /// Records a reliable index, returning `false` if it was already seen.
    ///
    /// A retransmitted frame (lost ACK) must not be processed twice: split
    /// fragments would otherwise open a reassembly that can never complete.
    fn accept_reliable(&mut self, index: u32) -> bool {
        if seq_diff_u24(index, self.recv_reliable_base) < 0
            || !self.recv_reliable_ahead.insert(index)
        {
            return false;
        }
        while self.recv_reliable_ahead.remove(&self.recv_reliable_base) {
            self.recv_reliable_base = self.recv_reliable_base.wrapping_add(1) & U24_MASK;
        }
        // A gap that is never filled must not grow the set without bound.
        if self.recv_reliable_ahead.len() > MAX_TRACKED_RELIABLE {
            let base = self.recv_reliable_base;
            if let Some(next) = self
                .recv_reliable_ahead
                .iter()
                .copied()
                .min_by_key(|&i| seq_diff_u24(i, base))
            {
                self.recv_reliable_base = next;
            }
        }
        true
    }

    fn deliver_payload(
        &mut self,
        payload: Vec<u8>,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if payload.is_empty() {
            return Ok(());
        }
        if payload[0] == 0xFE {
            out.push(SessionEvent::GamePayload(payload));
            return Ok(());
        }
        match ConnectedPacket::decode(&payload) {
            Ok(ConnectedPacket::ConnectionRequestAccepted { pong_time, .. })
                if self.state == SessionState::Connecting =>
            {
                let nic = ConnectedPacket::NewIncomingConnection {
                    server_address: SystemAddress(self.server_addr),
                    internal_addresses: vec![unspecified_v4(); DEFAULT_INTERNAL_ADDRESS_COUNT],
                    ping_time: pong_time,
                    pong_time: now_ms as i64,
                };
                self.queue_reliable_ordered(0, nic.encode(), now_ms, out)?;
                self.state = SessionState::Connected;
                out.push(SessionEvent::Connected {
                    mtu: self.negotiated_mtu,
                });
            }
            Ok(ConnectedPacket::ConnectedPing { ping_time }) => {
                let pong = ConnectedPacket::ConnectedPong {
                    ping_time,
                    pong_time: now_ms as i64,
                };
                let frame = Frame {
                    reliability: Reliability::Unreliable,
                    reliable_index: None,
                    sequence_index: None,
                    order_index: None,
                    order_channel: None,
                    split: None,
                    body: pong.encode(),
                };
                let _ = self.send_frames(vec![frame], now_ms, out);
            }
            Ok(ConnectedPacket::ConnectedPong { .. }) => {}
            Ok(ConnectedPacket::DisconnectionNotification) => {
                self.close_local("server disconnected", out);
            }
            Ok(_) | Err(_) => {}
        }
        Ok(())
    }

    fn queue_reliable_ordered(
        &mut self,
        channel: u8,
        payload: Vec<u8>,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        if channel >= MAX_ORDER_CHANNELS {
            return Err(RakNetError::InvalidOrderChannel(channel));
        }
        let overhead = if self.server_addr.is_ipv6() { 48 } else { 28 };
        let max_chunk = (self.negotiated_mtu as usize)
            .saturating_sub(overhead + 24)
            .max(256);
        let parts: Vec<&[u8]> = if payload.len() <= max_chunk {
            vec![payload.as_slice()]
        } else {
            payload.chunks(max_chunk).collect()
        };
        if parts.len() > SplitLimits::default().max_split_count as usize {
            return Err(RakNetError::InvalidSplit(
                "outgoing split_count exceeds 512",
            ));
        }
        if self.sent_reliable.len().saturating_add(parts.len()) > MAX_IN_FLIGHT_RELIABLE {
            return Err(RakNetError::InvalidSplit(
                "too many in-flight reliable frames",
            ));
        }

        let ch_idx = usize::from(channel);
        let order_idx = self.next_order_idx[ch_idx];
        self.next_order_idx[ch_idx] = order_idx.wrapping_add(1) & U24_MASK;

        if parts.len() == 1 {
            let ri = self.next_reliable_idx;
            self.next_reliable_idx = ri.wrapping_add(1) & U24_MASK;
            let frame = Frame {
                reliability: Reliability::ReliableOrdered,
                reliable_index: Some(ri),
                sequence_index: None,
                order_index: Some(order_idx),
                order_channel: Some(channel),
                split: None,
                body: payload,
            };
            self.send_frames(vec![frame], now_ms, out)?;
        } else {
            let split_id = self.next_split_id;
            self.next_split_id = self.next_split_id.wrapping_add(1);
            let count = parts.len() as u32;
            for (idx, chunk) in parts.into_iter().enumerate() {
                let ri = self.next_reliable_idx;
                self.next_reliable_idx = ri.wrapping_add(1) & U24_MASK;
                let frame = Frame {
                    reliability: Reliability::ReliableOrdered,
                    reliable_index: Some(ri),
                    sequence_index: None,
                    order_index: Some(order_idx),
                    order_channel: Some(channel),
                    split: Some(SplitInfo {
                        count,
                        id: split_id,
                        index: idx as u32,
                    }),
                    body: chunk.to_vec(),
                };
                self.send_frames(vec![frame], now_ms, out)?;
            }
        }
        Ok(())
    }

    fn send_frames(
        &mut self,
        frames: Vec<Frame>,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        self.resend_frames(frames, 0, now_ms, out)
    }

    fn resend_frames(
        &mut self,
        frames: Vec<Frame>,
        attempts: u32,
        now_ms: u64,
        out: &mut Vec<SessionEvent>,
    ) -> Result<()> {
        let seq = self.next_send_seq;
        let fs = FrameSet {
            header: DATAGRAM_HEADER_SEND,
            seq_num: seq,
            frames: frames.clone(),
        };
        let mut w = ByteWriter::new();
        fs.encode(&mut w)?;
        self.next_send_seq = seq.wrapping_add(1) & U24_MASK;
        let has_reliable = frames.iter().any(|f| f.reliability.is_reliable());
        if has_reliable {
            self.sent_reliable.insert(
                seq,
                SentDatagram {
                    frames,
                    sent_ms: now_ms,
                    attempts,
                },
            );
        }
        out.push(SessionEvent::SendDatagram(w.into_bytes()));
        Ok(())
    }

    fn flush_acks(&mut self, out: &mut Vec<SessionEvent>) {
        if self.pending_acks.is_empty() {
            return;
        }
        let mut seqs = std::mem::take(&mut self.pending_acks);
        seqs.sort_unstable();
        seqs.dedup();
        let mut ranges = Vec::new();
        let mut start = seqs[0];
        let mut end = seqs[0];
        for &s in &seqs[1..] {
            if s == end + 1 {
                end = s;
            } else {
                ranges.push(SeqRange {
                    min: start,
                    max: end,
                });
                start = s;
                end = s;
            }
        }
        ranges.push(SeqRange {
            min: start,
            max: end,
        });

        let overhead = if self.server_addr.is_ipv6() { 48 } else { 28 };
        // Worst-case range entry is 7 bytes; header is 3 bytes.
        let max_ranges_per_datagram =
            ((self.negotiated_mtu as usize).saturating_sub(overhead + 3) / 7).max(1);
        for chunk in ranges.chunks(max_ranges_per_datagram) {
            let ack = AckPacket {
                is_ack: true,
                ranges: chunk.to_vec(),
            };
            let mut w = ByteWriter::new();
            if ack.encode(&mut w).is_ok() {
                out.push(SessionEvent::SendDatagram(w.into_bytes()));
            }
        }
    }

    fn retransmit_overdue(&mut self, now_ms: u64, out: &mut Vec<SessionEvent>) {
        let base = self.rtt_ms.saturating_add(self.rtt_ms / 2).max(MIN_RTO_MS);
        let overdue_seqs: Vec<u32> = self
            .sent_reliable
            .iter()
            .filter(|(_, s)| {
                let timeout = base
                    .saturating_mul(1 << s.attempts.min(MAX_BACKOFF_SHIFT))
                    .min(MAX_RTT_MS);
                now_ms.saturating_sub(s.sent_ms) >= timeout
            })
            .map(|(&seq, _)| seq)
            .collect();
        for seq in overdue_seqs {
            if let Some(sent) = self.sent_reliable.remove(&seq) {
                let attempts = sent.attempts.saturating_add(1);
                let _ = self.resend_frames(sent.frames, attempts, now_ms, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_game_payload_requires_framing_prefix() {
        let addr: SocketAddr = "127.0.0.1:19132".parse().unwrap();
        let mut client = ClientSession::new(addr, 1, 0);
        client.state = SessionState::Connected;
        let mut out = Vec::new();
        assert!(client.queue_game_payload(Vec::new(), 0, &mut out).is_err());
        assert!(
            client
                .queue_game_payload(vec![0x01, 0x02], 0, &mut out)
                .is_err()
        );
        assert!(out.is_empty());
        assert!(client.queue_game_payload(vec![0xFE], 0, &mut out).is_ok());
    }

    #[test]
    fn ocr1_padding_matches_ipv4_and_ipv6_overhead() {
        assert_eq!(open_conn_req1_padding(1400, false), 1400 - 46);
        assert_eq!(open_conn_req1_padding(1400, true), 1400 - 66);
    }

    #[test]
    fn full_handshake_fragmentation_and_spoofed_0x19_ignored() {
        let addr: SocketAddr = "127.0.0.1:19132".parse().unwrap();
        let mut client = ClientSession::new(addr, -12345, 0);
        let mut out = Vec::new();
        client.start(0, &mut out);
        assert_eq!(client.state(), SessionState::OpenConn1);
        out.clear();

        let or1 = OfflinePacket::OpenConnectionReply1 {
            server_guid: 99,
            use_security: false,
            cookie: None,
            mtu: 1400,
        }
        .encode();
        client.handle_datagram(&or1, 10, &mut out).unwrap();
        assert_eq!(client.state(), SessionState::OpenConn2);
        out.clear();

        let or2 = OfflinePacket::OpenConnectionReply2 {
            server_guid: 99,
            client_address: SystemAddress("127.0.0.1:50000".parse().unwrap()),
            mtu: 1400,
            encryption_enabled: false,
        }
        .encode();
        client.handle_datagram(&or2, 20, &mut out).unwrap();
        assert_eq!(client.state(), SessionState::Connecting);
        out.clear();

        let cra = ConnectedPacket::ConnectionRequestAccepted {
            client_address: SystemAddress("127.0.0.1:50000".parse().unwrap()),
            system_index: 0,
            internal_addresses: vec![unspecified_v4(); 10],
            ping_time: 20,
            pong_time: 25,
        }
        .encode();
        let fs = FrameSet {
            header: DATAGRAM_HEADER_SEND,
            seq_num: 0,
            frames: vec![Frame {
                reliability: Reliability::ReliableOrdered,
                reliable_index: Some(0),
                sequence_index: None,
                order_index: Some(0),
                order_channel: Some(0),
                split: None,
                body: cra,
            }],
        };
        let mut fw = ByteWriter::new();
        fs.encode(&mut fw).unwrap();
        client.handle_datagram(fw.as_bytes(), 30, &mut out).unwrap();
        assert_eq!(client.state(), SessionState::Connected);
        assert!(
            out.iter()
                .any(|e| matches!(e, SessionEvent::Connected { mtu: 1400 }))
        );
        out.clear();

        // Spoofed offline IncompatibleProtocolVersion (0x19) must NOT kill Connected session.
        let spoof = OfflinePacket::IncompatibleProtocolVersion {
            server_protocol: 10,
            server_guid: 1,
        }
        .encode();
        client.handle_datagram(&spoof, 35, &mut out).unwrap();
        assert_eq!(client.state(), SessionState::Connected);

        let mut big = vec![0xFE];
        big.extend(vec![0xAB; 3000]);
        client.queue_game_payload(big, 40, &mut out).unwrap();
        assert!(out.len() >= 3);
    }

    #[test]
    fn handshake_timeout_closes_connecting_state() {
        let mut client = ClientSession::new("127.0.0.1:19132".parse().unwrap(), -1, 0);
        let mut out = Vec::new();
        client.start(0, &mut out);
        client.tick(MAX_HANDSHAKE_MS + 1, &mut out);
        assert_eq!(client.state(), SessionState::Disconnected);
    }

    #[test]
    fn security_cookie_reply1_is_echoed_in_ocr2() {
        let mut client = ClientSession::new("127.0.0.1:19132".parse().unwrap(), -42, 0);
        let mut out = Vec::new();
        client.start(0, &mut out);
        out.clear();

        let or1 = OfflinePacket::OpenConnectionReply1 {
            server_guid: 99,
            use_security: true,
            cookie: Some(0x8EAD_DE1A),
            mtu: 1228,
        }
        .encode();
        client.handle_datagram(&or1, 10, &mut out).unwrap();
        assert_eq!(client.state(), SessionState::OpenConn2);
        assert_eq!(client.mtu(), 1228);
        let sent = out
            .iter()
            .find_map(|e| match e {
                SessionEvent::SendDatagram(d) => Some(d.clone()),
                _ => None,
            })
            .expect("OCR2 emitted");
        match OfflinePacket::decode_ocr2(&sent, true).unwrap() {
            OfflinePacket::OpenConnectionRequest2 {
                mtu,
                cookie,
                client_guid,
                ..
            } => {
                assert_eq!(mtu, 1228);
                assert_eq!(cookie, Some(0x8EAD_DE1A));
                assert_eq!(client_guid, (-42i64) as u64);
            }
            other => panic!("expected OCR2, got {other:?}"),
        }
        assert!(
            !out.iter()
                .any(|e| matches!(e, SessionEvent::Disconnected(_)))
        );
    }

    #[test]
    fn retransmission_has_a_floor_and_backs_off() {
        let addr: SocketAddr = "127.0.0.1:19132".parse().unwrap();
        let mut session = ClientSession::new(addr, 1, 0);
        session.rtt_ms = 1;
        let mut out = Vec::new();
        session
            .queue_reliable_ordered(0, vec![0xFE], 0, &mut out)
            .unwrap();
        let resent = |session: &mut ClientSession, now| {
            let mut out = Vec::new();
            session.retransmit_overdue(now, &mut out);
            out.len()
        };
        assert_eq!(resent(&mut session, MIN_RTO_MS - 1), 0);
        assert_eq!(resent(&mut session, MIN_RTO_MS), 1);
        assert_eq!(resent(&mut session, MIN_RTO_MS * 2), 0);
        assert_eq!(resent(&mut session, MIN_RTO_MS * 3), 1);
        assert_eq!(session.rtt_ms, 1, "timeouts must not inflate the RTT");
    }

    #[test]
    fn duplicate_reliable_indices_are_rejected_even_out_of_order() {
        let addr: SocketAddr = "127.0.0.1:19132".parse().unwrap();
        let mut session = ClientSession::new(addr, 1, 0);
        assert!(session.accept_reliable(1));
        assert!(!session.accept_reliable(1));
        assert!(session.accept_reliable(0));
        assert!(!session.accept_reliable(0));
        assert!(!session.accept_reliable(1));
        assert!(session.accept_reliable(2));
        assert!(session.recv_reliable_ahead.is_empty());
    }
}
