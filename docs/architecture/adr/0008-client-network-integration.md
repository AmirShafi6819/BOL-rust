# ADR-0008: Client Network Integration (Headless `--server` Connect Mode)

- **Status:** Accepted
- **Date:** 2026-12-30

## Context

Mission M1 requires the client binary to connect to a real Bedrock Dedicated
Server (RakNet, login, encryption, resource packs, StartGame, stay connected).
The network stack already exists as clean-room, Sans-I/O crates: `bol-raknet`
(v11 transport, `EV-002`/`EV-003`), `bol-protocol` (protocol-`766` framing,
compression, encryption), `bol-auth` (offline + Microsoft flows, ADR-0005),
and `bol-session` (the integrated login state machine, RakNet-connected ->
`Playing`). None of it was reachable from the client binary: `tools/layers.json`
restricted `bol-client` (layer 5) to `bol-render`/`bol-mesh`/`bol-world`/
`bol-assets`/`bol-core`, and the only mode was the windowed demo path.

## Decision

1. **Layer expansion, downward-only.** `bol-client` gains direct dependencies
   on `bol-raknet` (layer 1), `bol-auth` (layer 1), and `bol-session`
   (layer 2). All edges point down the layer graph (client consumes network
   services; no network crate ever depends on the client), keeping the graph
   acyclic; `tools/check_layers.py` now guards these edges.
2. **Headless connect mode first.** `bol-client::connect` drives a real UDP
   socket through `ClientSession` events and `GameClientSession` payloads in
   its own module, selected by `--server ADDR` (`--user`, `--connect-seconds`).
   It prints a phase transcript (`AwaitingNetworkSettings` -> `LoggingIn` ->
   `NegotiatingPacks` -> `Spawning` -> `Playing`), stays connected for the
   requested duration, disconnects cleanly, and exits nonzero on any failure.
   The windowed demo path (`app::run`) is untouched until M2 merges streamed
   server chunks into the renderer.
3. **Offline-first, explicit only.** Per ADR-0005, offline identity
   (`SessionKeyPair::generate` + offline chain JWT) is used now; the
   Microsoft provider plugs into the same session later and never silently
   falls back from online auth.
4. **The Sans-I/O cores stay socket-free.** UDP ownership lives only in the
   client integration (plus `bol-raknet::udp` helpers), so the state machines
   remain headless-testable and reusable by `bol-cli` tooling.

## Consequences

- M1 verification against a live BDS needs a server the user controls (the
  dev sandbox cannot download one); until then the transcript plus the
  crates' loopback/session tests are the automated evidence, and live-BDS
  runs are recorded as blocked in the evidence ledger.
- `bol-cli` (layer 3, `bol-raknet` allowed) remains a diagnostics peer; any
  future server-side test peer must live below the client layer.
