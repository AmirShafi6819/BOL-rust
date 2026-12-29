# Project Roadmap

## Phase 0 — Environment & Capability Assessment (`VERIFIED`)
- Audited host OS, CPU, RAM, disk, GPU/Vulkan/OpenGL, Rust toolchain, `git`, `gh`, and dev headers.
- Created private GitHub repository `AmirShafi6819/BOL-rust`.

## Phase 1 — Research & Recursive Discovery (`IN PROGRESS`)
- Parallel Wave 1 research: Horizon methodology, Bedrock `1.21.51`/`1.21.50` protocol, RakNet transport, Auth flows, World/LevelDB/registries, Rendering/Assets/UI/Linux stack.
- Produce living system taxonomy, evidence ledger, and version delta matrix.

## Phase 2 — Architecture & ADRs
- Finalize Rust workspace layout, crate boundaries, async/threading model, rendering backend selection (hardware GL + Vulkan), and ADRs.

## Phase 3 — Engineering Foundation
- Bootstrap Cargo workspace, CI verification, headless core crates (`bol-core`, `bol-nbt`, `bol-codec`), property/fuzz-ready test harnesses.

## Phase 4 — Incremental Implementation (Dependency-Ordered)
- Core protocol/transport: RakNet v11 client + LAN ping, Bedrock `1.21.51`/`1.21.50` framing/compression/encryption/codecs, Auth (offline + legitimate Microsoft/XBL).
- World & storage: SubChunk v8/v9, `Data3D`, LevelDB persistence, block/item/biome registries.
- Client simulation & rendering: Input, movement/physics/`PlayerAuthInput`, asset loader (user-supplied + fallback), chunk mesher, `wgpu` GL/Vulkan renderer, UI/HUD, audio.
- Singleplayer local world lifecycle + external multiplayer server connectivity (IPv4/IPv6/domain).

## Phase 5–8 — Continuous Integration, Parity, Optimization & Release
- Independent adversarial reviews, differential testing against reference environments, profiling on real hardware, reproducible Linux builds & packaging.
