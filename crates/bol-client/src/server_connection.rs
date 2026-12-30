//! Background worker driving the live offline-mode server connection.
//!
//! Per ADR-0009, the winit main thread never blocks on DNS resolution, UDP
//! polling, handshakes, retries, or disconnects. A worker thread owns
//! [`ClientConnection`], forwards [`ServerMessage`] values to the UI thread
//! through an `mpsc` channel, and wakes the winit event loop after each
//! message. On shutdown it calls [`ClientConnection::disconnect`] before the
//! worker exits so the RakNet `DisconnectionNotification` is actually sent.

use std::fmt;
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use bol_session::{
    ClientConnection, ConnectionConfig, ConnectionEvent, DownloadedResourcePack, GameSessionEvent,
};

/// Initial delay before retrying a failed connection attempt.
pub const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(250);
/// Maximum delay between connection attempts.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Maximum time one connected poll may block before checking for shutdown.
pub const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Status message emitted by the background server-connection worker.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    /// A new connection attempt is starting.
    Connecting {
        /// One-based attempt number (increases until transport connects).
        attempt: u32,
        /// Configured server endpoint (`host:port`).
        server: String,
        /// Offline-mode username sent in the login JWT.
        username: String,
    },
    /// A protocol or lifecycle event from the active connection.
    Event {
        /// Attempt number that produced the event.
        attempt: u32,
        /// Event emitted by `ClientConnection::poll`.
        event: ConnectionEvent,
    },
    /// Verified resource-pack archives collected from the session so the UI
    /// can cache them and rebuild the pack stack/terrain atlas.
    DownloadedPacks {
        /// Attempt number that downloaded the packs.
        attempt: u32,
        /// Verified pack archives in download order.
        packs: Vec<DownloadedResourcePack>,
    },
    /// An attempt failed before or during polling and a retry was scheduled.
    AttemptFailed {
        /// Attempt number that failed.
        attempt: u32,
        /// Human-readable failure reason.
        error: String,
        /// Delay before the next connection attempt.
        retry_in: Duration,
    },
    /// A live connection closed cleanly (peer/server disconnect or timeout)
    /// and the worker scheduled a reconnect.
    ReconnectScheduled {
        /// Attempt number whose connection closed.
        attempt: u32,
        /// Delay before the next connection attempt.
        retry_in: Duration,
    },
    /// Shutdown was requested; the worker is about to disconnect.
    ShuttingDown,
    /// The active connection was locally disconnected during shutdown.
    DisconnectedCleanly,
    /// The worker thread is exiting.
    Stopped,
}

/// Formats one worker message as a deterministic single-line client log.
#[must_use]
pub fn format_server_message(message: &ServerMessage) -> String {
    match message {
        ServerMessage::Connecting {
            attempt,
            server,
            username,
        } => format!(
            "bol-client: server: attempt {attempt} connecting to {server} as offline user \"{username}\""
        ),
        ServerMessage::Event { attempt, event } => format_connection_event(*attempt, event),
        ServerMessage::DownloadedPacks { attempt, packs } => {
            let summary = packs
                .iter()
                .map(|pack| format!("{} ({} bytes)", pack.pack_id, pack.data.len()))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "bol-client: server: [attempt {attempt}] delivered {} verified resource pack(s): {summary}",
                packs.len()
            )
        }
        ServerMessage::AttemptFailed {
            attempt,
            error,
            retry_in,
        } => format!(
            "bol-client: server: attempt {attempt} failed: {error}; retrying in {} ms",
            retry_in.as_millis()
        ),
        ServerMessage::ReconnectScheduled { attempt, retry_in } => format!(
            "bol-client: server: attempt {attempt} closed; reconnecting in {} ms",
            retry_in.as_millis()
        ),
        ServerMessage::ShuttingDown => "bol-client: server: shutting down connection".to_string(),
        ServerMessage::DisconnectedCleanly => {
            "bol-client: server: disconnected cleanly".to_string()
        }
        ServerMessage::Stopped => "bol-client: server: connection worker stopped".to_string(),
    }
}

fn format_connection_event(attempt: u32, event: &ConnectionEvent) -> String {
    match event {
        ConnectionEvent::TransportConnected { mtu } => {
            format!("bol-client: server: [attempt {attempt}] RakNet connected (MTU {mtu})")
        }
        ConnectionEvent::GamePhase(phase) => {
            format!("bol-client: server: [attempt {attempt}] phase -> {phase:?}")
        }
        ConnectionEvent::Game(event) => match event {
            GameSessionEvent::NetworkSettings {
                compression_threshold,
            } => format!(
                "bol-client: server: [attempt {attempt}] network settings \
                 (compression_threshold={compression_threshold})"
            ),
            GameSessionEvent::EncryptionEnabled => {
                format!("bol-client: server: [attempt {attempt}] encryption enabled")
            }
            GameSessionEvent::LoginSuccess => {
                format!("bol-client: server: [attempt {attempt}] login success")
            }
            GameSessionEvent::ResourcePacksInfo {
                texture_pack_required,
                pack_count,
            } => format!(
                "bol-client: server: [attempt {attempt}] resource packs info \
                 (required={texture_pack_required}, count={pack_count})"
            ),
            GameSessionEvent::ResourcePackDownloaded { pack_id, size } => format!(
                "bol-client: server: [attempt {attempt}] resource pack downloaded: \
                 {pack_id} ({size} bytes)"
            ),
            GameSessionEvent::ResourcePackStack { pack_count } => format!(
                "bol-client: server: [attempt {attempt}] resource pack stack \
                 (count={pack_count})"
            ),
            GameSessionEvent::StartGame(start_game) => format!(
                "bol-client: server: [attempt {attempt}] StartGame world=\"{}\" \
                 level_id=\"{}\" game_mode={} runtime_id={} spawn=({:.1}, {:.1}, {:.1})",
                start_game.world_name,
                start_game.level_id,
                start_game.player_game_mode,
                start_game.entity_runtime_id,
                start_game.player_position[0],
                start_game.player_position[1],
                start_game.player_position[2],
            ),
            GameSessionEvent::PlayerSpawn => {
                format!("bol-client: server: [attempt {attempt}] player spawned; now playing")
            }
        },
        ConnectionEvent::Disconnected { reason } => {
            format!("bol-client: server: [attempt {attempt}] disconnected: {reason}")
        }
    }
}

/// Handle to a running background server-connection worker.
pub struct ServerWorker {
    receiver: Receiver<ServerMessage>,
    shutdown: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl fmt::Debug for ServerWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerWorker")
            .field("running", &self.handle.is_some())
            .finish_non_exhaustive()
    }
}

impl ServerWorker {
    /// Spawns the background connection worker.
    ///
    /// `wake` is invoked after every queued message so the winit event loop
    /// can process it through `EventLoopProxy::send_event`.
    ///
    /// # Errors
    ///
    /// Returns the OS thread-spawn error.
    pub fn spawn(
        config: ConnectionConfig,
        wake: Box<dyn Fn() + Send + 'static>,
    ) -> io::Result<Self> {
        let (message_tx, message_rx) = mpsc::channel();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("bol-server-connection".to_string())
            .spawn(move || run_worker(config, message_tx, shutdown_rx, wake))?;
        Ok(Self {
            receiver: message_rx,
            shutdown: Some(shutdown_tx),
            handle: Some(handle),
        })
    }

    /// Pops the next queued worker message without blocking.
    #[must_use]
    pub fn try_recv(&self) -> Option<ServerMessage> {
        self.receiver.try_recv().ok()
    }

    /// Requests shutdown, waits for the worker to disconnect, and joins it.
    ///
    /// Calling this more than once is harmless.
    pub fn shutdown(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_worker(
    config: ConnectionConfig,
    messages: Sender<ServerMessage>,
    shutdown: Receiver<()>,
    wake: Box<dyn Fn() + Send + 'static>,
) {
    let mut attempt: u32 = 0;
    let mut retry_delay = INITIAL_RETRY_DELAY;
    loop {
        if shutdown_requested(&shutdown) {
            finish_shutdown(None, &messages, &wake);
            return;
        }
        attempt = attempt.saturating_add(1);
        if !send_message(
            &messages,
            &wake,
            ServerMessage::Connecting {
                attempt,
                server: config.server_address.clone(),
                username: config.username.clone(),
            },
        ) {
            return;
        }

        let mut connection = match ClientConnection::connect(config.clone()) {
            Ok(connection) => connection,
            Err(error) => {
                if !send_message(
                    &messages,
                    &wake,
                    ServerMessage::AttemptFailed {
                        attempt,
                        error: error.to_string(),
                        retry_in: retry_delay,
                    },
                ) {
                    return;
                }
                if wait_for_shutdown(&shutdown, retry_delay) {
                    finish_shutdown(None, &messages, &wake);
                    return;
                }
                retry_delay = next_retry_delay(retry_delay);
                continue;
            }
        };

        loop {
            if shutdown_requested(&shutdown) {
                finish_shutdown(Some(&mut connection), &messages, &wake);
                return;
            }
            match connection.poll(POLL_INTERVAL) {
                Ok(events) => {
                    let mut disconnected = connection.is_disconnected();
                    for event in events {
                        if matches!(event, ConnectionEvent::TransportConnected { .. }) {
                            retry_delay = INITIAL_RETRY_DELAY;
                        }
                        let is_disconnect = matches!(event, ConnectionEvent::Disconnected { .. });
                        if !send_message(&messages, &wake, ServerMessage::Event { attempt, event })
                        {
                            return;
                        }
                        if is_disconnect {
                            disconnected = true;
                        }
                    }
                    let packs = connection.take_downloaded_resource_packs();
                    if !packs.is_empty()
                        && !send_message(
                            &messages,
                            &wake,
                            ServerMessage::DownloadedPacks { attempt, packs },
                        )
                    {
                        return;
                    }
                    if disconnected {
                        let delay = retry_delay;
                        retry_delay = next_retry_delay(retry_delay);
                        if !send_message(
                            &messages,
                            &wake,
                            ServerMessage::ReconnectScheduled {
                                attempt,
                                retry_in: delay,
                            },
                        ) {
                            return;
                        }
                        if wait_for_shutdown(&shutdown, delay) {
                            finish_shutdown(None, &messages, &wake);
                            return;
                        }
                        break;
                    }
                }
                Err(error) => {
                    connection.disconnect();
                    let delay = retry_delay;
                    retry_delay = next_retry_delay(retry_delay);
                    if !send_message(
                        &messages,
                        &wake,
                        ServerMessage::AttemptFailed {
                            attempt,
                            error: error.to_string(),
                            retry_in: delay,
                        },
                    ) {
                        return;
                    }
                    if wait_for_shutdown(&shutdown, delay) {
                        finish_shutdown(None, &messages, &wake);
                        return;
                    }
                    break;
                }
            }
        }
    }
}

fn finish_shutdown(
    connection: Option<&mut ClientConnection>,
    messages: &Sender<ServerMessage>,
    wake: &(dyn Fn() + Send),
) {
    let _ = send_message(messages, wake, ServerMessage::ShuttingDown);
    if let Some(connection) = connection {
        connection.disconnect();
    }
    let _ = send_message(messages, wake, ServerMessage::DisconnectedCleanly);
    let _ = send_message(messages, wake, ServerMessage::Stopped);
}

fn send_message(
    messages: &Sender<ServerMessage>,
    wake: &(dyn Fn() + Send),
    message: ServerMessage,
) -> bool {
    if messages.send(message).is_err() {
        return false;
    }
    wake();
    true
}

fn shutdown_requested(shutdown: &Receiver<()>) -> bool {
    match shutdown.try_recv() {
        Ok(()) | Err(TryRecvError::Disconnected) => true,
        Err(TryRecvError::Empty) => false,
    }
}

fn wait_for_shutdown(shutdown: &Receiver<()>, delay: Duration) -> bool {
    match shutdown.recv_timeout(delay) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
        Err(RecvTimeoutError::Timeout) => false,
    }
}

fn next_retry_delay(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RETRY_DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn retry_delay_doubles_and_caps() {
        assert_eq!(INITIAL_RETRY_DELAY, Duration::from_millis(250));
        assert_eq!(
            next_retry_delay(INITIAL_RETRY_DELAY),
            Duration::from_millis(500)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(500)),
            Duration::from_secs(1)
        );
        assert_eq!(next_retry_delay(Duration::from_secs(4)), MAX_RETRY_DELAY);
        assert_eq!(next_retry_delay(MAX_RETRY_DELAY), MAX_RETRY_DELAY);
    }

    #[test]
    fn formats_worker_messages_and_protocol_events() {
        let connecting = ServerMessage::Connecting {
            attempt: 1,
            server: "127.0.0.1:19132".to_string(),
            username: "BolTester".to_string(),
        };
        assert_eq!(
            format_server_message(&connecting),
            "bol-client: server: attempt 1 connecting to 127.0.0.1:19132 as offline user \"BolTester\""
        );
        assert_eq!(
            format_server_message(&ServerMessage::Event {
                attempt: 2,
                event: ConnectionEvent::TransportConnected { mtu: 1400 },
            }),
            "bol-client: server: [attempt 2] RakNet connected (MTU 1400)"
        );
        assert_eq!(
            format_server_message(&ServerMessage::AttemptFailed {
                attempt: 3,
                error: "resolution failed".to_string(),
                retry_in: Duration::from_millis(500),
            }),
            "bol-client: server: attempt 3 failed: resolution failed; retrying in 500 ms"
        );
        let packs = ServerMessage::DownloadedPacks {
            attempt: 2,
            packs: vec![DownloadedResourcePack {
                pack_id: "pack-a".to_string(),
                version: "1.0.0".to_string(),
                content_key: String::new(),
                pack_type: 6,
                data: vec![1, 2, 3],
            }],
        };
        assert_eq!(
            format_server_message(&packs),
            "bol-client: server: [attempt 2] delivered 1 verified resource pack(s): pack-a (3 bytes)"
        );
        assert_eq!(
            format_server_message(&ServerMessage::ShuttingDown),
            "bol-client: server: shutting down connection"
        );
        assert_eq!(
            format_server_message(&ServerMessage::DisconnectedCleanly),
            "bol-client: server: disconnected cleanly"
        );
    }

    #[test]
    fn worker_reports_failures_retries_and_stops_on_shutdown() {
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let config = ConnectionConfig::offline("127.0.0.1:notaport", "RetryTester");
        let mut worker = ServerWorker::spawn(
            config,
            Box::new(move || {
                let _ = wake_tx.send(());
            }),
        )
        .expect("spawn worker");

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut messages = Vec::new();
        let mut saw_second_attempt = false;
        while Instant::now() < deadline && !saw_second_attempt {
            while let Some(message) = worker.try_recv() {
                if matches!(message, ServerMessage::Connecting { attempt: 2, .. }) {
                    saw_second_attempt = true;
                }
                messages.push(message);
            }
            if !saw_second_attempt {
                let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            }
        }
        assert!(
            saw_second_attempt,
            "worker did not retry within deadline; messages: {messages:?}"
        );
        assert!(messages.iter().any(|message| matches!(
            message,
            ServerMessage::AttemptFailed {
                attempt: 1,
                retry_in,
                ..
            } if *retry_in == INITIAL_RETRY_DELAY
        )));

        worker.shutdown();
        while let Some(message) = worker.try_recv() {
            messages.push(message);
        }
        assert!(messages.contains(&ServerMessage::ShuttingDown));
        assert!(messages.contains(&ServerMessage::Stopped));
    }
}
