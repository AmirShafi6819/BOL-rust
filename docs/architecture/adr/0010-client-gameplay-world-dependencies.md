# ADR-0010: Client gameplay and world dependencies for M3/M4

- **Status:** Accepted
- **Date:** 2026-12-31

## Context

The desktop client (`bol-client`, layer 5) previously depended on the renderer,
mesh, world, assets, core, and session crates. Delivering the M3 movement and
M4 gameplay milestones requires direct access to existing workspace crates and
codecs:

- **Movement/collision (M3-001):** `bol-physics::PlayerController` and its
  `BlockWorld` trait need client-side world queries (solidity, water, ladders,
  collision AABBs) and server `CorrectPlayerMovePrediction` corrections.
- **Server world queries (M3/M4):** `ServerWorldView` reads decoded columns from
  `ServerChunkStore` and needs block names, runtime IDs, air IDs, and state
  parsing from `bol-nbt` to serve physics and raycasts without coupling
  `bol-physics` to the world storage crate.
- **Gameplay protocol/state (M4):** `bol-protocol` provides the verified
  `InventoryTransaction` (`0x1E`), `CommandRequest` (`0x4D`), `CommandOutput`
  (`0x4F`), `PlayerAuthInput` (`0x90`), and existing inventory/recipe/form
  codecs that `bol-client::gameplay` consumes directly; `serde_json` parses
  modal-form JSON bodies for classification and responses.
- **World mutation (M3/M4):** local block-break/place prediction and server
  `UpdateBlock` application must mutate decoded `PalettedStorage` layers in
  `ServerChunkStore`, including palette growth and bit-width widening.

No new protocol or rendering behavior is defined by this ADR; all protocol
codecs and physics logic live in their respective lower-layer crates.

## Decision

1. Add `bol-physics`, `bol-protocol`, `bol-nbt`, and `serde_json` to
   `bol-client`'s dependencies (workspace path deps for the first three;
   `serde_json = "1"` for forms). `bol-client` stays layer 5; all dependencies
   are same-or-lower layer in `tools/layers.json`, verified by
   `tools/check_layers.py`.
2. Keep physics generic: `bol-physics` exposes `BlockWorld` and never depends
   on `bol-client`/`bol-world` storage. `bol-client::server_scene::ServerWorldView`
   implements `BlockWorld` over the bounded `ServerChunkStore` and resolves
   block names through `block_registry::BlockVisuals`.
3. Keep protocol codecs in `bol-protocol`: `inventory_transaction.rs` (full
   `InventoryTransaction`/`InventoryTransactionData`/`InventoryAction`/
   `UseItem`/`UseItemOnEntity`/`ReleaseItem` + `LegacySetItemSlot`) and
   `command.rs` (`CommandRequest`/`CommandOutput`/`CommandOrigin`). The codecs
   are pinned to `Sandertv/gophertunnel@e181313e71` and re-use main's existing
   `ItemStackWrapper` (`ItemInstance`) and error types; no duplicate inventory
   or recipe codecs are added.
4. `bol-session` re-exports/emits the new S->C session events only in
   `Spawning`/`Playing`; `bol-client` never adds a duplicate server
   `LevelChunk` event (main already delivers chunks via `take_chunks`).
5. Client gameplay state (`gameplay.rs`) produces ready-to-send packets;
   network commands flow through a bounded `sync_channel` on the existing
   background worker and are only drained/sent while the session phase is
   `Playing` (commands are discarded on non-playing phases, send failures, or
   reconnect attempts). `PlayerAuthInput` is sent at 20 TPS from the client
   tick loop using Bedrock degrees/units, with conditional gate flags rejected
   by the encoder.
6. Server chunk mutations (`UpdateBlock`, local placement/break prediction) are
   validated (`layer <= 1`, bounds, runtime storage layer, 4096 indices, palette
   capacity) and palette bit-width is widened as needed. Break-state
   reconciliation only applies to layer 0.

## Consequences

- `bol-client` remains the only windowed/application crate and does not absorb
  physics, protocol, or NBT implementation logic.
- Main's newer M1-005 auth and M2-001..M2-008 chunk/render/asset architecture
  is preserved unchanged; PR #68's duplicate `inventory.rs`, recipes, and
  `server_world.rs` were not merged. Instead the unique M3/M4 capabilities were
  adapted onto main's existing registries and `ServerChunkStore`.
- Gameplay visibility is currently state/log driven: HUD/chat/inventory/forms
  state is maintained and protocol responses are produced, but no native UI
  rendering is added by this ADR (deferred to M4/M6 UI work).
- No `unsafe`, no new async runtime, and no proprietary assets are introduced.
