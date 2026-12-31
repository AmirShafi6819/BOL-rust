//! Live UDP connection driver wiring the Sans-I/O RakNet session to the
//! protocol-766 game session.
//!
//! [`ClientConnection`] owns one non-blocking `UdpSocket`, a
//! [`bol_raknet::ClientSession`], and a [`crate::GameClientSession`]. It
//! performs the RakNet offline/connected handshake, starts the Bedrock
//! session once RakNet reports `Connected`, forwards outgoing game batches
//! through RakNet, feeds reassembled game payloads into the protocol state
//! machine, and exposes protocol events plus a timeout-based [`poll`].
//!
//! [`poll`]: ClientConnection::poll

use crate::{
    DownloadedResourcePack, GameClientSession, GameSessionEvent, GameSessionPhase, SessionError,
};
use bol_auth::{AuthMode, MicrosoftAuthCredentials, SessionKeyPair};
use bol_core::TargetVersion;
use bol_raknet::{
    ClientSession, RakNetError, SessionEvent, SessionState, bind_for_target, resolve_server,
};
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Drain buffered chunks once this many raw payload bytes accumulate during a
/// single poll, keeping the session below `MAX_PENDING_CHUNK_BYTES` even when
/// chunk-only datagrams arrive continuously.
const CHUNK_DRAIN_THRESHOLD_BYTES: usize = crate::MAX_PENDING_CHUNK_BYTES / 2;

/// Configuration for a [`ClientConnection`].
#[derive(Debug, Clone)]
pub struct ConnectionConfig {
    /// Server endpoint as `host:port` (also sent in the login `clientData` JWT).
    pub server_address: String,
    /// Offline player display name (used only with `online-mode=false` servers;
    /// empty for online connections).
    pub username: String,
    /// Target Bedrock version.
    pub version: TargetVersion,
    /// Requested horizontal chunk radius (clamped by the session).
    pub desired_chunk_radius: i32,
    /// RakNet client GUID.
    pub client_guid: i64,
    /// Stable device UUID sent in the login `clientData` JWT.
    pub device_id: Uuid,
    online: Option<MicrosoftAuthCredentials>,
    keypair: Option<SessionKeyPair>,
}

fn random_client_guid() -> i64 {
    let bytes = *Uuid::new_v4().as_bytes();
    let mut guid_bytes = [0u8; 8];
    guid_bytes.copy_from_slice(&bytes[..8]);
    let raw = i64::from_le_bytes(guid_bytes);
    // Vanilla Bedrock clients always send a negative GUID; servers built on
    // go-raknet reject zero/positive GUIDs during OpenConnectionRequest2.
    match raw {
        0 | i64::MIN => -1,
        value if value > 0 => -value,
        value => value,
    }
}

impl ConnectionConfig {
    /// Creates an offline-mode configuration for `server_address` and
    /// `username` with a random per-session GUID and device ID.
    #[must_use]
    pub fn offline(server_address: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            server_address: server_address.into(),
            username: username.into(),
            version: TargetVersion::V1_21_51,
            desired_chunk_radius: 8,
            client_guid: random_client_guid(),
            device_id: Uuid::new_v4(),
            online: None,
            keypair: None,
        }
    }

    /// Creates an online-mode configuration from verified Microsoft/Xbox Live
    /// credentials and the same session P-384 keypair that signed them.
    ///
    /// `device_id` must match the device UUID embedded in the credentials'
    /// `clientData` JWT. The credentials must be
    /// [`AuthMode::MicrosoftOnline`] and non-empty; offline credentials are
    /// rejected to preserve explicit offline/online separation.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionError::InvalidState`] if the server address is
    /// empty, the credentials are not online mode or are missing material, or
    /// the device ID is nil.
    pub fn online(
        server_address: impl Into<String>,
        credentials: MicrosoftAuthCredentials,
        keypair: SessionKeyPair,
        device_id: Uuid,
    ) -> Result<Self, ConnectionError> {
        let server_address = server_address.into();
        if server_address.trim().is_empty() {
            return Err(ConnectionError::InvalidState(
                "online server address must not be empty",
            ));
        }
        if credentials.mode != AuthMode::MicrosoftOnline {
            return Err(ConnectionError::InvalidState(
                "online connection requires MicrosoftOnline credentials",
            ));
        }
        if credentials.chain_json.trim().is_empty() || credentials.client_data_jwt.trim().is_empty()
        {
            return Err(ConnectionError::InvalidState(
                "online credentials are missing chain or clientData",
            ));
        }
        if device_id.is_nil() {
            return Err(ConnectionError::InvalidState(
                "online device ID must not be nil",
            ));
        }
        Ok(Self {
            server_address,
            username: String::new(),
            version: TargetVersion::V1_21_51,
            desired_chunk_radius: 8,
            client_guid: random_client_guid(),
            device_id,
            online: Some(credentials),
            keypair: Some(keypair),
        })
    }

    /// Whether this configuration uses authenticated Microsoft/Xbox Live login.
    #[must_use]
    pub const fn is_online(&self) -> bool {
        self.online.is_some()
    }

    /// Returns the online credentials when configured for online mode.
    #[must_use]
    pub fn online_credentials(&self) -> Option<&MicrosoftAuthCredentials> {
        self.online.as_ref()
    }

    /// Returns the shared session keypair when one was supplied explicitly.
    #[must_use]
    pub fn session_keypair(&self) -> Option<&SessionKeyPair> {
        self.keypair.as_ref()
    }

    /// Selects the target Bedrock version (`1.21.51` primary or `1.21.50` compat).
    #[must_use]
    pub const fn with_version(mut self, version: TargetVersion) -> Self {
        self.version = version;
        self
    }

    /// Sets the requested chunk radius.
    #[must_use]
    pub const fn with_desired_chunk_radius(mut self, radius: i32) -> Self {
        self.desired_chunk_radius = radius;
        self
    }
}

/// Errors produced by the live connection driver.
#[derive(Debug)]
pub enum ConnectionError {
    /// `host:port` resolution failed or returned no addresses.
    Resolve(String),
    /// UDP socket I/O failed.
    Io(io::Error),
    /// RakNet transport state machine or codec failed.
    RakNet(RakNetError),
    /// Bedrock protocol/auth state machine failed.
    Session(SessionError),
    /// Configuration or operation was invalid for the current state.
    InvalidState(&'static str),
    /// The connection is already closed.
    Disconnected,
}

impl From<io::Error> for ConnectionError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<RakNetError> for ConnectionError {
    fn from(value: RakNetError) -> Self {
        Self::RakNet(value)
    }
}

impl From<SessionError> for ConnectionError {
    fn from(value: SessionError) -> Self {
        Self::Session(value)
    }
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resolve(message) => write!(f, "server resolution failed: {message}"),
            Self::Io(error) => write!(f, "connection I/O failed: {error}"),
            Self::RakNet(error) => write!(f, "RakNet error: {error}"),
            Self::Session(error) => write!(f, "session error: {error}"),
            Self::InvalidState(message) => write!(f, "invalid connection state: {message}"),
            Self::Disconnected => f.write_str("connection is disconnected"),
        }
    }
}

impl std::error::Error for ConnectionError {}

/// Event emitted by [`ClientConnection::poll`].
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionEvent {
    /// RakNet connected handshake completed with the negotiated MTU.
    TransportConnected {
        /// Negotiated RakNet MTU in bytes.
        mtu: u16,
    },
    /// The Bedrock game session entered a new lifecycle phase.
    GamePhase(GameSessionPhase),
    /// A protocol-level session event.
    Game(GameSessionEvent),
    /// The connection closed (locally, by the server, or by timeout).
    Disconnected {
        /// Human-readable disconnect reason.
        reason: String,
    },
}

/// A live non-blocking UDP connection to one Bedrock server.
pub struct ClientConnection {
    socket: UdpSocket,
    peer: SocketAddr,
    raknet: ClientSession,
    game: GameClientSession,
    started_at: Instant,
    last_phase: GameSessionPhase,
    game_started: bool,
    disconnected: bool,
}

impl fmt::Debug for ClientConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConnection")
            .field("peer", &self.peer)
            .field("raknet_state", &self.raknet.state())
            .field("game_phase", &self.game.phase())
            .field("disconnected", &self.disconnected)
            .finish_non_exhaustive()
    }
}

impl ClientConnection {
    /// Resolves `config.server_address` and connects a new UDP socket.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionError::Resolve`] if the endpoint cannot be resolved
    /// or yields no addresses, and any socket/session error from
    /// [`Self::connect_to`].
    pub fn connect(config: ConnectionConfig) -> Result<Self, ConnectionError> {
        let addresses = resolve_server(&config.server_address)
            .map_err(|error| ConnectionError::Resolve(error.to_string()))?;
        let peer = addresses
            .iter()
            .find(|address| address.is_ipv4())
            .or_else(|| addresses.first())
            .copied()
            .ok_or_else(|| ConnectionError::Resolve("no addresses returned".to_string()))?;
        Self::connect_to(config, peer)
    }

    /// Connects directly to an already-resolved peer address.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionError::InvalidState`] for an empty username or a
    /// socket/session error when binding or starting the handshake fails.
    pub fn connect_to(config: ConnectionConfig, peer: SocketAddr) -> Result<Self, ConnectionError> {
        if let Some(credentials) = &config.online {
            if credentials.mode != AuthMode::MicrosoftOnline {
                return Err(ConnectionError::InvalidState(
                    "online connection requires MicrosoftOnline credentials",
                ));
            }
        } else if config.username.trim().is_empty() {
            return Err(ConnectionError::InvalidState(
                "offline username must not be empty",
            ));
        }
        let socket = bind_for_target(peer)?;
        socket.set_nonblocking(true)?;
        let keypair = match config.keypair.clone() {
            Some(keypair) => keypair,
            None => SessionKeyPair::generate().map_err(SessionError::Auth)?,
        };
        let game = match config.online.clone() {
            Some(credentials) => GameClientSession::new_online(
                config.version,
                config.server_address.clone(),
                keypair,
                credentials,
                config.desired_chunk_radius,
            )?
            .with_device_id(config.device_id),
            None => GameClientSession::new(
                config.version,
                config.username.clone(),
                config.server_address.clone(),
                keypair,
                config.desired_chunk_radius,
            )
            .with_device_id(config.device_id),
        };
        let now_ms = 0;
        let mut raknet = ClientSession::new(peer, config.client_guid, now_ms);
        let mut events = Vec::new();
        raknet.start(now_ms, &mut events);
        let mut connection = Self {
            socket,
            peer,
            raknet,
            game,
            started_at: Instant::now(),
            last_phase: GameSessionPhase::AwaitingStart,
            game_started: false,
            disconnected: false,
        };
        let mut ignored_events = Vec::new();
        connection.process_raknet_events(events, &mut ignored_events)?;
        Ok(connection)
    }

    /// Target server socket address.
    #[must_use]
    pub const fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Current RakNet transport state.
    #[must_use]
    pub fn raknet_state(&self) -> SessionState {
        self.raknet.state()
    }

    /// Current Bedrock game session phase.
    #[must_use]
    pub fn game_phase(&self) -> GameSessionPhase {
        self.game.phase()
    }

    /// Verified resource packs downloaded during the session.
    #[must_use]
    pub fn downloaded_resource_packs(&self) -> &[DownloadedResourcePack] {
        self.game.downloaded_resource_packs()
    }

    /// Removes and returns verified downloaded resource packs.
    pub fn take_downloaded_resource_packs(&mut self) -> Vec<DownloadedResourcePack> {
        self.game.take_downloaded_resource_packs()
    }

    /// Negotiated RakNet MTU in bytes.
    #[must_use]
    pub const fn mtu(&self) -> u16 {
        self.raknet.mtu()
    }

    /// Whether the connection has been closed locally or by the peer.
    #[must_use]
    pub const fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    /// Polls the socket and timers for up to `timeout`, returning protocol and
    /// lifecycle events. Passing `Duration::ZERO` performs one non-blocking
    /// step.
    ///
    /// # Errors
    ///
    /// Returns a socket, RakNet, or Bedrock session error. Protocol errors are
    /// never swallowed.
    pub fn poll(&mut self, timeout: Duration) -> Result<Vec<ConnectionEvent>, ConnectionError> {
        if self.disconnected {
            return Ok(Vec::new());
        }
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        let mut buffer = vec![0u8; 65_535];
        loop {
            let now_ms = self.now_ms();
            let mut raknet_events = Vec::new();
            self.raknet.tick(now_ms, &mut raknet_events);
            self.process_raknet_events(raknet_events, &mut out)?;
            if self.disconnected {
                return Ok(out);
            }

            loop {
                match self.socket.recv_from(&mut buffer) {
                    Ok((length, source)) => {
                        if source == self.peer {
                            let mut events = Vec::new();
                            let received_ms = self.now_ms();
                            self.raknet.handle_datagram(
                                &buffer[..length],
                                received_ms,
                                &mut events,
                            )?;
                            self.process_raknet_events(events, &mut out)?;
                            if self.disconnected {
                                return Ok(out);
                            }
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(ConnectionError::Io(error)),
                }
                if Instant::now() >= deadline
                    || self.game.pending_chunk_bytes() >= CHUNK_DRAIN_THRESHOLD_BYTES
                {
                    break;
                }
            }

            // Flush ACKs generated for datagrams just received in this step.
            let now_ms = self.now_ms();
            let mut flush_events = Vec::new();
            self.raknet.tick(now_ms, &mut flush_events);
            self.process_raknet_events(flush_events, &mut out)?;

            if !out.is_empty()
                || self.disconnected
                || self.game.pending_chunk_bytes() >= CHUNK_DRAIN_THRESHOLD_BYTES
            {
                return Ok(out);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(out);
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    }

    /// Encodes and queues one or more already-serialized protocol packets
    /// (for example future `PlayerAuthInput` updates) on the live connection.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectionError::Disconnected`] if closed,
    /// [`ConnectionError::InvalidState`] before RakNet is connected, or a
    /// protocol/RakNet error while encoding or queueing.
    pub fn send_packets(&mut self, packets: &[&[u8]]) -> Result<(), ConnectionError> {
        if self.disconnected {
            return Err(ConnectionError::Disconnected);
        }
        if self.raknet.state() != SessionState::Connected {
            return Err(ConnectionError::InvalidState(
                "RakNet session is not connected",
            ));
        }
        let batch = self.game.encode_packets(packets)?;
        let now_ms = self.now_ms();
        let mut events = Vec::new();
        self.raknet.queue_game_payload(batch, now_ms, &mut events)?;
        let mut ignored = Vec::new();
        self.process_raknet_events(events, &mut ignored)?;
        Ok(())
    }

    /// Drains `LevelChunk` packets buffered by the game session
    /// (`M2-001`); call once per poll loop.
    pub fn take_chunks(&mut self) -> Vec<crate::LevelChunk> {
        self.game.take_chunks()
    }

    /// Number of `LevelChunk` packets currently buffered.
    #[must_use]
    pub fn pending_chunks(&self) -> usize {
        self.game.pending_chunks()
    }

    /// Raw payload bytes currently buffered across pending `LevelChunk`
    /// packets.
    #[must_use]
    pub fn pending_chunk_bytes(&self) -> usize {
        self.game.pending_chunk_bytes()
    }

    /// Sends a RakNet disconnection notification and marks the connection closed.
    pub fn disconnect(&mut self) {
        if self.disconnected {
            return;
        }
        let now_ms = self.now_ms();
        let mut events = Vec::new();
        self.raknet.disconnect(now_ms, &mut events);
        let mut ignored = Vec::new();
        let _ = self.process_raknet_events(events, &mut ignored);
        self.disconnected = true;
    }

    fn now_ms(&self) -> u64 {
        let millis = self.started_at.elapsed().as_millis();
        u64::try_from(millis).unwrap_or(u64::MAX)
    }

    fn unix_now_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
            })
    }

    fn process_raknet_events(
        &mut self,
        events: Vec<SessionEvent>,
        out: &mut Vec<ConnectionEvent>,
    ) -> Result<(), ConnectionError> {
        let mut pending: VecDeque<SessionEvent> = events.into();
        while let Some(event) = pending.pop_front() {
            match event {
                SessionEvent::SendDatagram(bytes) => {
                    self.socket.send_to(&bytes, self.peer)?;
                }
                SessionEvent::Connected { mtu } => {
                    out.push(ConnectionEvent::TransportConnected { mtu });
                    if !self.game_started {
                        let batch = self.game.start()?;
                        self.game_started = true;
                        let phase = self.game.phase();
                        if phase != self.last_phase {
                            self.last_phase = phase;
                            out.push(ConnectionEvent::GamePhase(phase));
                        }
                        let now_ms = self.now_ms();
                        let mut nested = Vec::new();
                        self.raknet.queue_game_payload(batch, now_ms, &mut nested)?;
                        pending.extend(nested);
                    }
                }
                SessionEvent::GamePayload(payload) => {
                    match self
                        .game
                        .handle_game_payload_events(&payload, Self::unix_now_secs())
                    {
                        Ok(outcome) => {
                            for event in outcome.events {
                                out.push(ConnectionEvent::Game(event));
                            }
                            let now_ms = self.now_ms();
                            for batch in outcome.outgoing {
                                let mut nested = Vec::new();
                                self.raknet.queue_game_payload(batch, now_ms, &mut nested)?;
                                pending.extend(nested);
                            }
                        }
                        Err(SessionError::ServerDisconnected { reason, message }) => {
                            let reason = if message.is_empty() {
                                format!("server disconnected (reason={reason})")
                            } else {
                                format!("server disconnected (reason={reason}): {message}")
                            };
                            self.disconnected = true;
                            out.push(ConnectionEvent::Disconnected { reason });
                            return Ok(());
                        }
                        Err(error) => return Err(ConnectionError::Session(error)),
                    }
                    let phase = self.game.phase();
                    if phase != self.last_phase {
                        self.last_phase = phase;
                        out.push(ConnectionEvent::GamePhase(phase));
                    }
                }
                SessionEvent::Disconnected(reason) => {
                    self.disconnected = true;
                    out.push(ConnectionEvent::Disconnected {
                        reason: reason.to_string(),
                    });
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_client_guid_is_always_negative() {
        for _ in 0..256 {
            assert!(random_client_guid() < 0);
        }
    }
}
