# Task Registry

Allowed statuses:
`DISCOVERED` | `RESEARCHING` | `SPECIFICATION_READY` | `BLOCKED` | `IMPLEMENTING` | `TESTING` | `REVIEWING` | `READY_FOR_INTEGRATION` | `INTEGRATED` | `VERIFIED` | `REJECTED`

| Task ID | Division | Title | Agent | Branch | Status | Dependencies | Verification / Commit |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `ENV-001` | Platform / Ops | Host environment, GPU, toolchain & GitHub audit | `ORCH-00` | `main` (bootstrap) | `VERIFIED` | None | Logged in `docs/engineering/dev-environment.md` |
| `REPO-001` | Build & Release | Private `AmirShafi6819/BOL-rust` repo, governance docs, CI | `ORCH-00` | `main` | `VERIFIED` | `ENV-001` | `f8d1e0cde0396bd09f2c407cf3af299afde41829` (pushed) |
| `RES-001` | Reverse Engineering | Study `horizon-rust/horizon` & Bedrock reference ecosystem | `AGT-RES-001` | report | `VERIFIED` | `ENV-001` | Consolidated in `docs/research/evidence-ledger.md` |
| `RES-002` | Bedrock Protocol | MCBE `1.21.51` / `1.21.50` (`766`) framing, handshake, cipher & delta | `AGT-RES-002` | report | `VERIFIED` | `ENV-001` | Consolidated in `evidence-ledger.md` & `version-matrix.md` |
| `RES-003` | RakNet Networking | RakNet v11 transport spec & Rust crate evaluation | `AGT-RES-003` | report | `VERIFIED` | `ENV-001` | ADR-0002; `bol-raknet` Sans-I/O |
| `RES-004` | Authentication | Offline & Microsoft/XBL/MC legacy P-384 JWT flows (`766`) | `AGT-RES-004` | report | `VERIFIED` | `ENV-001` | ADR-0005 |
| `RES-005` | World & Storage | LevelDB type-`4`, SubChunk v8/v9, `Data3D`, NBT & registries | `AGT-RES-005` | report | `VERIFIED` | `ENV-001` | ADR-0006; `bol-nbt`, `bol-world` |
| `RES-006` | Rendering & Linux | `wgpu` GL+Vulkan, assets, UI, audio & low-RAM Linux stack | `AGT-RES-006` | report | `VERIFIED` | `ENV-001` | ADR-0004, ADR-0007 |
| `RES-007` | Gameplay & Physics | Bedrock `f32` movement, `0.5625` step, Haste/Fatigue, `PlayerAuthInput` | `AGT-RES-007` | report | `VERIFIED` | `ENV-001` | `bol-core::physics` + `evidence-ledger.md` |
| `RES-008` | Inventory & Entities | `ItemStackRequest`/`Response`, `CraftingData`, actors, combat | `AGT-RES-008` | report | `VERIFIED` | `ENV-001` | Consolidated in `system-taxonomy.md` |
| `RES-009` | UI & Commands | Ore UI vs JSON UI, forms, commands, `§0`–`§v`, `.lang`, PUA glyphs | `AGT-RES-009` | report | `VERIFIED` | `ENV-001` | `bol-text` + ADR-0007 |
| `ARCH-001` | Architecture | Workspace architecture, 7 ADRs, `layers.json` & CI guards | `ORCH-00` | `arch/wave1-kb-and-workspace` | `READY_FOR_INTEGRATION` | `RES-001`..`RES-009` | `check_layers.py` & `check_public_tree.py` OK |
| `TAX-001` | Reverse Engineering | Living recursive system taxonomy + open unknowns backlog | `ORCH-00` | `arch/wave1-kb-and-workspace` | `READY_FOR_INTEGRATION` | `RES-001`..`RES-009` | `docs/research/system-taxonomy.md` |
| `IMPL-001` | Core Foundation | 6 headless safe-Rust crates (`core`, `codec`, `nbt`, `raknet`, `text`, `world`) | `ORCH-00` | `arch/wave1-kb-and-workspace` | `READY_FOR_INTEGRATION` | `ARCH-001` | Reviewed by `REV-001`; all fixes applied & tested |
| `REV-001` | QA / Security | Independent adversarial review of 6 crates & Python guards | `AGT-REV-001` | N/A (read-only) | `VERIFIED` | `IMPL-001` | 0 CRIT, 5 HIGH, 7 MED, 3 LOW (fixed & re-tested) |
| `IMPL-002` | RakNet Networking | UDP dual-stack IPv4/IPv6 socket driver, RTT/CC, retransmit, connected control | TBD | TBD | `DISCOVERED` | `IMPL-001` | Next milestone |
| `IMPL-003` | Bedrock Protocol | `bol-protocol` (`766` framing, deflate/snappy, `AES-256-CTR`, login/world/play) | TBD | TBD | `DISCOVERED` | `IMPL-001`, `UNK-001`..`004` | Next milestone |
| `IMPL-004` | Authentication | `bol-auth` (offline ES384 chain + Microsoft/XBL device-code + `keyring`) | TBD | TBD | `DISCOVERED` | `IMPL-001`, `RES-004` | Next milestone |
| `IMPL-005` | World & Storage | `bedrock-crustaceans/leveldb` persistence adapter + `Data3D` biome decoder | TBD | TBD | `DISCOVERED` | `IMPL-001`, `UNK-005`..`006` | Next milestone |
| `IMPL-006` | Rendering / Linux | `bol-render` (`wgpu` GL-first + Vulkan) + `bol-assets` fallback + `bol-client` | TBD | TBD | `DISCOVERED` | `IMPL-001`, `UNK-012` | Requires Linux dev headers |
