# HANDOVER — Milestone 1 in progress (`M1-001` merged, `M1-002` PR ready)

**Date:** 2026-12-30
**Main verified at:** `f780680` (`Merge pull request #56`, docs reconciliation + `tools/verify.sh`)
**Working branch convention:** feature branch + PR only; never commit directly to `main`.
**Active branch:** `feat/m1-002-start-game` (off `f780680`, full `StartGame` codec + session wiring ready for PR).

## 1. What is done and verified

### PR backlog cleanup (completed)
- Merged: PR #38 (`feat/pr21-gameplay-packets`), #40 (`feat/pr23-client-capture-flags`), #36 (`feat/wave20-pack-manifest`), #42 (`feat/wave21-cutout-mipmaps`), #43 (`feat/wave22-chunk-streaming`), #44 (`feat/wave23-translucent-triangle-sort`), #39 (`arena/ada16544-bol-rust` per-face biome tint), and the world stack #46 -> #48 -> #49 -> #50 -> #51 -> #52 (`IMPL-028`..`IMPL-033`).
- Closed superseded: #21, #23, #25, #37, #45, #47, #41.
- Docs were reconciled in this PR: `README.md` (public visibility + actual state), `HANDOVER.md`, `PROGRESS.md`, `docs/compatibility/parity-matrix.md`, `docs/project/roadmap.md`, `docs/project/task-registry.md` statuses, `docs/research/evidence-ledger.md` (`EV-048`), `docs/project/risk-register.md`, and `tools/verify.sh` added to the repository.

### Fix: per-face tint test overflow (PR #54, merged `de9821c`)
- `crates/bol-render/tests/per_face_tint.rs`: widened channel comparisons in `is_tinted_grass_green` to `u16`, removing debug-build `u8` addition overflow. Real-window test passed; CI green.

### M1-001: Live UDP client connection driver (PR #55, merged `726779c`)
- `crates/bol-session/src/connection.rs` (new): `ClientConnection` non-blocking UDP driver uniting `bol-raknet::ClientSession` with `GameClientSession`:
  - `ConnectionConfig` (offline, version, desired chunk radius, device id), `ConnectionError`, `ConnectionEvent`, `GameSessionPhase` lifecycle events.
  - `connect` / `connect_to` / `poll` / `send_packets` / `disconnect`, RakNet timeout ticking and ping/pong keepalive, automatic start on transport connect (`AwaitingNetworkSettings`), clean disconnect event ordering.
- `crates/bol-session/src/lib.rs`: `GameSessionEvent`/`GameSessionOutcome`/`encode_packets`, ordered lifecycle phase emission, `RequestChunkRadius` sent after `StartGame` (not after `ResourcePackStack`), `ResourcePackStack` response fixed to `ResourcePackClientResponse(Completed)`, configured `device_id` wired into offline login `clientData`.
- `crates/bol-session/tests/live_connection.rs` (new): real loopback UDP integration test with a minimal fake RakNet/protocol-766 server covering offline/connected handshake, ACK/split reassembly, `RequestNetworkSettings`/`NetworkSettings`, `Login` + ECDH `ServerToClientHandshake`/`ClientToServerHandshake`, `LoginSuccess`, `ResourcePacksInfo`/`HaveAllPacks`, `ResourcePackStack`/`Completed`, `StartGame` -> `RequestChunkRadius`, `ChunkRadiusUpdated` + `PlayerSpawn` -> `SetLocalPlayerAsInitialized`, stay-connected ping/pong over 750 ms, and `disconnect()` sending `DisconnectionNotification`.
- Tests: `cargo test --locked -p bol-session` -> 4 pass (2 unit + 2 integration); clippy/fmt clean.
- **Not yet verified against an official Bedrock Dedicated Server** (`M1-006` is `BLOCKED`: no legitimate BDS binary or endpoint supplied on host).

### Docs reconciliation (PR #56, merged `f780680`)
- Reconciled `README.md`, `HANDOVER.md`, `PROGRESS.md`, parity matrix (0/17 verified), roadmap, task registry, evidence ledger (`EV-048`); added serial 11-stage `tools/verify.sh`.

### M1-002: Full `StartGame` (`0x0B`) protocol-766 codec (branch `feat/m1-002-start-game`, PR pending)
- **ADR-0008** (`docs/architecture/adr/0008-protocol-codec-nbt-dependency.md`): allow `bol-protocol` packet codecs to reuse `bol-nbt`, promoting `bol-protocol` to L2 and `bol-session` to L3; `tools/layers.json` and `docs/architecture/workspace.md` updated.
- **`crates/bol-protocol/src/start_game.rs`:** full `StartGame` (`0x0B`) encode/decode pinned to `pmmp/BedrockProtocol` tag `35.0.3+bedrock-1.21.50` (commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c`, `EV-049`): `LevelSettings` (spawn settings, generator/gamemode/difficulty/editor/edu/time/weather/broadcast flags, bool/int/float game rules, experiments, permissions, locked flags, vanilla version, limited world dimensions, new nether, edu URI, optional gameplay override, chat restriction, server/world/scenario identifiers), `PlayerMovementSettings`, block palette with Network LE named-root NBT compound (empty root name), item table, `playerActorProperties` NBT, `mce::UUID` byte-order conversion, `NetworkPermissions`; string/collection bounds, finite float checks, movement mode validation, trailing-byte rejection; `StartGame::prefix()` retained; exports in `bol-protocol/src/lib.rs`.
- **Session wiring:** `GameSessionEvent::StartGame(Box<StartGame>)`, `GameClientSession` decodes full `StartGame` and preserves `local_runtime_id`/`RequestChunkRadius` flow; loopback unit test and `crates/bol-session/tests/live_connection.rs` updated to serve/assert full `StartGame`.
- **Tests:** `bol-protocol` 13 unit + 5 integration; `bol-session` 2 unit + 2 integration; all pass. `cargo fmt --all -- --check`, workspace clippy `-D warnings`, `check_layers.py`, `check_public_tree.py` clean.
- **Docs synced:** `EV-049`, task registry `M1-002` (`READY_FOR_INTEGRATION`), parity matrix `SYS-02`/`SYS-07`, roadmap, `README.md`, `UNK-004`, `PROGRESS.md`.
- **Not yet verified against an official Bedrock Dedicated Server** (`M1-006` blocked, no BDS/endpoint on host).

### Full verification on M1-002 branch (working tree over `f780680`)
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1 tools/verify.sh`: **all 11 stages PASS** (`VERIFY_EXIT=0`), log `/tmp/opencode/bol-verify-m1-002b.log` (ephemeral).
- First run failed stage 7 on two `bol-client` window smoke tests (`client_binary_capture_proves_visible_geometry_in_the_final_frame`, `client_pack_dir_option_loads_pack_and_reports_errors`); both passed standalone and on full rerun — suspected GPU/window timing flake unrelated to protocol changes; monitor if it recurs.
- Earlier full verification on `origin/main@726779c`: all 11 stages PASS in 301s (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-main2.log`).

## 2. Milestone status

| Milestone | Status |
| :--- | :--- |
| M1 — Official BDS connect/login/encryption/packs/StartGame/persist connection | **In progress**: `M1-001` merged; `M1-002` full `StartGame` codec PR ready; `M1-003`..`M1-005` not started; `M1-006` blocked on BDS |
| M2 — Server chunk streaming/render, block states, models, biome colors, lighting, fluids, sky | Not started |
| M3 — Movement/collision/swimming/climbing/camera/server corrections | Not started |
| M4 — Breaking/placing/interaction/HUD/inventory/containers/crafting/chat/commands/forms | Not started |
| M5 — Entities/models/animations/combat/effects/vehicles/particles/weather/audio | Not started |
| M6 — Menus/server list/settings/input/all dimensions/death-respawn | Not started |
| M7 — Singleplayer local server/world lifecycle/generation/redstone/mob AI | Not started (ADR comparing options required first) |
| M8 — Performance/stability/packaging/parity sweep | Not started |

Parity report: 0 / 17 matrix rows are `Verified` (0%) — no live official-server/client verification has been possible yet. See `docs/compatibility/parity-matrix.md`.

## 3. Blocked / unverified items

- **M1-006 official BDS live acceptance (`BLOCKED`)**: host has no legitimate `bedrock_server` (`1.21.51`/`1.21.50`) and no server endpoint was provided. Requires user-supplied BDS binary or address/port. Do not fabricate live-server verification.
- **M1-005 Microsoft sign-in live verification**: requires user interaction with their legitimate Microsoft account. Unit/integration flow with injectable HTTP transport can be built first.
- **Visual checks**: real-window rendering tests already run on the host's `radeonsi` GL; any check needing human visual judgment or a real Bedrock client remains the user's part.
- **Unmerged branch decision pending**: `test/low-memory-verification` has 8 commits after `ff29dd0` (verify tooling, NBT validation, storage sync, atomic writes+GC, inventory, recipes/crafting/containers). It is not merged and has no open PR. Treat it as unreviewed; do not merge blindly. The useful `tools/verify.sh` portion is now added via the docs PR.

## 4. Exact next task

1. **Merge M1-002 PR** (`feat/m1-002-start-game`) when CI is green; then fast-forward `main` locally.
2. **`M1-003` — Resource-pack negotiation + download flow** on a fresh feature branch off updated `main`:
   - Add v766 `ResourcePackDataInfo` (`0x52`, S->C: `pack_id` string, `max_chunk_size` i32 LE, `chunk_count` i32 LE, `compressed_pack_size` i64 LE, `sha256` string, `is_premium` bool, `pack_type` byte), `ResourcePackChunkData` (`0x53`, S->C: `pack_id` string, `chunk_index` i32 LE, `offset` i64 LE, `data` string), `ResourcePackChunkRequest` (`0x54`, C->S: `pack_id` string, `chunk_index` i32 LE) pinned to the same `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` source (`src/types/resourcepacks/ResourcePackType.php` 0..8). Exact-byte fixtures, bounds/truncation tests, evidence entry.
   - Extend `bol-session` negotiation: on `ResourcePacksInfo` with required/advertised packs respond `SendPacks` + ids, on `ResourcePackDataInfo` request chunks, collect/assemble chunks by index/offset, verify SHA-256 + compressed size, emit pack-ready events, then send `HaveAllPacks`; refusals/errors bounded. Loopback test with generated synthetic pack bytes (no proprietary assets).
3. Then `M1-004` (`bol-client --server host:port` connection flow + smoke tests), `M1-005` (legitimate Microsoft device-code OAuth/XBL/XSTS/JWT flow with injectable transport), `M1-006` (official BDS acceptance once supplied).
4. For every PR: run `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`, `CARGO_BUILD_JOBS=2 cargo test --workspace`, feature-gated `bol-world` checks, and full `tools/verify.sh` on updated main after merge.

## 5. Useful context

- Repo: `https://github.com/AmirShafi6819/BOL-rust` (public). Repo visibility was confirmed and disclosed to the user before any external code adaptation; none copied so far.
- Host: 4 cores, ~4.8 GiB RAM; serial builds with `CARGO_BUILD_JOBS=2`; hardware GL via `radeonsi`, Vulkan only `llvmpipe`; `DISPLAY=:0.0` available.
- Shared target dir: `/home/amirhossein/Desktop/BOL-rust/target` via `CARGO_TARGET_DIR`.
- `/tmp` is limited tmpfs; clean ephemeral files when full.
- Running session log: `/tmp/opencode/session-progress.md`; durable log: repo `PROGRESS.md`.
