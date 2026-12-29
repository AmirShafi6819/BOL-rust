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
| `IMPL-002` | RakNet Networking | UDP dual-stack IPv4/IPv6 helper, `ConnectedPacket`, hardened Sans-I/O `ClientSession` | `ORCH-00` | `feat/wave2-net-proto-auth` | `READY_FOR_INTEGRATION` | `IMPL-001`, `VER-002` | Reviewed by `REV-002`; fixes applied |
| `IMPL-003` | Bedrock Protocol | `bol-protocol` (`766` raw DEFLATE, `AES-256-CTR`, checksum, `0xC1`/`0x8F`/`0x01`–`0x05`, `BatchCodec`) | `ORCH-00` | `feat/wave2-net-proto-auth` | `READY_FOR_INTEGRATION` | `IMPL-001`, `VER-001` | Reviewed by `REV-002`; fixes applied |
| `IMPL-004` | Authentication | `bol-auth` (P-384 SPKI/ECDH, ES384 JWT chain w/ root-anchor fix, offline login, MS/XBL types) | `ORCH-00` | `feat/wave2-net-proto-auth` | `READY_FOR_INTEGRATION` | `IMPL-001`, `RES-004` | Reviewed by `REV-002`; CRIT root-spoof fixed |
| `VER-001` | Bedrock Protocol | Verify `UNK-001`/`003`/`004` against pinned Mojang v766, `gophertunnel`, `PMMP`, `CloudburstMC` | `AGT-VER-001` | report | `VERIFIED` | `RES-002` | Raw DEFLATE, CTR, `0xC1`/`0x8F`/`0x01`–`0x05` |
| `VER-002` | RakNet Networking | Verify connected packets, padding & timing vs `go-raknet` & `CloudburstMC/Network` | `AGT-VER-002` | report | `VERIFIED` | `RES-003` | Pinned `0aa71904` & `025864f3` |
| `REV-002` | QA / Security | Independent Wave 2 security & wire review | `AGT-REV-002` | N/A (read-only) | `VERIFIED` | `IMPL-002`..`004` | 1 CRIT, 5 HIGH, 7 MED, 7 LOW (fixed CRIT/HIGH/key MED) |
| `VER-003` | Bedrock Protocol | Verify v766 post-login, pack, chunk & `0xA1` schemas | `AGT-VER-003` | report | `VERIFIED` | `VER-001` | Pinned `gophertunnel@e181313e71` + PR #331 + Mojang `3187c2b126` |
| `IMPL-007` | Gameplay / Physics | `bol-physics` (`f32` `Y->X->Z`, `0.5625` step, mining, `RewindBuffer`) | `ORCH-00` | `feat/wave3-physics-and-postlogin` | `READY_FOR_INTEGRATION` | `IMPL-001`, `RES-007` | 4/4 tests; manual audit |
| `IMPL-008` | Protocol / Session | `post_login.rs` (`0x06`/`0x07`/`0x08`/`0x3A`/`0x45`/`0x46`/`0x71`/`0x79`/`0xA1`) + `bol-session` loopback | `ORCH-00` | `feat/wave3-physics-and-postlogin` | `READY_FOR_INTEGRATION` | `VER-003`, `IMPL-002`..`004` | Full RakNet+766+ECDH+CTR loopback test |
| `REV-003` | QA / Security | Independent Wave 3 review | `AGT-REV-003b` | N/A (read-only) | `VERIFIED` | `IMPL-007`..`008` | 0 CRIT, 3 HIGH, 5 MED, 3 LOW (all fixed & re-tested) |
| `IMPL-009` | Assets | `bol-assets` (`manifest.json`, path-safe `PackStack`, terrain/flipbook/sound parsers, procedural fallback) | `ORCH-00` | `feat/wave4-assets-and-mesh` | `READY_FOR_INTEGRATION` | `IMPL-001`, `RES-006` | `REV-004` fixes applied; verified |
| `IMPL-010` | Rendering (CPU) | `bol-mesh` (12B packed vertices, neighbor/water culling, AO diagonal flip, frustum AABB) | `ORCH-00` | `feat/wave4-assets-and-mesh` | `READY_FOR_INTEGRATION` | `IMPL-001`, `RES-006` | `REV-004` fixes applied; verified |
| `REV-004` | QA / Security | Independent Wave 4 review (`bol-assets`, `bol-mesh`) | `AGT-REV-004` | N/A (read-only) | `VERIFIED` | `IMPL-009`..`010` | 0 CRIT, 2 HIGH, 5 MED, 3 LOW (fixed & re-tested) |
| `VER-004` | Bedrock Protocol | Verify `PlayerAuthInput` (`0x90`) & `StartGame` (`0x0B`) prefix v766 schemas | `AGT-VER-004` | report | `VERIFIED` | `VER-003` | Pinned `gophertunnel@e181313e71` & `pmmp@35.0.3` |
| `IMPL-011` | Protocol / CLI | `input.rs` (`0x90`, 65-bit `InputFlags65`, `0x0B` prefix), dynamic `runtime_id` in `bol-session`, `bol-cli` binary | `ORCH-00` | `feat/wave4-assets-and-mesh` | `READY_FOR_INTEGRATION` | `VER-004` | Smoke-tested `bol-cli version` |
| `IMPL-005` | World & Storage | `bedrock-crustaceans/leveldb` persistence adapter + `Data3D` biome decoder | TBD | TBD | `RESEARCHING` | `IMPL-001`, `UNK-005`..`006` | Confirmed real repo (`github.com/bedrock-crustaceans/leveldb`, Apache-2.0, sans-I/O engine + tokio/Bevy hosts); has an `mcpe` example registering zlib/raw-deflate compressor ids 2/4 matching `EV-008`. Not yet confirmed published on crates.io (README shows a git dependency). See `EV-021`. |
| `IMPL-006` | Rendering / Linux | `bol-render` (`wgpu` GL-first + Vulkan) + `bol-assets` fallback + `bol-client` | TBD | TBD | `DISCOVERED` | `IMPL-001`, `UNK-012` | Requires Linux dev headers |
