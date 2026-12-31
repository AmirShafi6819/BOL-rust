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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{
    self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError, sync_channel,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use bol_session::{
    AuthError, AuthTitle, ClientConnection, ConnectionConfig, ConnectionEvent, DeviceCodePrompt,
    DownloadedResourcePack, GameSessionEvent, GameSessionPhase, LevelChunk, OnlineAuthMaterial,
    OnlineAuthenticator, TargetVersion,
};

/// Initial delay before retrying a failed connection attempt.
pub const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(250);
/// Maximum delay between connection attempts.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Maximum time one connected poll may block before checking for shutdown.
pub const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Maximum queued outbound commands from the UI thread (bounded memory).
pub const MAX_PENDING_COMMANDS: usize = 64;
/// Maximum commands applied in one connected loop iteration before polling.
pub const MAX_COMMANDS_PER_ITERATION: usize = 16;
/// Maximum packets accepted in one [`ServerCommand::SendPackets`] batch.
pub const MAX_PACKETS_PER_COMMAND: usize = 64;

/// Outbound command sent from the UI thread to the connection worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerCommand {
    /// Wrap and send these serialized protocol packets on the active
    /// connection (only while the session is in [`GameSessionPhase::Playing`]).
    SendPackets(Vec<Vec<u8>>),
}

/// Status message emitted by the background server-connection worker.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    /// A new offline connection attempt is starting.
    Connecting {
        /// One-based attempt number (increases until transport connects).
        attempt: u32,
        /// Configured server endpoint (`host:port`).
        server: String,
        /// Offline-mode username sent in the login JWT.
        username: String,
    },
    /// Online mode is starting Microsoft/Xbox Live sign-in for the server.
    Authenticating {
        /// Configured server endpoint (`host:port`).
        server: String,
    },
    /// Device-code prompt emitted by the background authentication worker.
    AuthPrompt(DeviceCodePrompt),
    /// Online authentication failed; the worker stopped without offline fallback.
    AuthFailed {
        /// Human-readable failure reason (never contains credentials).
        error: String,
    },
    /// A new authenticated online connection attempt is starting.
    OnlineConnecting {
        /// One-based attempt number (increases until transport connects).
        attempt: u32,
        /// Configured server endpoint (`host:port`).
        server: String,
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
    /// Streamed `LevelChunk` packets drained from the session so the UI can
    /// assemble world columns (bounded by the session queue limits).
    Chunks {
        /// Attempt number that received the chunks.
        attempt: u32,
        /// Streamed chunk packets in receive order.
        chunks: Vec<LevelChunk>,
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
        ServerMessage::Authenticating { server } => {
            format!("bol-client: auth: authenticating with Microsoft/Xbox Live for {server}")
        }
        ServerMessage::AuthPrompt(prompt) => {
            let mut line = format!(
                "bol-client: auth: open {} and enter code {} (expires in {}s)",
                prompt.verification_uri, prompt.user_code, prompt.expires_in_secs
            );
            if let Some(message) = prompt.message.as_deref() {
                let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
                if !message.is_empty() {
                    line.push_str("; ");
                    line.push_str(&message);
                }
            }
            line
        }
        ServerMessage::AuthFailed { error } => {
            format!("bol-client: auth: sign-in failed: {error}; offline fallback disabled")
        }
        ServerMessage::OnlineConnecting { attempt, server } => format!(
            "bol-client: server: attempt {attempt} connecting to {server} as Microsoft/Xbox Live online user"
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
        ServerMessage::Chunks { attempt, chunks } => {
            let payload_bytes: usize = chunks.iter().map(|chunk| chunk.raw_payload.len()).sum();
            format!(
                "bol-client: server: [attempt {attempt}] received {} chunk packet(s) ({payload_bytes} payload bytes)",
                chunks.len()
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
            GameSessionEvent::UpdateBlock(update) => format!(
                "bol-client: server: [attempt {attempt}] UpdateBlock ({}, {}, {}) -> runtime_id {}",
                update.position.x,
                update.position.y,
                update.position.z,
                update.new_block_runtime_id
            ),
            GameSessionEvent::SetTime(time) => {
                format!("bol-client: server: [attempt {attempt}] SetTime {time}")
            }
            GameSessionEvent::MovePlayer(movement) => format!(
                "move player runtime_id={} mode={:?}",
                movement.entity_runtime_id, movement.mode
            ),
            GameSessionEvent::CorrectPlayerMovePrediction(correction) => format!(
                "bol-client: server: [attempt {attempt}] move correction to ({:.2}, {:.2}, {:.2}) tick {}",
                correction.position[0],
                correction.position[1],
                correction.position[2],
                correction.tick
            ),
            GameSessionEvent::Text(text) => format!(
                "bol-client: server: [attempt {attempt}] text ({:?}): {}",
                text.text_type,
                log_excerpt(&text.message, 120)
            ),
            GameSessionEvent::ContainerOpen(open) => format!(
                "bol-client: server: [attempt {attempt}] ContainerOpen window={} type={} pos=({}, {}, {})",
                open.window_id,
                open.container_type,
                open.container_position.x,
                open.container_position.y,
                open.container_position.z
            ),
            GameSessionEvent::ContainerClose(close) => format!(
                "bol-client: server: [attempt {attempt}] ContainerClose window={} type={}",
                close.window_id, close.container_type
            ),
            GameSessionEvent::SetTitle(title) => format!(
                "bol-client: server: [attempt {attempt}] SetTitle action={} text={}",
                title.action_type,
                log_excerpt(&title.text, 120)
            ),
            GameSessionEvent::ModalFormRequest(form) => format!(
                "bol-client: server: [attempt {attempt}] ModalFormRequest id={} ({} JSON bytes)",
                form.form_id,
                form.form_data.len()
            ),
            GameSessionEvent::ToastRequest(toast) => format!(
                "bol-client: server: [attempt {attempt}] ToastRequest title={} message={}",
                log_excerpt(&toast.title, 60),
                log_excerpt(&toast.message, 120)
            ),
            GameSessionEvent::InventoryContent(content) => format!(
                "bol-client: server: [attempt {attempt}] InventoryContent window={} slots={}",
                content.window_id,
                content.items.len()
            ),
            GameSessionEvent::InventorySlot(slot) => format!(
                "bol-client: server: [attempt {attempt}] InventorySlot window={} slot={}",
                slot.window_id, slot.inventory_slot
            ),
            GameSessionEvent::ContainerSetData(data) => format!(
                "bol-client: server: [attempt {attempt}] ContainerSetData window={} property={} value={}",
                data.window_id, data.property, data.value
            ),
            GameSessionEvent::CraftingData(recipes) => format!(
                "bol-client: server: [attempt {attempt}] CraftingData recipes={}",
                recipes.recipes_with_type_ids.len()
            ),
            GameSessionEvent::ItemStackResponse(response) => format!(
                "bol-client: server: [attempt {attempt}] ItemStackResponse entries={}",
                response.responses.len()
            ),
            GameSessionEvent::CommandOutput(output) => format!(
                "bol-client: server: [attempt {attempt}] CommandOutput origin={} type={} success={} messages={}",
                output.origin.origin,
                output.output_type,
                output.success_count,
                output.output_messages.len()
            ),
        },
        ConnectionEvent::Disconnected { reason } => {
            format!("bol-client: server: [attempt {attempt}] disconnected: {reason}")
        }
    }
}

fn log_excerpt(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut excerpt: String = chars
        .by_ref()
        .take(max_chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        excerpt.push_str("...");
    }
    excerpt
}

/// Discards every queued outbound command (used on reconnect attempts and
/// whenever the active connection is not yet in the playing phase).
fn discard_pending_commands(commands: &Receiver<ServerCommand>) {
    while commands.try_recv().is_ok() {}
}

type OnlineAuthRunner = Box<
    dyn FnOnce(
            Arc<AtomicBool>,
            &mut dyn FnMut(&DeviceCodePrompt),
        ) -> Result<OnlineAuthMaterial, AuthError>
        + Send,
>;

/// Handle to a running background server-connection worker.
pub struct ServerWorker {
    receiver: Receiver<ServerMessage>,
    commands: SyncSender<ServerCommand>,
    shutdown: Option<Sender<()>>,
    cancel_auth: Arc<AtomicBool>,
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
        let (command_tx, command_rx) = sync_channel(MAX_PENDING_COMMANDS);
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let cancel_auth = Arc::new(AtomicBool::new(false));
        let handle = thread::Builder::new()
            .name("bol-server-connection".to_string())
            .spawn(move || {
                run_connection_loop(config, message_tx, command_rx, shutdown_rx, wake);
            })?;
        Ok(Self {
            receiver: message_rx,
            commands: command_tx,
            shutdown: Some(shutdown_tx),
            cancel_auth,
            handle: Some(handle),
        })
    }

    /// Spawns a background worker that authenticates with Microsoft/Xbox Live
    /// using the device-code flow (or cached Secret Service refresh token),
    /// then connects to `server_address` in online mode.
    ///
    /// Device-code prompts are forwarded as [`ServerMessage::AuthPrompt`].
    /// Authentication failures stop the worker with
    /// [`ServerMessage::AuthFailed`]; it never falls back to offline mode.
    ///
    /// # Errors
    ///
    /// Returns the OS thread-spawn error.
    pub fn spawn_online(
        server_address: impl Into<String>,
        title: AuthTitle,
        wake: Box<dyn Fn() + Send + 'static>,
    ) -> io::Result<Self> {
        let server_address = server_address.into();
        let auth_server = server_address.clone();
        let authenticate: OnlineAuthRunner = Box::new(move |cancelled, on_prompt| {
            let authenticator = OnlineAuthenticator::with_production(title, cancelled);
            authenticator.sign_in(&auth_server, TargetVersion::V1_21_51, "en_US", on_prompt)
        });
        Self::spawn_online_with(server_address, authenticate, wake)
    }

    fn spawn_online_with(
        server_address: String,
        authenticate: OnlineAuthRunner,
        wake: Box<dyn Fn() + Send + 'static>,
    ) -> io::Result<Self> {
        let (message_tx, message_rx) = mpsc::channel();
        let (command_tx, command_rx) = sync_channel(MAX_PENDING_COMMANDS);
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let cancel_auth = Arc::new(AtomicBool::new(false));
        let cancel_for_worker = cancel_auth.clone();
        let handle = thread::Builder::new()
            .name("bol-server-connection".to_string())
            .spawn(move || {
                run_online_worker(
                    server_address,
                    authenticate,
                    cancel_for_worker,
                    message_tx,
                    command_rx,
                    shutdown_rx,
                    wake,
                );
            })?;
        Ok(Self {
            receiver: message_rx,
            commands: command_tx,
            shutdown: Some(shutdown_tx),
            cancel_auth,
            handle: Some(handle),
        })
    }

    /// Pops the next queued worker message without blocking.
    #[must_use]
    pub fn try_recv(&self) -> Option<ServerMessage> {
        self.receiver.try_recv().ok()
    }

    /// Queues outbound protocol packets for the active connection without
    /// blocking. Returns `false` when the bounded command queue is full,
    /// the worker has stopped, or the packet list violates framing limits.
    /// Queued commands observed outside the playing phase are discarded.
    pub fn send_packets(&self, packets: Vec<Vec<u8>>) -> bool {
        if packets.is_empty() || packets.len() > MAX_PACKETS_PER_COMMAND {
            return false;
        }
        let mut remaining = bol_protocol::compression::DEFAULT_MAX_DECOMPRESSED_BYTES;
        for packet in &packets {
            if packet.is_empty() || packet.len() > bol_protocol::batch::DEFAULT_MAX_PACKET_BYTES {
                return false;
            }
            let prefix = (usize::BITS - packet.len().leading_zeros()).div_ceil(7) as usize;
            let Some(left) = remaining.checked_sub(packet.len() + prefix) else {
                return false;
            };
            remaining = left;
        }
        match self.commands.try_send(ServerCommand::SendPackets(packets)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Requests shutdown, waits for the worker to disconnect, and joins it.
    ///
    /// Calling this more than once is harmless.
    pub fn shutdown(&mut self) {
        self.cancel_auth.store(true, Ordering::SeqCst);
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

fn run_online_worker(
    server_address: String,
    authenticate: OnlineAuthRunner,
    cancel_auth: Arc<AtomicBool>,
    messages: Sender<ServerMessage>,
    commands: Receiver<ServerCommand>,
    shutdown: Receiver<()>,
    wake: Box<dyn Fn() + Send + 'static>,
) {
    if shutdown_requested(&shutdown) {
        finish_auth_shutdown(&messages, &wake);
        return;
    }
    if !send_message(
        &messages,
        &wake,
        ServerMessage::Authenticating {
            server: server_address.clone(),
        },
    ) {
        return;
    }
    let mut on_prompt = |prompt: &DeviceCodePrompt| {
        let _ = send_message(&messages, &wake, ServerMessage::AuthPrompt(prompt.clone()));
    };
    match authenticate(cancel_auth, &mut on_prompt) {
        Ok(material) => {
            let config = match ConnectionConfig::online(
                server_address,
                material.credentials,
                material.keypair,
                material.device_id,
            ) {
                Ok(config) => config,
                Err(error) => {
                    let _ = send_message(
                        &messages,
                        &wake,
                        ServerMessage::AuthFailed {
                            error: error.to_string(),
                        },
                    );
                    let _ = send_message(&messages, &wake, ServerMessage::Stopped);
                    return;
                }
            };
            run_connection_loop(config, messages, commands, shutdown, wake);
        }
        Err(AuthError::Cancelled) => finish_auth_shutdown(&messages, &wake),
        Err(error) => {
            let _ = send_message(
                &messages,
                &wake,
                ServerMessage::AuthFailed {
                    error: error.to_string(),
                },
            );
            let _ = send_message(&messages, &wake, ServerMessage::Stopped);
        }
    }
}

fn finish_auth_shutdown(messages: &Sender<ServerMessage>, wake: &(dyn Fn() + Send)) {
    let _ = send_message(messages, wake, ServerMessage::ShuttingDown);
    let _ = send_message(messages, wake, ServerMessage::Stopped);
}

fn connecting_message(config: &ConnectionConfig, attempt: u32) -> ServerMessage {
    if config.is_online() {
        ServerMessage::OnlineConnecting {
            attempt,
            server: config.server_address.clone(),
        }
    } else {
        ServerMessage::Connecting {
            attempt,
            server: config.server_address.clone(),
            username: config.username.clone(),
        }
    }
}

fn run_connection_loop(
    config: ConnectionConfig,
    messages: Sender<ServerMessage>,
    commands: Receiver<ServerCommand>,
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
        // Stale commands queued for a previous attempt must never be sent on
        // a new connection.
        discard_pending_commands(&commands);
        attempt = attempt.saturating_add(1);
        if !send_message(&messages, &wake, connecting_message(&config, attempt)) {
            return;
        }

        let mut connection = match ClientConnection::connect(config.clone()) {
            Ok(connection) => connection,
            Err(error) => {
                discard_pending_commands(&commands);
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
            if let Some(error) = apply_connection_commands(&mut connection, &commands) {
                discard_pending_commands(&commands);
                connection.disconnect();
                let delay = retry_delay;
                retry_delay = next_retry_delay(retry_delay);
                if !send_message(
                    &messages,
                    &wake,
                    ServerMessage::AttemptFailed {
                        attempt,
                        error,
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
                    let chunks = connection.take_chunks();
                    if !chunks.is_empty()
                        && !send_message(
                            &messages,
                            &wake,
                            ServerMessage::Chunks { attempt, chunks },
                        )
                    {
                        return;
                    }
                    if disconnected {
                        discard_pending_commands(&commands);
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
                    discard_pending_commands(&commands);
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

/// Applies at most [`MAX_COMMANDS_PER_ITERATION`] queued outbound commands.
/// Commands are discarded while the session is not yet in
/// [`GameSessionPhase::Playing`]. Returns the first send error as a
/// human-readable string so the caller can reconnect.
fn apply_connection_commands(
    connection: &mut ClientConnection,
    commands: &Receiver<ServerCommand>,
) -> Option<String> {
    if connection.game_phase() != GameSessionPhase::Playing {
        discard_pending_commands(commands);
        return None;
    }
    for _ in 0..MAX_COMMANDS_PER_ITERATION {
        let command = match commands.try_recv() {
            Ok(command) => command,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        };
        match command {
            ServerCommand::SendPackets(packets) => {
                let refs: Vec<&[u8]> = packets.iter().map(Vec::as_slice).collect();
                if let Err(error) = connection.send_packets(&refs) {
                    return Some(error.to_string());
                }
            }
        }
    }
    None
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
    use bol_protocol::{TextPacket, TextType, UBlockPos, UpdateBlock};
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
        let prompt = DeviceCodePrompt {
            user_code: "ABCD-EFGH".to_string(),
            verification_uri: "https://microsoft.com/link".to_string(),
            message: Some("Open the link\nand enter the code".to_string()),
            expires_in_secs: 900,
        };
        assert_eq!(
            format_server_message(&ServerMessage::Authenticating {
                server: "127.0.0.1:19132".to_string(),
            }),
            "bol-client: auth: authenticating with Microsoft/Xbox Live for 127.0.0.1:19132"
        );
        assert_eq!(
            format_server_message(&ServerMessage::AuthPrompt(prompt)),
            "bol-client: auth: open https://microsoft.com/link and enter code ABCD-EFGH (expires in 900s); Open the link and enter the code"
        );
        assert_eq!(
            format_server_message(&ServerMessage::AuthFailed {
                error: "OAuth error: authorization_declined (user denied)".to_string(),
            }),
            "bol-client: auth: sign-in failed: OAuth error: authorization_declined (user denied); offline fallback disabled"
        );
        assert_eq!(
            format_server_message(&ServerMessage::OnlineConnecting {
                attempt: 1,
                server: "127.0.0.1:19132".to_string(),
            }),
            "bol-client: server: attempt 1 connecting to 127.0.0.1:19132 as Microsoft/Xbox Live online user"
        );
        let chunk_message = ServerMessage::Chunks {
            attempt: 2,
            chunks: vec![LevelChunk {
                position: [1, -2],
                dimension: 0,
                sub_chunk_count: 1,
                highest_sub_chunk: None,
                cache_enabled: false,
                blob_hashes: Vec::new(),
                raw_payload: vec![0xAA, 0xBB, 0xCC],
            }],
        };
        assert_eq!(
            format_server_message(&chunk_message),
            "bol-client: server: [attempt 2] received 1 chunk packet(s) (3 payload bytes)"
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
    fn formats_gameplay_events_and_excerpts() {
        let update = format_server_message(&ServerMessage::Event {
            attempt: 3,
            event: ConnectionEvent::Game(GameSessionEvent::UpdateBlock(Box::new(UpdateBlock {
                position: UBlockPos::new(4, 65, -6),
                new_block_runtime_id: 17,
                flags: 0,
                layer: 0,
            }))),
        });
        assert_eq!(
            update,
            "bol-client: server: [attempt 3] UpdateBlock (4, 65, -6) -> runtime_id 17"
        );
        let time = format_server_message(&ServerMessage::Event {
            attempt: 1,
            event: ConnectionEvent::Game(GameSessionEvent::SetTime(6000)),
        });
        assert_eq!(time, "bol-client: server: [attempt 1] SetTime 6000");
        let text = format_server_message(&ServerMessage::Event {
            attempt: 1,
            event: ConnectionEvent::Game(GameSessionEvent::Text(Box::new(TextPacket {
                text_type: TextType::Raw,
                needs_translation: false,
                source_name: String::new(),
                message: "x".repeat(200),
                parameters: Vec::new(),
                xuid: String::new(),
                platform_chat_id: String::new(),
                filtered_message: String::new(),
            }))),
        });
        assert!(text.ends_with(&format!("{}...", "x".repeat(120))));
        assert!(!text.contains(&"x".repeat(121)));
        assert_eq!(log_excerpt("abc", 3), "abc");
        assert_eq!(log_excerpt("星\n星x", 3), "星 星...");
        assert_eq!(log_excerpt("abcd", 3), "abc...");
    }

    #[test]
    fn send_packets_enforces_batch_bounds_and_queue_capacity() {
        let config = ConnectionConfig::offline("127.0.0.1:notaport", "QueueTester");
        let worker = ServerWorker::spawn(config, Box::new(|| {})).expect("spawn worker");
        assert!(!worker.send_packets(Vec::new()));
        assert!(!worker.send_packets(vec![vec![]]));
        assert!(!worker.send_packets(vec![vec![
            0;
            bol_protocol::batch::DEFAULT_MAX_PACKET_BYTES + 1
        ]]));
        let too_many = vec![vec![0u8; 1]; MAX_PACKETS_PER_COMMAND + 1];
        assert!(!worker.send_packets(too_many));
        // A single valid batch is accepted while the worker is running.
        assert!(worker.send_packets(vec![vec![1, 2, 3]]));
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

    #[test]
    fn online_worker_prompts_and_cancels_on_shutdown() {
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let prompt = DeviceCodePrompt {
            user_code: "ABCD-EFGH".to_string(),
            verification_uri: "https://microsoft.com/link".to_string(),
            message: Some("Device code prompt".to_string()),
            expires_in_secs: 900,
        };
        let prompt_for_auth = prompt.clone();
        let authenticate: OnlineAuthRunner = Box::new(move |cancelled, on_prompt| {
            on_prompt(&prompt_for_auth);
            while !cancelled.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(AuthError::Cancelled)
        });
        let mut worker = ServerWorker::spawn_online_with(
            "127.0.0.1:19132".to_string(),
            authenticate,
            Box::new(move || {
                let _ = wake_tx.send(());
            }),
        )
        .expect("spawn online worker");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut messages = Vec::new();
        let mut saw_prompt = false;
        while Instant::now() < deadline && !saw_prompt {
            while let Some(message) = worker.try_recv() {
                if matches!(&message, ServerMessage::AuthPrompt(received) if *received == prompt) {
                    saw_prompt = true;
                }
                messages.push(message);
            }
            if !saw_prompt {
                let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            }
        }
        assert!(saw_prompt, "auth prompt missing from {messages:?}");
        assert!(messages.iter().any(|message| matches!(
            message,
            ServerMessage::Authenticating { server } if server == "127.0.0.1:19132"
        )));

        let started = Instant::now();
        worker.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "shutdown blocked while waiting for authentication"
        );
        while let Some(message) = worker.try_recv() {
            messages.push(message);
        }
        assert!(messages.contains(&ServerMessage::ShuttingDown));
        assert!(messages.contains(&ServerMessage::Stopped));
        assert!(!messages.iter().any(|message| matches!(
            message,
            ServerMessage::Connecting { .. }
                | ServerMessage::OnlineConnecting { .. }
                | ServerMessage::AttemptFailed { .. }
        )));
    }

    #[test]
    fn online_auth_failure_stops_without_offline_fallback() {
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let authenticate: OnlineAuthRunner = Box::new(|_cancelled, _on_prompt| {
            Err(AuthError::OAuth {
                code: "authorization_declined".to_string(),
                description: "user denied".to_string(),
            })
        });
        let mut worker = ServerWorker::spawn_online_with(
            "127.0.0.1:19132".to_string(),
            authenticate,
            Box::new(move || {
                let _ = wake_tx.send(());
            }),
        )
        .expect("spawn online worker");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut messages = Vec::new();
        while Instant::now() < deadline
            && !messages
                .iter()
                .any(|message| matches!(message, ServerMessage::Stopped))
        {
            while let Some(message) = worker.try_recv() {
                messages.push(message);
            }
            if !messages
                .iter()
                .any(|message| matches!(message, ServerMessage::Stopped))
            {
                let _ = wake_rx.recv_timeout(Duration::from_millis(50));
            }
        }
        assert!(
            messages.iter().any(|message| matches!(
                message,
                ServerMessage::AuthFailed { error } if error.contains("authorization_declined")
            )),
            "missing typed auth failure in {messages:?}"
        );
        assert!(messages.contains(&ServerMessage::Stopped));
        assert!(!messages.iter().any(|message| matches!(
            message,
            ServerMessage::Connecting { .. }
                | ServerMessage::OnlineConnecting { .. }
                | ServerMessage::AttemptFailed { .. }
        )));
        worker.shutdown();
    }
}
