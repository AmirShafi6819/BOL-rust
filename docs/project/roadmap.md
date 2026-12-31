# Project Roadmap

## Phase 0 — Environment & Capability Assessment (`VERIFIED`)
- Audited host OS, CPU, RAM, disk, GPU/Vulkan/OpenGL, Rust toolchain, `git`, `gh`, and dev headers.
- Created GitHub repository `AmirShafi6819/BOL-rust` (public).

## Phase 1 — Research & Recursive Discovery (`COMPLETE FOUNDATION; LIVING`)
- Wave 1 research on Bedrock `1.21.51`/`1.21.50` protocol `766`, RakNet v11, auth flows, world/LevelDB, rendering/assets/UI.
- Living taxonomy, evidence ledger (`EV-001`..`EV-062`), open-unknowns backlog, version delta matrix maintained under `docs/research/` and `docs/compatibility/`.
- Remaining unknowns stay explicitly flagged (e.g. `UNK-002` palette diff, `UNK-007`..`UNK-011`) and are resolved only with pinned references or live captures.

## Phase 2 — Architecture & ADRs (`COMPLETE FOUNDATION`)
- ADR-0001 Rust workspace/layering; ADR-0002 Sans-I/O RakNet; ADR-0003 protocol-766 version isolation; ADR-0004 `wgpu` GL-first/Vulkan; ADR-0005 legacy JWT + offline separation; ADR-0006 LevelDB raw-deflate + NBT; ADR-0007 clean-room assets/UI; ADR-0008 `bol-protocol` packet-codec dependency on `bol-nbt` (layer promotion `bol-protocol` L2 / `bol-session` L3); ADR-0009 `bol-client` -> `bol-session` dependency with a background connection worker thread.
- New architecture changes require a written ADR before rewriting core architecture.

## Phase 3 — Engineering Foundation (`COMPLETE FOUNDATION`)
- 15-crate Cargo workspace, CI verification, headless `bol-core`/`bol-codec`/`bol-nbt`/`bol-raknet`/`bol-protocol`/`bol-auth`/`bol-session`/`bol-world`/`bol-physics`/`bol-assets`/`bol-mesh`/`bol-render`/`bol-text` crates, plus `bol-cli`/`bol-client`.
- `tools/verify.sh` 11-stage local verification gate (guards, fmt, workspace+feature clippy/tests/builds, real-window client smoke); full run passed on `726779c` (M1-001), `210c38a` (M1-002, rerun after an unrelated window-smoke flake), and `cb8028f` (M1-003), `feat/m1-004-client-server-flow` (M1-004), and `feat/m1-007-client-packs` (M1-007), and `feat/m1-005-microsoft-auth`/`44f79bc` (M1-005).

## Phase 4 — Incremental Milestones (Dependency-Ordered)

Each milestone must be reachable in the real client, automated-tested, and verified against an official server/client before being declared done.

| Milestone | Scope | Status |
| :--- | :--- | :--- |
| **M1** | Official Bedrock Dedicated Server connect/login/encryption/resource packs/full `StartGame`/persistent connection (offline first, then legitimate Microsoft sign-in) | **IN PROGRESS** — `M1-001` live UDP driver merged (PR #55); `M1-002` full `StartGame` codec merged (PR #57); `M1-003` protocol + session pack negotiation/download merged (PR #58; client pack-stack/disk-cache wiring split to `M1-007`); `M1-004` client server connection flow (`--server`/`--username`/`--run-seconds`, background worker, graceful disconnect) merged (PR #60); `M1-007` bounded SHA-256 pack disk cache + server-pack `PackStack`/atlas consumption merged (PR #62); `M1-005` legitimate Microsoft/Xbox Live device-code authentication merged (PR #64; deterministic tests, live account sign-in pending); `M1-008` RakNet security-cookie handshake + negative client GUID merged (PR #67); `M1-006` official BDS acceptance **BLOCKED** (no BDS/endpoint on host) |
| **M2** | Stream/render real server chunks, all block states, models, biome colors, lighting, fluids, sky | **IN PROGRESS** — `M2-001` server `LevelChunk` streaming, network chunk decode (PMMP `5.24.0` framing), and bounded client chunk store merged (PR #53); `M2-002` runtime vanilla game-data loading + dynamic terrain atlas merged (PR #70); `M2-003` streamed server-chunk rendering with built-in verified protocol-766 block registry and active game-data atlas merged (PR #71; real-window synthetic chunk smoke passes, live BDS pending); `M2-004` CLI/server pack layering into the dynamic game-data atlas merged (PR #73); `M2-005` sky clear color, directional face shading, and linear distance fog merged (PR #75); `M2-006` sub-block vertex precision and non-cube block shapes (slabs/stairs/cross plants/carpets/snow layers/doors/trapdoors) merged (PR #77); `M2-007` partial-face UV cropping for non-cube box models merged (PR #79); `M2-008` bounded TGA terrain texture decoding merged (PR #81); `M2-009` PNG low-bit-depth/16-bit/Adam7 decoding merged (PR #82; 1,162 local tiles, only 3 absent-path issues); post-merge bounded smoke input, fake-server gameplay packet handling, and XInput startup-order fix merged (PR #84, `25a0a13`, real-window verify green); `M2-010` state-driven fixture block geometry (torches/buttons/levers/ladders/fence gates/walls), fixture texture aliases, and glyph UV crop merged (PR #86, `e66033c`; post-merge full 11-stage verify green in 184s, 463 tests + 70 storage; local 63 fixture blocks/4,648 states resolved); `M2-011` neighbor-aware connected fences/panes/iron bars implemented on `feat/m2-011-connected-fences-panes` (PR #88; full 11-stage verify green in 172s, 470 tests + 70 storage; local 48/48 connected blocks resolved); next: biome tint/lighting/fluids |
| **M3** | Movement/collision/swimming/climbing/camera/server corrections | **IN PROGRESS** — `M3-001` merged (PR #68): `PlayerController` (walk/swim/water drag/climb/sneak, server correction apply/reset), `ServerWorldView` physics/raycast/collision queries, 20 TPS client simulation, Bedrock-degree `PlayerAuthInput` sending, `CorrectPlayerMovePrediction` application; unit + loopback smoke verified, live BDS pending `M1-006` |
| **M4** | Breaking/placing/interaction/HUD/inventory/containers/crafting/chat/commands/server forms | **IN PROGRESS** — `M4-001` merged (PR #68): `InventoryTransaction`/`CommandRequest`/`CommandOutput` codecs, new session S->C events, gameplay state (chat/commands, titles/toasts, inventory/containers, crafting book/requests, tick-based break + reconciliation, forms), block break/place via `PlayerAction` + `InventoryTransaction`; state + logs only, native HUD/UI rendering and live server verification pending `M1-006` |
| **M5** | Entities/models/animations/combat/effects/vehicles/particles/weather/audio | NOT STARTED |
| **M6** | Menus/server list/settings/input/all dimensions/death-respawn | NOT STARTED |
| **M7** | Singleplayer local server/world lifecycle/generation/redstone/mob AI (ADR comparing options first) | NOT STARTED |
| **M8** | Performance/stability/packaging/parity sweep | NOT STARTED |

- World & storage foundation already present for later milestones: SubChunk v8/v9, `Data3D`, `level.dat` lifecycle/discovery, modern + legacy actor storage, signed-Y chunk columns (`IMPL-005`, `IMPL-028`..`IMPL-033`).
- Rendering foundation already present: `wgpu` GL/Vulkan renderer, layered resource-pack atlas/PNG/ZIP/manifest parsing, runtime game-data discovery + dynamic terrain atlas (`M2-002`), CLI/server pack layering into the dynamic atlas (`M2-004`), configurable sky clear color/directional face shading/distance fog (`M2-005`), sub-block 1/16-precision packed vertices and state-driven non-cube block shapes (`M2-006`), partial-face UV cropping (`M2-007`), bounded PNG/TGA terrain texture decoding (`M2-008`/`M2-009`), state-driven fixture blocks with glyph UV crops (`M2-010`), neighbor-aware connected fences/panes/iron bars (`M2-011`), built-in verified protocol-766 block registry, neighbor-aware meshing, per-frame bounded camera-window scene meshing, per-face tiles/tints, cutout mipmaps, translucent ordering; streamed server chunks now render with runtime-loaded vanilla assets (`M2-003`), and the demo scene remains available.

## Phase 5–8 — Continuous Verification, Parity, Optimization & Release
- Independent adversarial reviews, differential testing against official Bedrock server/client, profiling on real hardware, reproducible Linux builds & packaging.
- Parity is reported honestly in `docs/compatibility/parity-matrix.md` (currently 0/17 rows `Verified`).
