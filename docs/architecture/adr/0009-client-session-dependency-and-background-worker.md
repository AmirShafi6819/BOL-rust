# ADR-0009: Let `bol-client` Drive `bol-session` Through a Background Worker

- **Status:** Accepted
- **Date:** 2026-12-30

## Context

`M1-004` makes the live offline-mode Bedrock server connection reachable from
the desktop client (`bol-client --server host:port`). The connection driver
already exists in `bol-session::ClientConnection` (M1-001), including RakNet
transport, P-384 handshake, protocol-766 session state machine, resource-pack
download verification, timeouts, keepalive, and clean disconnect.

`bol-client` currently sits at Layer 5 and depends only on `bol-render`,
`bol-mesh`, `bol-world`, `bol-assets`, and `bol-core`; it has no networking
dependency. Its winit run loop must keep rendering frames while the
connection handshakes, downloads resource packs, waits for `StartGame`/spawn,
retries failures, or eventually disconnects. Blocking the winit main thread on
UDP polling, DNS resolution, or connection retries would freeze rendering and
input.

Duplicating socket/protocol logic in the client would split the network state
machine and violate the single headless session implementation. Introducing
an async runtime only for one UDP session would add a large dependency and a
second concurrency model to a crate that is deliberately single-threaded on
the main thread.

## Decision

1. Add `bol-session` to `bol-client`'s allowed workspace dependencies in
   `tools/layers.json`. `bol-client` stays Layer 5 and `bol-session` stays
   Layer 3, preserving strictly downward dependencies. No crate is promoted.
2. Keep all networking on a dedicated background thread inside `bol-client`
   (`server_connection` module). The worker owns `ClientConnection`; the winit
   main thread never blocks on socket polling, DNS resolution, or retries.
3. Communicate over `std::sync::mpsc` channels:
   - worker -> UI: structured connection/status updates (attempts, retry
     errors, `bol_session::ConnectionEvent`s, stop notification); each update
     also wakes the winit event loop through an `EventLoopProxy` user event;
   - UI -> worker: a shutdown command sent on window close, Escape, or fatal
     error.
4. On shutdown the worker calls `ClientConnection::disconnect()` (sending the
   RakNet `DisconnectionNotification`) before the client exits, and the client
   joins the worker so the disconnect is actually flushed.
5. Keep protocol/model/asset work out of this task: the client only logs
   lifecycle and resource-pack events and exposes `--server`/`--username` for
   explicit offline-mode servers (`online-mode=false`); it never silently
   falls back from future Microsoft authentication (ADR-0005). Pack persistence
   and `PackStack`/atlas consumption remain `M1-007`.
6. Add a non-default `test-support` feature to `bol-session` exposing a
   loopback fake Bedrock server (`bol_session::testing`) used only by
   integration tests. It contains no proprietary assets and is never enabled
   in production client builds.

## Consequences

- `bol-client` gains a direct dependency on `bol-session` (and through it, the
  already-compiled headless protocol/RakNet/auth stack), but remains the only
  windowed/GPU crate and keeps `bol-render` isolated from networking.
- Rendering stays responsive during connection setup, retries, and gameplay;
  status messages arrive on the main thread via winit user events.
- No async runtime, no `unsafe`, and no network logic duplicated in
  `bol-client`.
- The `bol-client` integration tests can exercise the real live driver over
  loopback UDP without adding protocol/auth/RakNet dependencies directly to
  the client crate; the fake server is gated behind `test-support`.
- Existing layering enforcement (`tools/check_layers.py`) remains strict; only
  the allowed-dependency list for `bol-client` changes.
