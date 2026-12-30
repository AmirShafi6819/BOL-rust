# HANDOVER — Wave 31: Inventory Wire Codecs & Authoritative Player Inventory (`IMPL-035`)

**Date:** 2026-12-30
**Branch / PR:** `test/low-memory-verification` (direct commits, no new PR)
**Base:** `ad7a6fe` (`world: apply atomic LevelDB batches and bounded actor GC`), stacked on unmerged PR #52 and earlier stacked PRs
**Scope:** Protocol-766 inventory packet/type codecs in `bol-protocol` plus a new server-authoritative `bol-game` crate implementing the fixed player inventory and atomic `ItemStackRequest` execution (Take/Place/Swap/Drop/Destroy). No new dependencies, no `unsafe`.

## 1. What was implemented

- **`crates/bol-protocol/src/inventory.rs` (new):**
  - Packet IDs `InventoryContent = 0x31`, `InventorySlot = 0x32`, `ItemStackRequest = 0x93`, `ItemStackResponse = 0x94`.
  - `ContainerUiId` with all 64 `ContainerUIIds` (`0..=63`, including `DYNAMIC = 63`); legacy `ContainerIds` references documented from PMMP (`INVENTORY=0`, `OFFHAND=119`, `ARMOR=120`, `UI=124`).
  - `FullContainerName` (`u8` container ID + bool + optional `i32 LE` dynamic ID).
  - `ItemStack` (signed ZigZag `VarInt` id; when non-zero `i16 LE` count + `VarUInt` meta; footer `VarInt` block runtime ID + raw byte-string extra data with `VarUInt` length; raw extra data is not UTF-8 validated).
  - `ItemStackWrapper` (stack header; on non-null stacks bool + optional signed `VarInt` server stack ID + footer; null stack encodes only id `0`).
  - `ItemStackRequestSlotInfo` (`FullContainerName`, `u8` slot, signed `VarInt` stack ID).
  - All 18 `ItemStackRequestAction` variants at IDs `0..=6`, `9..=19` with exact pinned payload layouts (including `CraftRecipeAuto` descriptors and duplicate repetitions field, `CraftRecipeOptional` `i32 LE` filter index, `Grindstone` signed `VarInt` repair cost, `Loom` string pattern, deprecated results stacks).
  - `RecipeIngredient` + `ItemDescriptor` types `1..=5` (`IntIdMeta` signed `i16 LE` id/meta with meta omitted for air, `Molang` string+`u8`, `Tag` string, `StringIdMeta` string+`u16 LE`, `ComplexAlias` string) plus `None` type `0`; signed `VarInt` count.
  - `ItemStackRequest` (`request_id`, `actions`, `filter_strings`, `i32 LE` cause) / packets.
  - `ItemStackResponse` (`u8` result; container updates only on result `0`), `ItemStackResponseContainerInfo`, `ItemStackResponseSlotInfo`; error constant `1`.
  - Typed errors `InvalidInventoryPayload`, `UnknownItemStackRequestAction`; strict bounds (`512` inventory stacks/requests, `256` actions/filter strings/deprecated results, `32 KiB` strings, `256 KiB` raw extra data, count `1..=255` for non-null stacks), trailing-byte rejection, exports in `lib.rs`.

- **`crates/bol-game/` (new workspace crate, layer 2, depends only on `bol-protocol`):**
  - `ItemStack` domain validator/wire conversion (rejects non-canonical nulls, item id `0`/negative, count `0`, oversize extra data); identity comparison for stacking.
  - `StackLimits` (default max `64` + per-item overrides; no fabricated vanilla item table).
  - Fixed PMMP-derived player containers: 36-slot inventory (hotbar `0..=8`), 4 armor slots, offhand (slot ignored), cursor (slot 0), 2x2 crafting input (UI slots `28..=31`); aliases `HOTBAR`/`INVENTORY`/`COMBINED_HOTBAR_AND_INVENTORY` all map to the editable inventory slots; other UI containers, dynamic containers, and invalid slots return typed errors.
  - `Slot` tracks current stack + server stack network ID; every mutation allocates/rotates a positive stack ID; empty slots have ID `0`.
  - `Inventory::{set_stack, slot, slots, wrappers, limits, execute_request, execute_packet}`.
  - `execute_request`: validates negative-odd `ItemStackRequestId`, max `60` actions; executes on a staged copy of state so any error rolls back the entire request (no slot/stack ID/events leak); action semantics match PMMP `5.44.3` for Take/Place (identical transfer), Swap, Drop, Destroy; `stack_id == request_id` sentinel accepted only for slots modified earlier in the same request (deliberately stricter than PMMP, which skips validation for the request ID); output response groups/dedups touched slots by requested container ID and carries new stack IDs/counts; Drop/Destroy yield `InventoryEvent::{Dropped, Destroyed}`.
  - `execute_packet`: max `80` requests (packet-level rejection), per-request failures become `ItemStackResponse { result: 1, ... }` without mutating state; successful responses collect events.
  - Recipe/creative/mining/beacon/loom/grindstone/crafting-input/lab-table/deprecated actions return `UnsupportedAction { action_type }` and roll back the request.

- **Workspace/docs:** `Cargo.toml` member, `Cargo.lock`, `tools/layers.json`, `docs/architecture/workspace.md`, `docs/research/system-taxonomy.md`.

## 2. Tests

- `bol-protocol`: 8 new inventory unit tests (exact bytes for stack/wrapper, request golden bytes, response OK/error bytes, all action/descriptor variants roundtrip, container dynamic roundtrip, inventory packet roundtrips, rejection of negative/non-canonical/oversize/trailing/unknown action/unknown descriptor).
- `bol-game`: 12 unit tests (stack limits/overrides, wire conversion and non-canonical rejection, take/place within one request using request ID sentinel and new stack IDs, stale IDs, request ID reuse rejection, swap + non-stackable/limit rollback, drop/destroy atomic events, container alias/UI slot mapping + invalid/unsupported/dynamic containers, unsupported actions + invalid request IDs + empty request, packet per-request OK/error results and 80/60 limits, response grouping/dedup + protocol request/response roundtrip, direct `set_stack` bounds/rotation).

## 3. Gates

- Targeted: `cargo fmt --all`, `cargo test -p bol-protocol --lib inventory::tests`, `cargo test -p bol-game`, `cargo clippy -p bol-protocol --all-targets -- -D warnings`, `cargo clippy -p bol-game --all-targets -- -D warnings` — all pass.
- Full `bash tools/verify.sh` local result: **all 11 stages passed in 101s** (`/tmp/opencode/bol-verify-inventory.log`), with `DISPLAY=:0.0`, `CARGO_BUILD_JOBS=2`, `RUST_TEST_THREADS=1`; 232 workspace tests and 61 `bol-world --features leveldb-storage` tests passed, zero failed/ignored; both Clippy runs, dev builds, `git diff --check`, public-tree guard, 16-crate layer guard, `cargo fmt --check`, and five-frame hardware GL `bol-client` smoke (radeonsi, 27 buckets, 18 drawn/9 culled) passed.
- GitHub Actions CI for this commit: pending push/check.

## 4. Deferred / known limits

- No live BDS/client packet capture; schema is pinned to `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` (`c4d62581`), executor semantics to `pmmp/PocketMine-MP@5.44.3`, plus local exact-byte/roundtrip tests.
- No recipe/creative/item registries: crafting, creative create, mine block durability, beacon, loom, grindstone, lab table, and deprecated crafting actions are decoded/encoded but rejected by execution.
- No exact vanilla item IDs, max-stack tables, item NBT/component semantics, custom names, or durability correction; stack limits are configurable with default 64 and response names/durability corrections are empty/zero.
- No legacy `InventoryTransaction` (`0x1E`), `ContainerOpen`/`ContainerClose`, legacy window IDs, non-player containers, or dynamic container mapping; protocol non-null stack counts are restricted to `1..=255`.
- `ItemStackRequest` action decoding accepts up to `256` actions for codec roundtrip; `bol-game` enforces PMMP's `60` action limit at execution. Packet handling validity/limits for live client sequences (including client item stack IDs) remain to be validated against a real client.
- Prior storage work (`IMPL-034`, commit `ad7a6fe`) remains on this branch with local verification and CI success; this wave does not change storage behavior.

## 5. Evidence and docs

- `EV-047`, `UNK-008` (partially resolved), `IMPL-035`, parity `SYS-11`, taxonomy `BOL.05.08`, workspace architecture, `PROGRESS.md`.
- Pinned sources: `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` (`c4d62581cb62d29ec426914c6b4d7e0ff835da9c`), `pmmp/PocketMine-MP@5.44.3`.
