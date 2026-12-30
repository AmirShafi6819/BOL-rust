# HANDOVER — M1-001 integrated; M2-001 chunk streaming on PR #53

**Date:** 2026-12-30
**Branch / PR:** `arena/ada16544-bol-rust` (PR #53, onto `main` = `f780680`)
**Scope:** PR #53 now carries the M2-001 chunk-streaming increment (session capture + `ChunkColumn` assembly + driver passthrough) rebased on the merged M1-001 connection driver (#55) and the docs reconciliation (#56). The earlier standalone client connect mode was superseded by M1-001's `ClientConnection` and removed from the branch during the merge (M1-004 stays `DISCOVERED` for a client-facing flow on top of the driver).

## 1. What is on this branch (vs main)

- **`crates/bol-session`**: `LEVEL_CHUNK_ID` capture in `Spawning`/`Playing` (bounded `MAX_PENDING_CHUNKS = 4096`, `SessionError::ChunkQueueOverflow`), `take_chunks`/`pending_chunks` on `GameClientSession` AND `ClientConnection` passthrough, `LevelChunk` + `SUBCHUNK_REQUEST_MODE_*` re-exports (no direct client->protocol edge), loopback test extended with chunk capture/drain asserts.
- **`crates/bol-world`**: `chunk_from_network_payload` (SubChunk records via `SubChunk::decode_prefix`, tag-less `Data3D` via `Data3D::decode_prefix`, Network LE NBT block entities), `ByteReader::advance`, `ChunkError::NetworkPayloadTruncated`; 3 new network-payload tests.
- **Docs**: registry `M2-001` (TESTING), `EV-049`, parity `SYS-06` updated (network assembly + still-unverified heightmap order), PROGRESS session section.

## 2. Verification status

- **Local execution: 27/27 `bol-world` tests pass** (std-only rustc 1.101 chain; sandbox has no crates.io egress, so CI remains the full-workspace gate).
- CI on PR #53 must be green for the merge commit; debugging trail for log-blind CI is in git history (annotation-dump pattern).
- Live-BDS verification (M1-006 + M2 acceptance) remains BLOCKED pending a user-hosted server.

## 3. Exact next tasks (in order)

1. Land PR #53 (merge commit CI green). Note: another session merged PRs #54/#55/#56 while this branch worked — keep rebasing/merging main before every push.
2. M2 step two: attach decoded columns to the renderer — drain `ClientConnection::take_chunks` in a unified client loop and feed the wave-25 `ChunkStreamer`/upload path; block-palette translation to render tiles.
3. M1-002 (full `StartGame` codec) and M1-003 (pack data/chunk packets) are the next protocol gaps blocking real spawn flows.
4. M1-004 client flow (`--server`) should be re-introduced ON TOP of `ClientConnection` (thin binary wrapper), not the old standalone loop.
5. Live-BDS acceptance (M1-006) needs the owner's server; Microsoft auth (M1-005) needs the owner's account interaction (stop and ask).
