//! Run one offline session against an explicitly supplied test endpoint.
//! Usage: cargo run --locked -p bol-session --example check_session -- HOST:PORT NAME
//! No automatic retries. Do not use this with online-only servers.

use bol_session::{
    ClientConnection, ConnectionConfig, ConnectionEvent, GameSessionEvent, GameSessionPhase,
};
use std::time::{Duration, Instant};

#[derive(Default, Debug)]
struct Observation {
    transport: bool,
    settings: bool,
    login: bool,
    encryption: bool,
    packs: bool,
    stack: bool,
    start: bool,
    spawn: bool,
    downloaded: usize,
    chunks: usize,
}

impl Observation {
    fn record(&mut self, event: ConnectionEvent) {
        match event {
            ConnectionEvent::TransportConnected { .. } => self.transport = true,
            ConnectionEvent::Game(game) => match game {
                GameSessionEvent::NetworkSettings { .. } => self.settings = true,
                GameSessionEvent::EncryptionEnabled => self.encryption = true,
                GameSessionEvent::LoginSuccess => self.login = true,
                GameSessionEvent::ResourcePacksInfo { .. } => self.packs = true,
                GameSessionEvent::ResourcePackStack { .. } => self.stack = true,
                GameSessionEvent::ResourcePackDownloaded { .. } => self.downloaded += 1,
                GameSessionEvent::StartGame(_) => self.start = true,
                GameSessionEvent::PlayerSpawn => self.spawn = true,
                _ => {}
            },
            _ => {}
        }
    }

    fn complete(&self) -> bool {
        self.transport
            && self.settings
            && self.login
            && self.encryption
            && self.packs
            && self.stack
            && self.start
            && self.spawn
            && self.chunks > 0
    }
}

fn observe(client: &mut ClientConnection, hold: Duration) -> Result<Observation, String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut playing_since = None;
    let mut seen = Observation::default();
    loop {
        for event in client
            .poll(Duration::from_millis(25))
            .map_err(|e| format!("poll failed after {seen:?}: {e}"))?
        {
            seen.record(event);
        }
        seen.chunks += client.take_chunks().len();
        if client.is_disconnected() {
            return Err(format!("disconnected early: {seen:?}"));
        }
        if client.game_phase() == GameSessionPhase::Playing {
            if playing_since.get_or_insert_with(Instant::now).elapsed() >= hold {
                if !seen.complete() {
                    return Err(format!("missing required events: {seen:?}"));
                }
                return Ok(seen);
            }
        } else if playing_since.is_some() || Instant::now() >= deadline {
            return Err(format!("could not maintain Playing: {seen:?}"));
        }
    }
}

fn main() -> Result<(), String> {
    let [address, name]: [String; 2] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected HOST:PORT NAME")?;
    let mut client = ClientConnection::connect(ConnectionConfig::offline(address, name))
        .map_err(|e| e.to_string())?;
    let outcome = observe(&mut client, Duration::from_secs(30));
    client.disconnect();
    println!("30 seconds in Playing. {:?}", outcome?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_session::testing::FakeBedrockServer;

    #[test]
    fn loopback_observes_handshake_and_streamed_chunks() {
        let server = FakeBedrockServer::start_with_chunk(vec![1, 2, 3]).unwrap();
        let config = ConnectionConfig::offline(server.address().to_string(), "BolTester");
        let mut client = ClientConnection::connect(config).unwrap();
        let seen = observe(&mut client, Duration::from_millis(600));
        client.disconnect();
        assert_eq!(seen.unwrap().chunks, 1);
        assert!(server.join().unwrap().disconnect_notification_seen);
    }

    #[test]
    fn playing_alone_is_insufficient() {
        let mut seen = Observation::default();
        seen.record(ConnectionEvent::GamePhase(GameSessionPhase::Playing));
        assert!(!seen.complete());
    }
}
