# ADR 0011 — Local world authority and recovery

Proposed for M7. Decide before adding a local server.

## Context and options

[VERIFIED] The optional adapter in `crates/bol-world/src/storage.rs` supports local persistence. The client also has a remote session path in `crates/bol-client/src/server_connection.rs`. Neither is a complete simulation.

| Option | Benefits | Costs and failure modes |
| --- | --- | --- |
| Connect to an independently installed local server | Reuses the remote protocol and keeps storage in a separate process | Requires an external install, compatible version, separate lifecycle, and a way to confirm shutdown. An unavailable server prevents local play. |
| In-process authority on a worker thread | Offline use with no port, one owner of world writes, deterministic ticks | Requires independent simulation, generation, entity scheduling and recovery. Worker failure affects the whole client. |
| Separate Rust server process | Fault isolation and a reusable network boundary | Adds a second executable, version negotiation, process supervision and startup overhead before local simulation is usable. |

## Proposal

Prefer the worker for integrated offline worlds. Keep connection to a separately managed server as a user-selected multiplayer endpoint. Never redistribute game data or silently start external programs. Keep the world lock, simulation and storage handle on the worker. Use bounded command and snapshot queues, stable tick ordering and explicit acknowledgements. Render snapshots without opening a second writer.

Stage creation in a fresh sibling directory. Publish only after metadata and the initial database have been flushed and reopened successfully. Refuse an existing destination. Validate supported versions before opening for writes. Checkpoint dirty chunks, actors and tick state together where atomic writes are available. Journal metadata changes across file and database boundaries. On shutdown stop input, drain accepted commands and surface save failures before releasing the lock.

## Acceptance and consequences

[UNKNOWN] Crash recovery and deterministic generation remain open. Before enabling the menu, exercise interrupted creation, concurrent opens, disk full, damaged metadata, repeated save/reopen and independent dimension data on disposable worlds. Compare tick snapshots across reloads including queued block events, circuits and actor decisions. Measure stall time and memory with slow storage. Revisit process isolation if worker failures or save stalls affect presentation. This decision supplies no runtime server.
