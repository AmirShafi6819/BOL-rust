# Task Registry

Allowed statuses:
`DISCOVERED` | `RESEARCHING` | `SPECIFICATION_READY` | `BLOCKED` | `IMPLEMENTING` | `TESTING` | `REVIEWING` | `READY_FOR_INTEGRATION` | `INTEGRATED` | `VERIFIED` | `REJECTED`

| Task ID | Division | Title | Agent | Branch | Status | Dependencies | Verification / Commit |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `ENV-001` | Platform / Ops | Host environment, GPU, toolchain & GitHub audit | `ORCH-00` | `main` (bootstrap) | `VERIFIED` | None | Logged in `docs/engineering/dev-environment.md` |
| `REPO-001` | Build & Release | Create private `AmirShafi6819/BOL-rust` repo, governance docs, CI | `ORCH-00` | `main` (bootstrap) | `IMPLEMENTING` | `ENV-001` | Pending initial push |
| `RES-001` | Reverse Engineering | Study `horizon-rust/horizon` & Bedrock reference ecosystem | `AGT-RES-001` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `RES-002` | Bedrock Protocol | MCBE `1.21.51` / `1.21.50` protocol framing, handshake, cipher & delta | `AGT-RES-002` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `RES-003` | RakNet Networking | RakNet v11 transport spec & Rust crate evaluation | `AGT-RES-003` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `RES-004` | Authentication | Offline & Microsoft/XBL/Minecraft auth flows for `1.21.5x` | `AGT-RES-004` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `RES-005` | World & Storage | LevelDB layout, SubChunk v8/v9, `Data3D`, NBT & registries | `AGT-RES-005` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `RES-006` | Rendering & Linux | Rendering (`wgpu`/GL), assets, UI, audio & low-RAM Linux stack | `AGT-RES-006` | N/A (report) | `RESEARCHING` | `ENV-001` | Awaiting report |
| `ARCH-001` | Architecture | Rust workspace crate layout, dependency graph & initial ADRs | `ORCH-00` | TBD | `DISCOVERED` | `RES-001`..`RES-006` | Blocked on Wave 1 research |
| `TAX-001` | Reverse Engineering | Living recursive system taxonomy (initial depth) | `ORCH-00` | TBD | `DISCOVERED` | `RES-001`..`RES-006` | Blocked on Wave 1 research |
| `IMPL-001` | Core / Protocol | Workspace skeleton + core types (`bol-core`, `bol-nbt`, `bol-codec`) | TBD | TBD | `DISCOVERED` | `ARCH-001` | Pending |
| `IMPL-002` | RakNet Networking | `bol-raknet` transport layer (client + LAN ping + reliability + IPv4/IPv6) | TBD | TBD | `DISCOVERED` | `RES-003`, `IMPL-001` | Pending |
| `IMPL-003` | Bedrock Protocol | `bol-protocol` framing, compression, encryption & `1.21.50`/`1.21.51` codecs | TBD | TBD | `DISCOVERED` | `RES-002`, `IMPL-001` | Pending |
| `IMPL-004` | World & Storage | `bol-world` chunk/subchunk/palette/biome structures & LevelDB format | TBD | TBD | `DISCOVERED` | `RES-005`, `IMPL-001` | Pending |
| `IMPL-005` | Authentication | `bol-auth` offline JWT chain + Microsoft/XBL OAuth2 device-code flow | TBD | TBD | `DISCOVERED` | `RES-004`, `IMPL-001` | Pending |
| `REV-001` | QA / Security | Independent adversarial review of Wave 1 research & core foundation | TBD | TBD | `DISCOVERED` | `IMPL-001`..`IMPL-003` | Pending |
