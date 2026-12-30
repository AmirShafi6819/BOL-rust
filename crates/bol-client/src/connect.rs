//! Headless server-connection mode (`--server ADDR`, mission M1): drives a
//! real UDP socket through the Sans-I/O [`bol_raknet::ClientSession`] RakNet
//! v11 handshake and the [`bol_session::GameClientSession`] protocol-`766`
//! login state machine (offline-first identity, ADR-0005), logging every
//! transition and staying connected for the requested duration.
//!
//! This is the first integration of the network stack into the client
//! binary: the same code path is used for a real Bedrock Dedicated Server.
//! Rendering attaches in M2 once chunks stream; nothing here touches the
//! window/renderer path.

use std::net::SocketAddr;
use std::process;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bol_auth::SessionKeyPair;
use bol_raknet::{ClientSession, SessionEvent, bind_for_target, ping_server, resolve_server};
use bol_session::{
    GameClientSession, GameSessionPhase, SUBCHUNK_REQUEST_MODE_LIMITED,
    SUBCHUNK_REQUEST_MODE_LIMITLESS,
};
use bol_core::{ChunkPos, DimensionId, TargetVersion};
use bol_world::chunk::chunk_from_network_payload;

/// How long the RakNet handshake may take before the run fails.
const HANDSHAKE_DEADLINE_SECS: u64 = 60;
/// UDP poll interval; RakNet retransmit ticks ride the same cadence.
const POLL_MILLIS: u64 = 20;
/// Single-datagram upper bound (max sane MTU payload + headroom).
const MAX_DATAGRAM_BYTES: usize = 65_536;

/// Configuration for one headless connection run.
#[derive(Debug, Clone)]
pub struct ConnectConfig {
    /// Server address as given on the command line (`host:port`).
    pub server: String,
    /// Offline-mode username sent in the login chain.
    pub username: String,
    /// Seconds to stay connected after reaching `Playing`.
    pub connect_seconds: u64,
    /// Requested chunk radius in the spawn sequence.
    pub chunk_radius: i32,
}

/// Transcript of one connection run.
#[derive(Debug, Clone)]
pub struct ConnectSummary {
    /// Resolved server address actually used.
    pub server: SocketAddr,
    /// Whether the full login reached the `Playing` phase.
    pub reached_playing: bool,
    /// Ordered phase names as the login state machine advanced.
    pub transitions: Vec<String>,
    /// MOTD reported by the server's `UnconnectedPong` (first line).
    pub motd: Option<String>,
    /// UDP datagrams sent (including retransmits and pings).
    pub datagrams_sent: u64,
    /// UDP datagrams received.
    pub datagrams_received: u64,
    /// `LevelChunk` packets received after spawn.
    pub chunks_received: u32,
    /// Chunks decoded into full [`ChunkColumn`]s (payloads with blob-cache
    /// sentinels or malformed data are counted but not decoded).
    pub columns_decoded: u32,
    /// Wall-clock duration of the whole run.
    pub elapsed: Duration,
}

/// Derives an offline client GUID from process identity and boot-time
/// entropy substitutes (no `getrandom` dependency in this crate): nanos
/// since the epoch mixed with the process id. Vanilla derives it randomly;
/// offline mode only needs it to be stable per connection and distinct
/// across peers, which this satisfies.
fn client_guid() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64;
    nanos ^ (i64::from(process::id()) << 32)
}

/// Records one phase transition into the run transcript (shared by the
/// live loop and tests; the phase sequence is M1's acceptance evidence).
fn note_phase(
    phase: GameSessionPhase,
    last: &mut Option<GameSessionPhase>,
    transitions: &mut Vec<String>,
    reached: &mut GameSessionPhase,
    playing_since: &mut Option<Instant>,
) {
    if Some(phase) != *last {
        transitions.push(format!("{phase:?}"));
        println!("connect: phase -> {phase:?}");
        *last = Some(phase);
        *reached = phase;
        if phase == GameSessionPhase::Playing {
            *playing_since = Some(Instant::now());
        }
    }
}

/// Runs one headless connection: RakNet ping + handshake, protocol-`766`
/// login (offline identity), resource-pack negotiation, spawn, then stays
/// connected for `config.connect_seconds` and disconnects cleanly.
///
/// # Errors
///
/// Returns a human-readable reason when the server cannot be resolved or
/// pinged, the handshake exceeds [`HANDSHAKE_DEADLINE_SECS`], the session
/// reports a protocol/auth error, or the server disconnects.
pub fn run_connect(config: &ConnectConfig) -> Result<ConnectSummary, String> {
    let started = Instant::now();
    let targets = resolve_server(&config.server)
        .map_err(|e| format!("cannot resolve server '{}': {e}", config.server))?;
    let target = targets
        .first()
        .copied()
        .ok_or_else(|| format!("no address for server '{}'", config.server))?;
    let guid = client_guid();

    // Unconnected ping first: it verifies reachability and reports the
    // server's MOTD before committing to the handshake.
    let motd = match ping_server(target, guid as u64, Duration::from_secs(3)) {
        Ok(Ok(motd)) => motd,
        Ok(Err(e)) => return Err(format!("server {target} did not answer the ping: {e}")),
        Err(e) => return Err(format!("server {target} ping failed: {e}")),
    };
    let motd_line = format!(
        "{} {} players {}/{}",
        motd.edition,
        motd.version_name,
        motd.player_count.unwrap_or(0),
        motd.max_players.unwrap_or(0)
    );
    println!("connect: server {target} MOTD: {motd_line}");

    let socket = bind_for_target(target).map_err(|e| format!("cannot bind for {target}: {e}"))?;
    socket
        .set_read_timeout(Some(Duration::from_millis(POLL_MILLIS)))
        .map_err(|e| format!("cannot set socket timeout: {e}"))?;

    let mut raknet = ClientSession::new(target, guid, 0);
    let mut out: Vec<SessionEvent> = Vec::new();
    raknet.start(0, &mut out);

    let mut game: Option<GameClientSession> = None;
    let mut buf = vec![0u8; MAX_DATAGRAM_BYTES];
    let mut sent = 0u64;
    let mut received = 0u64;
    let mut chunks_received = 0u32;
    let mut columns_decoded = 0u32;
    let mut chunks_decode_failed = 0u32;
    let mut spawn_reported = false;
    let mut transitions: Vec<String> = Vec::new();
    let mut last_phase: Option<GameSessionPhase> = None;
    let mut reached = GameSessionPhase::AwaitingStart;
    let mut playing_since: Option<Instant> = None;
    let mut failure: Option<String> = None;
    let mut reached_playing = false;

    while failure.is_none() {
        let now_ms = started.elapsed().as_millis() as u64;
        raknet.tick(now_ms, &mut out);
        let events = std::mem::take(&mut out);
        for event in events {
            match event {
                SessionEvent::SendDatagram(datagram) => {
                    socket
                        .send_to(&datagram, target)
                        .map_err(|e| format!("send to {target} failed: {e}"))?;
                    sent += 1;
                }
                SessionEvent::Connected { mtu } => {
                    println!("connect: RakNet connected (MTU {mtu})");
                    let keypair = SessionKeyPair::generate()
                        .map_err(|e| format!("cannot generate session keys: {e}"))?;
                    let mut session = GameClientSession::new(
                        TargetVersion::PRIMARY,
                        config.username.clone(),
                        config.server.clone(),
                        keypair,
                        config.chunk_radius,
                    );
                    let first = session
                        .start()
                        .map_err(|e| format!("login start failed: {e}"))?;
                    note_phase(
                        session.phase(),
                        &mut last_phase,
                        &mut transitions,
                        &mut reached,
                        &mut playing_since,
                    );
                    raknet
                        .queue_game_payload(first, now_ms, &mut out)
                        .map_err(|e| format!("cannot queue login: {e}"))?;
                    game = Some(session);
                }
                SessionEvent::GamePayload(payload) => {
                    let Some(session) = game.as_mut() else {
                        failure = Some("game payload before the RakNet handshake".to_string());
                        break;
                    };
                    let unix_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    match session.handle_game_payload(&payload, unix_secs) {
                        Ok(replies) => {
                            note_phase(
                                session.phase(),
                                &mut last_phase,
                                &mut transitions,
                                &mut reached,
                                &mut playing_since,
                            );
                            for reply in replies {
                                raknet
                                    .queue_game_payload(reply, now_ms, &mut out)
                                    .map_err(|e| format!("cannot queue reply: {e}"))?;
                            }
                            // Authoritative spawn pose (M2: camera seed).
                            if let Some(position) = session.player_position() {
                                if !spawn_reported {
                                    println!("connect: StartGame spawn position {position:?}");
                                    spawn_reported = true;
                                }
                            }
                            // Streamed chunks (`IMPL-035`): decode payloads
                            // into full columns; failures are loud but not
                            // fatal (a real server may include shapes this
                            // build does not handle yet).
                            for chunk in session.take_chunks() {
                                chunks_received += 1;
                                let dimension = match chunk.dimension {
                                    0 => DimensionId::Overworld,
                                    1 => DimensionId::Nether,
                                    2 => DimensionId::End,
                                    other => {
                                        chunks_decode_failed += 1;
                                        println!(
                                            "connect: chunk ({}, {}) unknown dimension {other}",
                                            chunk.position[0], chunk.position[1]
                                        );
                                        continue;
                                    }
                                };
                                let streamable = !chunk.cache_enabled
                                    && chunk.sub_chunk_count
                                        != SUBCHUNK_REQUEST_MODE_LIMITLESS
                                    && chunk.sub_chunk_count != SUBCHUNK_REQUEST_MODE_LIMITED;
                                if !streamable {
                                    println!(
                                        "connect: chunk ({}, {}) deferred (cache/sentinel)",
                                        chunk.position[0], chunk.position[1]
                                    );
                                    continue;
                                }
                                match chunk_from_network_payload(
                                    chunk.sub_chunk_count as usize,
                                    ChunkPos::new(chunk.position[0], chunk.position[1]),
                                    dimension,
                                    &chunk.raw_payload,
                                ) {
                                    Ok(column) => {
                                        columns_decoded += 1;
                                        if columns_decoded <= 5 || columns_decoded % 50 == 0 {
                                            println!(
                                                "connect: chunk ({}, {}): {} subchunk(s), {} block entity(ies)",
                                                chunk.position[0],
                                                chunk.position[1],
                                                column.subchunks.len(),
                                                column.block_entities.len()
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        chunks_decode_failed += 1;
                                        println!(
                                            "connect: chunk ({}, {}) decode failed: {e}",
                                            chunk.position[0], chunk.position[1]
                                        );
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            failure = Some(format!("login session error: {e}"));
                            break;
                        }
                    }
                }
                SessionEvent::Disconnected(reason) => {
                    failure = Some(format!("server disconnected: {reason}"));
                    break;
                }
            }
        }
        if failure.is_some() {
            break;
        }
        match socket.recv_from(&mut buf) {
            Ok((n, _from)) => {
                received += 1;
                raknet
                    .handle_datagram(&buf[..n], now_ms, &mut out)
                    .map_err(|e| format!("bad datagram from {target}: {e}"))?;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                // Poll interval elapsed without traffic; retransmits ride
                // the tick above.
            }
            Err(e) => return Err(format!("recv from {target} failed: {e}")),
        }
        if reached == GameSessionPhase::Playing {
            reached_playing = true;
            if playing_since
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(config.connect_seconds))
            {
                break;
            }
        } else if started.elapsed() >= Duration::from_secs(HANDSHAKE_DEADLINE_SECS) {
            failure = Some(format!(
                "handshake timed out after {HANDSHAKE_DEADLINE_SECS}s in phase {reached:?}"
            ));
        }
    }

    // Best-effort clean disconnect so a live server logs a graceful exit.
    let now_ms = started.elapsed().as_millis() as u64;
    raknet.disconnect(now_ms, &mut out);
    let events = std::mem::take(&mut out);
    for event in events {
        if let SessionEvent::SendDatagram(datagram) = event {
            let _ = socket.send_to(&datagram, target);
        }
    }

    let elapsed = started.elapsed();
    println!(
        "connect: done in {:.1}s, reached {reached:?}, {} transition(s), \
         {sent} datagram(s) sent, {received} received, {chunks_received} chunk(s) \
         ({columns_decoded} decoded, {chunks_decode_failed} failed)",
        elapsed.as_secs_f64(),
        transitions.len()
    );
    if let Some(reason) = failure {
        if !reached_playing {
            return Err(reason);
        }
        println!("connect: post-spawn end of run: {reason}");
    }
    Ok(ConnectSummary {
        server: target,
        reached_playing,
        transitions,
        motd: Some(motd_line),
        datagrams_sent: sent,
        datagrams_received: received,
        chunks_received,
        columns_decoded,
        elapsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_guid_is_nonzero_and_varies() {
        let first = client_guid();
        assert_ne!(first, 0, "the derived GUID must never be zero");
        std::thread::sleep(Duration::from_millis(2));
        let second = client_guid();
        assert_ne!(first, second, "GUIDs must vary between connections");
    }

    #[test]
    fn phase_transitions_are_recorded_in_order() {
        let mut last = None;
        let mut transitions = Vec::new();
        let mut reached = GameSessionPhase::AwaitingStart;
        let mut playing_since = None;
        note_phase(
            GameSessionPhase::AwaitingStart,
            &mut last,
            &mut transitions,
            &mut reached,
            &mut playing_since,
        );
        // The same phase again is not a transition.
        note_phase(
            GameSessionPhase::AwaitingStart,
            &mut last,
            &mut transitions,
            &mut reached,
            &mut playing_since,
        );
        note_phase(
            GameSessionPhase::LoggingIn,
            &mut last,
            &mut transitions,
            &mut reached,
            &mut playing_since,
        );
        note_phase(
            GameSessionPhase::Playing,
            &mut last,
            &mut transitions,
            &mut reached,
            &mut playing_since,
        );
        assert_eq!(
            transitions,
            vec![
                "AwaitingStart".to_string(),
                "LoggingIn".to_string(),
                "Playing".to_string()
            ]
        );
        assert_eq!(reached, GameSessionPhase::Playing);
        assert!(playing_since.is_some(), "Playing starts the stay timer");
    }
}
