# BOL-rust — Bedrock on Linux

**BOL-rust** is an independent, native Linux reimplementation of the **Minecraft Bedrock Edition** client, written primarily in Rust.

> **Repository Status:** Public clean-room engineering project. Foundation crates and rendering/world components are integrated; **Milestone 1 (official Bedrock Dedicated Server connection)** is in progress (`M1-001` live UDP client driver merged; `M1-002` full `StartGame` `0x0B` codec merged; `M1-003` resource-pack negotiation/download protocol + session flow merged; `M1-004` desktop client offline server connection flow (`--server`/`--username`/`--run-seconds`, background worker, graceful disconnect) merged; `M1-007` bounded on-disk SHA-256 server-pack cache and `PackStack`/terrain-atlas consumption merged (PR #62); `M1-005` legitimate Microsoft/Xbox Live device-code authentication (`--online`, Secret Service refresh-token cache, P-256 ProofKey/XBL/XSTS, 3-link P-384 chain) merged (PR #64; deterministically tested, live account sign-in pending); `M1-008` RakNet security-cookie handshake + negative client GUID merged (PR #67; reaches encrypted login + `ResourcePacksInfo` on a third-party protocol-2259 server; official BDS acceptance still blocked); **Milestone 2** in progress: `M2-001` server `LevelChunk` streaming, network chunk decoding (PMMP `5.24.0` framing), and bounded client chunk store merged (PR #53); `M2-002` runtime discovery/layered loading of the user's vanilla game data + dynamic terrain atlas merged (PR #70); `M2-003` streamed server-chunk rendering with the built-in verified protocol-766 block registry and active game-data atlas merged (PR #71; real-window synthetic chunk smoke passes, live BDS pending); `M2-004` CLI/server resource-pack layering into the dynamic game-data atlas merged (PR #73); `M2-005` configurable sky clear color, directional face shading, and linear distance fog merged (PR #75); `M2-006` sub-block vertex precision and non-cube block shapes (slabs/stairs/cross plants/carpets/snow layers/doors/trapdoors) merged (PR #77); `M2-007` partial-face UV cropping for non-cube box models merged (PR #79); `M2-008` bounded TGA terrain texture decoding merged (PR #81); `M2-009` PNG low-bit-depth/16-bit/Adam7 decoding merged (PR #82); post-merge smoke-input/fake-server/XInput fixes merged (PR #84); `M2-010` state-driven fixture block geometry (torches/buttons/levers/ladders/fence gates/walls), fixture texture aliases, and glyph UV crop (merged PR #86; full 11-stage verify green on `main`, local 63 fixture blocks/4,648 states resolved); `M2-011` neighbor-aware connected fences/panes/iron bars (merged PR #88; post-merge full 11-stage verify green in 200s, local 48/48 connected fence/pane/iron-bar blocks resolved); `M2-012` chunk-biome-driven grass/foliage/water tint (merged PR #90; post-merge full 11-stage verify green in 301s, 475 tests + 70 storage, clean-room legacy biome swatches with default fallback); `M2-013` `liquid_depth`-driven water/lava surface geometry, clean-room lava fallback tile (atlas slot 12 + pack alias), and internal same-material fluid face culling (merged PR #92; post-merge full 11-stage verify green in 450s, 480 tests + 70 storage, local 64/64 liquid states resolved); `M2-014` bounded local block-light emission (clean-room state-aware emissive table incl. lava 15) and sky-light vertex shading in the mesher (branch `feat/m2-014-local-lighting` full 11-stage verify green in 345s, 488 tests + 70 storage, PR pending).
> No proprietary Minecraft binaries, assets, or captured account data are stored in this repository. All game textures, models, sounds, strings, and UI art are loaded at runtime from the user's own files.

## Project Targets

| Parameter | Value |
| :--- | :--- |
| Primary Reference Version | Minecraft Bedrock Edition `1.21.51` (protocol `766`) |
| Compatibility Target | Minecraft Bedrock Edition `1.21.50` (protocol `766`) |
| Platform | Linux (native, x86_64) |
| Language | Rust (`1.101.0` toolchain verified) |
| Repository Visibility | **Public** |

## Current Workspace

16 crates: `bol-core`, `bol-codec`, `bol-nbt`, `bol-raknet`, `bol-protocol`, `bol-auth`, `bol-session`, `bol-world`, `bol-game`, `bol-physics`, `bol-assets`, `bol-mesh`, `bol-render`, `bol-text`, `bol-cli`, `bol-client`.

Implemented and tested: RakNet v11 Sans-I/O transport + live UDP driver, protocol-766 framing/compression/encryption and login/pack/spawn flow subset, protocol-766 inventory/recipe/creative/container codecs + authoritative player-inventory/crafting executor (`bol-game`), offline login + Microsoft/Xbox Live device-code authentication + P-384 JWT/ECDH helpers, LevelDB-backed world metadata/chunks/actors, CPU physics primitives, resource-pack stack/atlas/manifest parsing + bounded SHA-256 pack disk cache, bounded PNG/TGA terrain texture decoding, runtime vanilla game-data discovery + dynamic terrain atlas, CLI/server pack layering into the dynamic atlas, built-in verified protocol-766 block registry, neighbor-aware mesher + `wgpu` GL/Vulkan renderer with real-window tests, configurable sky clear color/directional face shading/distance fog, 1/16-precision non-cube block shapes (slabs/stairs/cross plants/carpets/snow layers/doors/trapdoors) with partial-face UV cropping, streamed server-chunk rendering and demo client scene.

## Non-Goals

- Not a Minecraft clone or simplified voxel demo.
- Not a Bedrock dedicated server.
- Not a launcher/wrapper around the original Minecraft binary.
- No DRM/licensing/authentication bypasses and no redistribution of proprietary game assets or binaries.
- External services such as Marketplace are documented but not mandatory for core client parity.

## Documentation Map

- [Architecture](docs/architecture/) — System boundaries, ADRs, lifecycle, and interface contracts.
- [Research](docs/research/) — Living system taxonomy, evidence ledger, protocol/format/binary research, unknowns.
- [Compatibility](docs/compatibility/) — Version delta matrix (`1.21.50` vs `1.21.51`) and behavioral parity matrix.
- [Performance](docs/performance/) — Benchmark methodology, profiles, bottlenecks, optimization records.
- [Engineering](docs/engineering/) — Development standards, testing strategy, security model, dependency decisions.
- [Project Management](docs/project/) — Roadmap, task registry, agent registry, risk register, recovery runbook.
- [Handover](HANDOVER.md) — Current verified state, blockers, and exact next task.

## Building & Checking

See `docs/engineering/dev-environment.md` for host hardware/tool constraints. Use low concurrency (`CARGO_BUILD_JOBS=2`, `RUST_TEST_THREADS=1`) on the 4-core / ~4.8 GiB development host.

```bash
cargo fmt --all -- --check
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 cargo test --workspace
```

Full local verification (11 stages, serial; requires `DISPLAY` or `WAYLAND_DISPLAY` for the real-window tests and client smoke run):

```bash
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1 tools/verify.sh
```

## Legal Notice

Minecraft is a trademark of Mojang AB / Microsoft Corporation. BOL-rust is an independent clean-room engineering project and is not affiliated with, endorsed by, or sponsored by Mojang AB or Microsoft Corporation.
