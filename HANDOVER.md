# HANDOVER — M1-002 integrated on main; M2-001 chunk streaming on PR #53

**Date:** 2026-12-30
**Branch / PR:** `arena/ada16544-bol-rust` (PR #53, onto `main` = `cb8028f`, which adds PR #57 full `StartGame` codec and PR #58 M1-003 resource-pack transfer; PR #59 = M1-003 docs, merged)
**Scope:** PR #53 carries the M2-001 chunk-streaming increment (session `LevelChunk` capture + `ChunkColumn` assembly + driver passthrough) on top of the merged M1-001 connection driver (#55), docs reconciliation (#56), M1-002 full `StartGame` codec (#57), and M1-003 resource-pack transfer (#58). The earlier standalone client connect mode was superseded by M1-001's `ClientConnection` and removed from the branch (M1-004 stays `DISCOVERED` for a client-facing flow on top of the driver).

## 1. What is on this branch (vs main `9ca8933`)

- **`crates/bol-session`**: `LEVEL_CHUNK_ID` capture in `Spawning`/`Playing` (bounded `MAX_PENDING_CHUNKS = 4096`, `SessionError::ChunkQueueOverflow`), `take_chunks`/`pending_chunks` on `GameClientSession` AND `ClientConnection` passthrough, `LevelChunk` + `SUBCHUNK_REQUEST_MODE_*` re-exports (no direct client->protocol edge), loopback test extended with chunk capture/drain asserts. Merged cleanly on top of #57's full-`StartGame` session wiring.
- **`crates/bol-world`**: `chunk_from_network_payload` (SubChunk records via `SubChunk::decode_prefix`, tag-less `Data3D` via `Data3D::decode_prefix`, Network LE NBT block entities), `ByteReader::advance`, `ChunkError::NetworkPayloadTruncated`; 3 new network-payload tests.
- **Docs**: registry `M2-001` (TESTING), `EV-051` (renumbered twice: EV-049 = #57 StartGame wire layout, EV-050 = #58 pack transfer), parity `SYS-06` (M2-001 network assembly) + `SYS-07` (#57 registries), PROGRESS session section (stale `IMPL-035` id corrected to `M2-001`).

## 2. Verification status

- **Local execution: 27/27 `bol-world` tests pass** (std-only rustc 1.101 chain; sandbox has no crates.io egress, so CI remains the full-workspace gate).
- Main is green at `210c38a` (Rust + CI workflows, PR #57 merged).
- CI on PR #53 must be green at the merge commit before merging; debugging trail for log-blind CI is in git history (annotation-dump pattern; main's `ci.yml` also carries a format-diff dump step). Temporary dump steps currently in both workflows MUST be removed before merge.
- Live-BDS verification (M1-006 + M2 acceptance) remains BLOCKED pending a user-hosted server.

## 3. Exact next tasks (in order)

1. Merge main into the branch (done this session, commit up next), get PR #53 CI green, remove the temporary CI dump steps, land PR #53.
2. M2 step two: attach decoded columns to the renderer — drain `ClientConnection::take_chunks` in a unified client loop and feed the wave-25 `ChunkStreamer`/upload path; block-palette translation to render tiles (`StartGame.block_palette` from #57 supplies the palette).
3. M1-007 (client resource-pack consumption: on-disk cache, verified pack handoff) is the next pack-flow gap on the client side.
4. M1-004 client flow (`--server`) should be re-introduced ON TOP of `ClientConnection` (thin binary wrapper), not the old standalone loop.
5. Live-BDS acceptance (M1-006) needs the owner's server; Microsoft auth (M1-005) needs the owner's account interaction (stop and ask).
