# HANDOVER — M2-001 chunk streaming on PR #53; M1-004 integrated on main

**Date:** 2026-12-30
**Branch / PR:** `arena/ada16544-bol-rust` (PR #53, onto `main` = `3b3e66f`, which includes PR #60 M1-004; earlier PR #57 full `StartGame` codec, PR #58 M1-003 resource-pack transfer, and PR #59 M1-003 docs are also included)
**Scope:** PR #53 carries the M2-001 chunk-streaming increment (session `LevelChunk` capture + `ChunkColumn` assembly + driver passthrough) on top of the merged M1-001 connection driver (#55), docs reconciliation (#56), M1-002 full `StartGame` codec (#57), M1-003 resource-pack transfer (#58), and M1-004 client connection flow (#60). The earlier standalone client connect mode was superseded by M1-001's `ClientConnection`; M1-004 now provides the client-facing flow on top of that driver.

## 1. What is on this branch (vs main `3b3e66f`)

- **`crates/bol-session`**: `LEVEL_CHUNK_ID` capture in `Spawning`/`Playing` (bounded `MAX_PENDING_CHUNKS = 4096`, `SessionError::ChunkQueueOverflow`), `take_chunks`/`pending_chunks` on `GameClientSession` AND `ClientConnection` passthrough, `LevelChunk` + `SUBCHUNK_REQUEST_MODE_*` re-exports (no direct client->protocol edge), loopback test extended with chunk capture/drain asserts. The merge also includes main's `test-support` fake-server module.
- **`crates/bol-world`**: `chunk_from_network_payload` (SubChunk records via `SubChunk::decode_prefix`, tag-less `Data3D` via `Data3D::decode_prefix`, Network LE NBT block entities), `ByteReader::advance`, `ChunkError::NetworkPayloadTruncated`; 3 new network-payload tests.
- **Docs**: registry `M2-001` (TESTING), `EV-053` (renumbered from `EV-051` because main's PR #60 assigned `EV-051` to the M1-004 client flow and `EV-052` to its X11 smoke fix), parity `SYS-06` (M2-001 network assembly) + `SYS-07` (#57 registries), PROGRESS session section (stale `IMPL-035` id corrected to `M2-001`).

## 2. Verification status

- **Local execution: 27/27 `bol-world` tests pass** (std-only rustc 1.101 chain; sandbox has no crates.io egress, so CI remains the full-workspace gate).
- PR #53 Rust + CI were green at `64fdf88` before this merge; the temporary dump steps have been removed from both workflows. A fresh CI run is required on the merge commit containing main `3b3e66f`.
- Main integration: PR #60 added the M1-004 `--server`/`--username`/`--run-seconds` client flow, background `ServerWorker`, ADR-0009, `bol-session` `test-support`, and real-window loopback smoke coverage.
- Live-BDS verification (M1-006 + M2 acceptance) remains BLOCKED pending a user-hosted server.

## 3. Main integration included from PR #60

- `crates/bol-client/src/server_connection.rs`: `ServerWorker` owns `ClientConnection` on a named background thread, retries with exponential backoff, communicates through `mpsc` + winit user events, and shuts down with `disconnect()` + join.
- `crates/bol-client/src/app.rs`: explicit offline `--server HOST:PORT`, optional `--username NAME`, bounded `--run-seconds S`; no Microsoft fallback.
- `crates/bol-session/src/testing.rs`: `test-support` exposes the loopback `FakeBedrockServer` used by session and client integration tests.
- Evidence `EV-051` records the M1-004 client connection flow; `EV-052` records the deterministic bounded-smoke cursor-grab fix. Limitations remain: offline servers only, downloaded packs are not yet cached/consumed into `PackStack`/atlas (`M1-007`), and official BDS acceptance is still `M1-006`.

## 4. Exact next tasks (in order)

1. Finish merging main `3b3e66f` into this branch, get PR #53 CI green at the merge commit, then land PR #53.
2. M2 step two: attach decoded columns to the renderer — drain `ClientConnection::take_chunks` in a unified client loop and feed the wave-25 `ChunkStreamer`/upload path; block-palette translation to render tiles (`StartGame.block_palette` from #57 supplies the palette).
3. M1-007 (client resource-pack consumption: on-disk cache, verified pack handoff) is the next pack-flow gap on the client side.
4. Use M1-004's `ClientConnection`-based client flow as the foundation for the unified loop, not the old standalone loop.
5. Live-BDS acceptance (M1-006) needs the owner's server; Microsoft auth (M1-005) needs the owner's account interaction (stop and ask).
