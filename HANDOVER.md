# HANDOVER — Main reconciliation and Milestone 1 start (`M1-001` merged)

**Date:** 2026-12-30
**Main verified at:** `726779c` (`Merge pull request #55`, after `de9821c` PR #54)
**Working branch convention:** feature branch + PR only; never commit directly to `main`.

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

### Full verification on `origin/main@726779c`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1 CARGO_TARGET_DIR=<shared target> tools/verify.sh`: **all 11 stages PASS in 301s** (`VERIFY_EXIT=0`). Log: `/tmp/opencode/bol-verify-main2.log` (ephemeral).
- Stages: diff check, public-tree guard, layer guard, fmt, workspace clippy `-D warnings`, `bol-world --features leveldb-storage` clippy, workspace tests (0 failures), feature tests (0 failures), workspace build, feature build, `bol-client --frames 5` real-window smoke (radeonsi GL, 27 buckets, 18 drawn, 9 culled).
- Note: this verification was run before the docs-reconciliation PR's merge; after that PR merges, its CI must be green. Re-run `tools/verify.sh` when the next code PR lands on updated `main`.

## 2. Milestone status

| Milestone | Status |
| :--- | :--- |
| M1 — Official BDS connect/login/encryption/packs/StartGame/persist connection | **In progress**: `M1-001` merged; `M1-002`..`M1-005` not started; `M1-006` blocked on BDS |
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

1. **`M1-002` — Complete `StartGame` (`0x0B`) protocol-766 decoder/encoder** on a fresh feature branch off updated `main`:
   - Pin schema to `pmmp/BedrockProtocol` tag `35.0.3+bedrock-1.21.50` (protocol self-declared 766). Reference files already fetched under `/tmp/opencode/pmmp-766` (ephemeral): `StartGamePacket.php`, `types/LevelSettings.php`, `types/GameRules.php` (missing/empty download — re-fetch correct path `src/types/GameRules.php` or `types/game/...` as needed), `types/Experiments.php`, `ItemData.php`, `BlockPalette.php`, `types/PlayerMovementSettings.php`, `types/NetworkPermissions.php`, `types/ItemTypeEntry.php`, `types/BlockPaletteEntry.php`.
   - Implement full packet decode/encode with bounds/trailing-byte checks, exact game-rule/experiment/block-palette/item-table/registry fields, and byte-level fixtures; wire into `GameSessionEvent::StartGame` (replacing `StartGamePrefix`-only event) without breaking M1-001 tests.
   - Record the pinned source repo/commit/file and changes in `docs/research/evidence-ledger.md` before/with the PR (repo is public; no Mojang assets/data).
2. Then `M1-003` (resource-pack negotiation + required-pack download flow), `M1-004` (`bol-client --server host:port` connection flow + smoke tests), `M1-005` (legitimate Microsoft device-code OAuth/XBL/XSTS/JWT flow with injectable transport), `M1-006` (official BDS acceptance once supplied).
3. For every PR: run `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`, `CARGO_BUILD_JOBS=2 cargo test --workspace`, feature-gated `bol-world` checks, and full `tools/verify.sh` on updated main after merge.

## 5. Useful context

- Repo: `https://github.com/AmirShafi6819/BOL-rust` (public). Repo visibility was confirmed and disclosed to the user before any external code adaptation; none copied so far.
- Host: 4 cores, ~4.8 GiB RAM; serial builds with `CARGO_BUILD_JOBS=2`; hardware GL via `radeonsi`, Vulkan only `llvmpipe`; `DISPLAY=:0.0` available.
- Shared target dir: `/home/amirhossein/Desktop/BOL-rust/target` via `CARGO_TARGET_DIR`.
- `/tmp` is limited tmpfs; clean ephemeral files when full.
- Running session log: `/tmp/opencode/session-progress.md`; durable log: repo `PROGRESS.md`.
