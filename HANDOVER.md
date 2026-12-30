# HANDOVER — Milestone 1 in progress (`M1-001`..`M1-005`, `M1-007` merged; `M1-008` ready; `M1-006` blocked on BDS / live sign-in)

**Date:** 2026-12-31
**Main verified at:** `c24230a` (docs sync for M1-005; 11-stage `tools/verify.sh` passed 73s)
**Working branch convention:** feature branch + PR only; never commit directly to `main`.
**Active branch:** `feat/raknet-security-cookie` (RakNet security-cookie handshake + negative client GUID; ready for verify/merge).

## 1. What is done and verified

### PR backlog cleanup and docs reconciliation (completed)
- Merged: PR #38, #40, #36, #42, #43, #44, #39, and world stack #46 -> #48 -> #49 -> #50 -> #51 -> #52 (`IMPL-028`..`IMPL-033`); closed superseded PRs.
- PR #54 (`de9821c`): fixed debug-build `u8` addition overflow in `crates/bol-render/tests/per_face_tint.rs`.
- PR #56 (`f780680`): reconciled `README.md`, `HANDOVER.md`, `PROGRESS.md`, parity matrix, roadmap, task registry, evidence ledger (`EV-048`), risk register; added 11-stage `tools/verify.sh`.

### M1-001: Live UDP client connection driver (PR #55, merged `726779c`)
- `bol-session::ClientConnection` over `std::net::UdpSocket` uniting `bol-raknet::ClientSession` + `GameClientSession`: non-blocking poll/tick, ping/pong keepalive, timeouts, clean disconnect, lifecycle events.
- `crates/bol-session/tests/live_connection.rs`: real loopback UDP fake server covering handshake, ACK/split, settings/compression, login + ECDH encryption, pack info/stack, full `StartGame`, RequestChunkRadius, spawn, stay-connected >750 ms, disconnect notification.
- Session wiring: `RequestChunkRadius` after `StartGame`, `ResourcePackStack` -> `Completed`, configured device UUID into offline login.

### M1-002: Full `StartGame` (`0x0B`) protocol-766 codec (PR #57, merged `210c38a`)
- ADR-0008: `bol-protocol` L2 (`bol-codec`, `bol-nbt`), `bol-session` L3; `tools/layers.json` and `docs/architecture/workspace.md` updated.
- `crates/bol-protocol/src/start_game.rs`: full encode/decode pinned to `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c` (`EV-049`): `LevelSettings`/`SpawnSettings`, game rules, experiments, Network LE NBT block palette, item table, player actor properties, UUID, `NetworkPermissions`; bounds/finite/trailing checks.
- `GameSessionEvent::StartGame(Box<StartGame>)`; loopback + live UDP tests updated.
- Verified on branch: fmt, workspace clippy `-D warnings`, `check_layers.py`, `check_public_tree.py`, full 11-stage `tools/verify.sh` passed on rerun (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-002b.log`). First full run failed stage 7 on two real-window `bol-client` smoke tests; both passed standalone and on rerun (suspected GPU/window timing flake, monitor if it recurs). CI green (`check`, `build`).

### M1-003: Resource-pack negotiation + required-pack download (PR #58, merged `cb8028f`)
- **Protocol** (`crates/bol-protocol/src/post_login.rs`, exports in `lib.rs`): `ResourcePackDataInfo` (`0x52` S->C), `ResourcePackChunkData` (`0x53` S->C with raw binary chunk payload), `ResourcePackChunkRequest` (`0x54` C->S), `resource_pack_type` constants `0..=8`, `MAX_RESOURCE_PACK_CHUNK_BYTES = 16 MiB`; exact-byte fixtures, roundtrip, every-prefix truncation, trailing, invalid pack type, SHA length != 32, oversize payload/string tests. `bol-protocol`: 16 unit + 5 integration.
- **Session** (`crates/bol-session/src/lib.rs`, `connection.rs`, dep `sha2 = "0.11"`):
  - Non-empty `ResourcePacksInfo` -> `SendPacks` with `UUID_Version` ids; empty -> immediate `HaveAllPacks`.
  - `ResourcePackDataInfo` -> validates transfer dimensions/bounds, requests chunk 0 with pack id from DataInfo; one outstanding chunk request; validates chunk pack id/index/offset/non-final size/final total; assembles archive; verifies raw 32-byte SHA-256 + compressed size; emits `GameSessionEvent::ResourcePackDownloaded { pack_id, size }`; stores `DownloadedResourcePack` (`pack_id`, `version`, `content_key`, `pack_type`, `data`); starts next pack or sends `HaveAllPacks` after all packs complete; `ResourcePackStack` accepted only after `HaveAllPacks`.
  - Bounds: chunk <= 16 MiB, chunks <= 65,536, per-pack <= 256 MiB, total <= 512 MiB, chunk_count == ceil(size / max_chunk_size). `SessionError::ResourcePack`; accessors `downloaded_resource_packs()`/`take_downloaded_resource_packs()` on `GameClientSession` + `ClientConnection`.
  - Loopback unit tests: two-pack multi-chunk transfer (non-UTF-8 bytes, events, request ordering, HaveAllPacks, Stack/Completed/Spawning, take accessor) and rejection matrix (SHA mismatch, wrong index, wrong offset, short non-final chunk, inconsistent chunk count, unknown pack, duplicate DataInfo, over-limit advertised pack). Live UDP fake server serves a 317-byte synthetic pack in 3 chunks and asserts `SendPacks` id, chunk requests `[0,1,2]`, verified downloaded data and events. `bol-session`: 4 unit + 2 integration.
  - Evidence `EV-050` (pinned `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`: `ResourcePack{DataInfo,ChunkData,ChunkRequest}Packet.php`, `types/resourcepacks/ResourcePackType.php`; `pmmp/PocketMine-MP 5.24.0`: `ResourcePacksPacketHandler.php`, `ZippedResourcePack.php`, `ResourcePack.php`); schema re-expressed, no code copied verbatim, no pack assets committed.
  - **Limitations / deferred:** encrypted packs (`content_key` non-empty) are stored/verified as wire bytes but not decrypted. On-disk cache + client `PackStack`/atlas consumption deferred to new task `M1-007` (client has no server connection flow until `M1-004`).
- Local checks: `bol-protocol` 16 unit + 5 integration pass; `bol-session` 4 unit + 2 integration pass; fmt + workspace clippy `-D warnings` pass; full 11-stage `tools/verify.sh` passed in 188s (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-003.log`); CI `check` x2 + `build` green; merged as PR #58 (`cb8028f`); branch deleted.

### M1-004: Desktop client server connection flow (PR #60, merged `3b3e66f`)
- **ADR-0009** (`docs/architecture/adr/0009-client-session-dependency-and-background-worker.md`): `bol-client` (L5) may depend on `bol-session` (L3); networking runs on a background thread, UI communicates via `mpsc` + winit `EventLoopProxy` user events. `tools/layers.json`, `tools/check_layers.py` (ignores self dev-dependency), `docs/architecture/workspace.md` updated.
- **Session test support:** `bol-session` non-default `test-support` feature exposes `bol_session::testing::{FakeBedrockServer, FakeServerReport, PACK_CHUNK_SIZE, PACK_UUID, PACK_VERSION, PACK_DATA_LEN}`; extracted from `tests/live_connection.rs`, which now uses it; `bol-session` self dev-dependency enables the feature. `bol-client` dev-depends on `bol-session` with `test-support`.
- **Client worker (`crates/bol-client/src/server_connection.rs`):** `ServerMessage` (`Connecting`, `Event`, `AttemptFailed`, `ReconnectScheduled`, `ShuttingDown`, `DisconnectedCleanly`, `Stopped`), deterministic `format_server_message`, `ServerWorker::spawn/try_recv/shutdown` owning `ClientConnection` on named thread `bol-server-connection`; exponential retry 250 ms -> 5 s; poll interval 20 ms; shutdown calls `ClientConnection::disconnect()` then joins. 3 unit tests (backoff, log formatting, retry on invalid endpoint + shutdown).
- **Client CLI/run loop (`crates/bol-client/src/app.rs`, `main.rs`):** `--server HOST:PORT`, `--username NAME` (requires `--server`, default `BolPlayer`), `--run-seconds S`; `EventLoop::with_user_event()` + proxy wakeups; worker started once in `resumed`; messages drained/logged on user events; worker shut down + joined after event loop on all exit paths; explicit offline mode only (no Microsoft fallback). 5 new unit tests for args/validation (`bol-client` 39 lib unit tests).
- **Real-window smoke (`crates/bol-client/tests/server_smoke.rs`):** spawns `bol-client --server 127.0.0.1:<port> --username BolSmoke --run-seconds 2 --width 96 --height 96` against `FakeBedrockServer`; asserts all lifecycle log lines (connect, MTU 1400, phases, encryption, login success, pack info/download 317 bytes/stack, `StartGame` world/entity 777, player spawn, playing, clean shutdown) and server report (protocol 766, handshake, `SendPacks`, chunk requests `[0,1,2]`, `HaveAllPacks`, completed, chunk radius, initialization, ping/pong, `disconnect_notification_seen`). `run_smoke.rs` extended for `--help`/invalid `--server`/orphan `--username`.
- **Deterministic smoke fix (`EV-052`):** bounded smoke runs (`--frames`/`--run-seconds`) skip cursor grab so X11 pointer-confine warp cannot inject synthetic mouse motion and rotate the capture camera (previously intermittent `corner_brightness=0`, 12/15/18 drawn buckets); 12/12 runs now deterministic (`drew 18/27`, center=304, corner=319). `EV-051` records the client connection flow.
- **Local checks:** `bol-session` 4 unit + 2 integration; `bol-client` 39 lib + 6 integration (5 `run_smoke` + 1 `server_smoke`, display available); fmt + workspace clippy `-D warnings`; full 11-stage `tools/verify.sh` passed in 81s (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-004.log`); CI `check` x2 + `build` green; merged as PR #60 (`3b3e66f`); branch deleted.
- **Limitations:** only explicit offline-mode servers (`online-mode=false`); client logs pack events but does not yet cache/consume downloaded packs into `PackStack`/atlas (`M1-007`); official BDS live acceptance remains blocked (`M1-006`).

### M1-007: Client resource-pack disk cache + `PackStack`/atlas consumption (PR #62, merged `3bd97d5`)
- **Cache (`crates/bol-assets/src/pack_cache.rs`, new; `sha2 = 0.11` dep):** `PackCache` content-addressed `<sha256>.mcpack` entries; defaults 64 entries / 256 MiB per entry / 512 MiB total; `with_limits` validates bounds; `store()` verifies and reuses existing matching entries (refreshing mtime), rejects oversized input before disk writes, evicts oldest-by-mtime entries to fit, writes atomically (temp + fsync + rename); `load_verified()` re-hashes and deletes corrupt/oversized entries and refuses symlinks/non-files; invalid digests rejected. 4 unit tests (`bol-assets` 38 unit total).
- **Session test support:** `FakeBedrockServer::start_with_pack(bytes)` serves a caller-provided non-empty synthetic archive (chunk count/SHA-256/DataInfo derived from bytes).
- **Worker -> UI:** `ServerMessage::DownloadedPacks { attempt, packs }` sent from `ClientConnection::take_downloaded_resource_packs()` after poll in `crates/bol-client/src/server_connection.rs`, with deterministic formatted summary.
- **Client wiring (`crates/bol-client/src/app.rs`):** new `--pack-cache-dir DIR` (optional, non-empty; cache opened/logged at startup). `process_server_messages` calls `apply_downloaded_packs`: encrypted (`content_key` non-empty) and non-resource (`pack_type != 6`) packs are logged and skipped for stack/atlas/cache; malformed archives are reported (stderr) without dropping the connection; valid archives become `PackLayer::from_archive_bytes` layers cached on disk (`stored`/`reused` logs); stack combines CLI layers (highest priority) then server packs in download order; atlas rebuilds and uploads via `Renderer::upload_terrain_atlas` with pack/fallback logs; renderer upload failure is fatal. 41 lib tests (2 new).
- **Real-window smoke (`crates/bol-client/tests/server_smoke.rs`):** `client_caches_applies_and_reuses_server_resource_pack` serves a clean-room STORE ZIP (manifest + `terrain_texture.json` + solid stone PNG) twice against one cache dir, asserting `stored` then `reused` cache logs, cache file bytes equal the archive, SHA-256 log, atlas `1 tile(s) from pack, 10 fallback tile(s)`, clean disconnect, and empty stderr. `run_smoke.rs` covers `--pack-cache-dir` usage error. `bol-client` 48 tests (41 lib + 5 `run_smoke` + 2 `server_smoke`).
- **Checks:** fmt clean; workspace clippy `-D warnings` clean; full 11-stage `tools/verify.sh` passed in 43s (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-m1-007.log`); CI `check` x2 + `build` green; merged as PR #62 (`3bd97d5`); merged `main` re-verified with all 11 stages in 144s (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-main-m1-007.log`).
- **Limitations:** encrypted packs (`content_key` non-empty) are still downloaded/hash-verified as wire bytes but not decrypted and are skipped for cache/atlas; server pack changes only replace the atlas on the next `DownloadedPacks` delivery (current packs kept if rebuild fails); no live BDS pack transfer yet (`M1-006`); no Mojang assets committed.

### M1-005: Legitimate Microsoft/Xbox Live device-code authentication (PR #64, merged `44f79bc`)
- **Merge:** `feat/m1-005-microsoft-auth` pushed; PR #64 opened; CI `check` x2 + `build` passed; merged as `44f79bc`; branch deleted. Full `tools/verify.sh` 11 stages passed on branch in 118s (`/tmp/opencode/bol-verify-m1-005.log`) and on merged `main` in 101s (`/tmp/opencode/bol-verify-main-m1-005.log`).
- **ADR-0005** (Accepted) governs device-code Live Connect -> Xbox Live (P-256 `ProofKey` signatures) -> XSTS -> `multiplayer.minecraft.net/authentication` -> 3-link Mojang-rooted P-384 chain, explicit offline/online separation, Linux Secret Service caching, and secret redaction.
- **`bol-auth`** (new modules `http.rs`, `proof_key.rs`, `credential_store.rs`, `client_data.rs`, `online.rs`, `microsoft.rs`; `offline.rs`/`jwt.rs`/`keys.rs` refactored):
  - Injectable `HttpTransport` (`ureq` + rustls/`webpki-roots` production, HTTPS-only, redirects disabled, timeouts; redacted zeroizing request/response), `CredentialStore` (`keyring` + pure-Rust `async-secret-service`/`async-io`/`crypto-rust` production + in-memory test store), `AuthEnvironment` (cancellation-aware system clock/sleep).
  - Live Connect device-code flow (`oauth20_connect.srf`, `Set-Cookie` pair, `oauth20_token.srf` polling with deadline/interval, refresh-token rotation, forced refresh) and cached refresh-token reuse with fallback to device code on invalid/expired/revoked grants.
  - P-256 `ProofKey` JWK + `ProofOfPossession` signatures (canonical `POST` path/body buffer with FILETIME timestamp), signed Xbox Live device/user/title/XSTS requests (canonical headers, `XErr` parsing), `multiplayer.minecraft.net/authentication` chain fetch, Mojang-root-validated 3-link prepared chain (client self-signed link + 2-link chain, `extraData.titleId` check) + matching ES384 `clientData`; up to 2 chain-fetch retries with forced refresh; typed redacted `AuthError`s; cancellation without offline fallback.
  - 29 unit tests (15 `microsoft.rs`, 4 `online.rs`, 2 each `http`/`proof_key`/`credential_store`, 2 `jwt`, 1 `keys`, 1 `offline`).
- **`bol-session`**: `GameClientSession::new_online` + shared `LoginMaterial`, `ConnectionConfig::online` sharing the session P-384 keypair and device UUID, `OnlineAuthMaterial`/`OnlineAuthenticator` production wrapper (re-exported auth facade so `bol-client` keeps no direct `bol-auth` edge), fake server captures raw login chain/`clientData`; 4 unit + 4 integration tests (loopback UDP 3-link chain + `clientData` signed by matching keypair; offline-mode/missing-material/nil-device rejection).
- **`bol-client`**: explicit `--online` flag (requires `--server`; rejects `--username`; default remains explicit offline mode), background worker authenticates via device-code prompt then connects, cancellation on shutdown, `AuthFailed` logged with no offline fallback; 44 lib tests (3 new) + 5 `run_smoke` (online usage errors) + 2 `server_smoke`.
- **Docs:** `EV-054`; parity SYS-02/03/04/08/17; task-registry `M1-005`; README; roadmap; workspace architecture; `UNK-010` partial update.
- **Limitations / pending:** live sign-in with the user's legitimate Microsoft account requires user interaction; online `clientData` full skin/device field parity unverified/unimplemented; strict online server `DeviceOS` policy unverified; OAuth revocation endpoint not implemented; official BDS online-mode acceptance remains `M1-006`.

### M1-008: RakNet security-cookie handshake + negative client GUID (ready for integration)
- **Branch:** `feat/raknet-security-cookie` off `main@c24230a`.
- **Trigger:** live third-party server `play.rlmc.ir:19132` (MOTD `1.26.70` / protocol `2259`) negotiates RakNet with `use_security=1`. Vanilla-modern/go-raknet servers send a per-connection cookie in `OpenConnectionReply1` and require it echoed with a 5-byte security prefix in `OpenConnectionRequest2`; go-raknet also rejects `ClientGUID >= 0` in OCR2 (blocking the IP briefly on error).
- **`bol-raknet`:** `OfflinePacket::OpenConnectionReply1` carries `cookie: Option<u32>` (encoded only when `use_security`), `OpenConnectionRequest2` carries `cookie: Option<u32>` (4-byte BE cookie + reserved 0 byte before server address), and `OfflinePacket::decode_ocr2(bytes, server_has_security)` decodes the security prefix; `ClientSession` stores the Reply1 cookie and echoes it in Request2 instead of closing with `unsupported RakNet security flag`. Tests: `secure_reply1_and_ocr2_roundtrip_with_cookie` (32-byte secure Reply1, 39-byte IPv4 OCR2) and `security_cookie_reply1_is_echoed_in_ocr2` (`bol-raknet` 14 lib).
- **`bol-session`:** `random_client_guid()` always returns a negative `i64`; test `generated_client_guid_is_always_negative`; `FakeServer` Reply1 updated (`bol-session` 5 unit + 4 integration).
- **Live probe:** reaches `NetworkSettings` -> encrypted login `LoginSuccess` -> `ResourcePacksInfo` (7 required encrypted packs) on `play.rlmc.ir:19132`. After `SendPacks` the server sends all 7 `ResourcePackDataInfo` in one batch but never answers `ResourcePackChunkRequest`; reference gophertunnel master probe (protocol 2259) reproduces the identical stall (`EV-056`/`UNK-013`), so it is not caused by this change. Skipping packs yields `ResourcePackStack` then `Disconnect` reason 41 `Connection to auth1 failed: Packet processing error (Error ID: 69e9-35a7-e8a8)`. Server was temporarily unreachable (UDP ping timeout over `arman-vpn`) at end of session.
- **Docs/evidence:** `EV-055` (security-cookie/negative-GUID wire + go-raknet source + live probe), `EV-056`/`UNK-013` (third-party pack stall), task-registry `M1-008`, parity SYS-01, README, roadmap, PROGRESS.
- **Limitations:** server-side pack stall and `auth1` disconnect unresolved; encrypted pack decryption still unimplemented; official BDS `M1-006` still blocked.

## 2. Milestone status

| Milestone | Status |
| :--- | :--- |
| M1 — Official BDS connect/login/encryption/packs/StartGame/persist connection | **In progress**: `M1-001` merged; `M1-002` merged; `M1-003` merged (PR #58); `M1-004` merged (PR #60); `M1-007` merged (PR #62); `M1-005` merged (PR #64; live account sign-in pending); `M1-008` ready for integration (security cookie + negative GUID); `M1-006` blocked on BDS |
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
- **M1-005 Microsoft sign-in live verification**: deterministic fake-transport coverage is complete; live sign-in requires user interaction with their legitimate Microsoft account. `DeviceOS`/platform-profile policy on strict online servers and revocation endpoint remain unverified (`UNK-010`).
- **Third-party protocol-2259 server (`play.rlmc.ir:19132`) pack stall (`UNK-013`)**: both our client and reference gophertunnel stall after 7 encrypted pack DataInfos; skipping packs triggers server echo `Connection to auth1 failed: Packet processing error`; server was temporarily unreachable via UDP at end of session. Not an official BDS.
- **Visual checks**: real-window rendering tests run on the host's `radeonsi` GL; checks needing human visual judgment or a real Bedrock client remain user-side.
- **Unmerged branch decision pending**: `test/low-memory-verification` has 8 commits after `ff29dd0` (no open PR); treat as unreviewed and do not merge blindly.
- **M1-003 unknowns**: encrypted pack (`content_key`) decryption/format unverified; only synthetic pack bytes tested; no live BDS pack transfer capture yet (`M1-006`).
- **M1-007 limitations**: encrypted packs (`content_key` non-empty) are not decrypted and are skipped for cache/atlas; cache applies to server packs only when `--pack-cache-dir` is passed; live official BDS acceptance still `M1-006`.

## 4. Exact next task

1. Run full 11-stage `tools/verify.sh` on `feat/raknet-security-cookie`, commit/push/PR #?, merge when green, then docs sync (`M1-008` -> `INTEGRATED`).
2. Ask the user to complete live Microsoft device-code sign-in with their legitimate account (`bol-client --online --server ...`), recording the online-mode acceptance result; retry `play.rlmc.ir:19132` when UDP path is reachable and investigate `UNK-013` (pack-chunk stall/auth1 disconnect) without bypassing auth.
3. **`M1-006` — Official BDS `1.21.51`/`1.21.50` live acceptance** once a legitimate BDS server is supplied; captures pack transfer/`StartGame`/persistence evidence (both offline and online mode).
4. For every PR: run `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`, `CARGO_BUILD_JOBS=2 cargo test --workspace`, feature-gated `bol-world` checks, and full `tools/verify.sh` on updated `main` after merge.

## 5. Useful context

- Repo: `https://github.com/AmirShafi6819/BOL-rust` (public). Repo visibility was confirmed and disclosed before any external code adaptation; no code copied verbatim.
- Host: 4 cores, ~4.8 GiB RAM; serial builds with `CARGO_BUILD_JOBS=2`, `RUST_TEST_THREADS=1`; hardware GL via `radeonsi`, Vulkan only `llvmpipe`; `DISPLAY=:0.0` available.
- Shared target dir: `/home/amirhossein/Desktop/BOL-rust/target` via `CARGO_TARGET_DIR`.
- `/tmp` is limited tmpfs; clean ephemeral files when full.
- Running session log: `/tmp/opencode/session-progress.md`; durable log: repo `PROGRESS.md`.
