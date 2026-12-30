# HANDOVER — Wave 29: Legacy Chunk Actor Lists (`IMPL-032`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave29-legacy-actor-list` (from `feat/wave28-actor-storage@67c5478`; PR #51, stacked on PR #50)
**Scope:** Complete actor storage coverage by adding legacy inline chunk `0x32` entity lists alongside modern `digp`/`actorprefix`, unify chunk actor loading, and canonicalize stamped embedded storage-key string tags. No new dependencies, no `unsafe`.

## 1. What was implemented

- **`crates/bol-world/src/actors.rs`:**
  - `MAX_LEGACY_ENTITY_BYTES = 16 MiB`; `ActorError::LegacyEntitiesTooLarge { len, limit }`.
  - `decode_legacy_actors(&[u8]) -> Result<Vec<ActorRecord>, ActorError>`: parses concatenated uncompressed Disk LE unnamed-root NBT compounds with no count/length prefix until exhaustion; rejects oversize input, truncated/invalid NBT, and non-compound roots.
  - `encode_legacy_actors(&[ActorRecord]) -> Result<Vec<u8>, ActorError>`: concatenates `ActorRecord::encode` outputs in order, enforcing the total cap.
  - `ActorRecord::stamp_new_actor` now writes the embedded `StorageKey` as `Tag::String` when key bytes are valid UTF-8 and `Tag::RawString` otherwise, giving canonical encode/decode equality for every formula-A key.
- **`crates/bol-world/src/storage.rs` (feature `leveldb-storage`):**
  - `ChunkActors` gains `legacy: Vec<ActorRecord>`.
  - `WorldStore::load_legacy_chunk_actors` (missing record -> empty list; malformed -> `ActorStoreError::Codec`) and `save_legacy_chunk_actors` (writes chunk tag `0x32` payload; empty slice deletes the key).
  - `WorldStore::load_chunk_actors` now returns modern digest `present`/`missing` plus decoded `legacy` records in one call.
- **`crates/bol-world/src/lib.rs`:** re-exports `MAX_LEGACY_ENTITY_BYTES`, `decode_legacy_actors`, `encode_legacy_actors`.

## 2. Tests

- `bol-world` without feature: 11 lib unit tests + 2 always-on `tests/actor_storage.rs` integration tests.
- `bol-world --features leveldb-storage`: 26 lib unit tests (new legacy codec roundtrip/errors/caps + storage legacy persist/merge/delete/malformed test), 3 `actor_storage` integration tests (feature WorldDirectory reopen now roundtrips modern zombie/skeleton/piglin plus a legacy bat), 7 `level_dat` integration tests.
- Workspace and hardware GL smoke behavior unchanged.

## 3. Verified gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (26 + 3 + 7 pass)
- `python3 tools/check_layers.py`, `python3 tools/check_public_tree.py`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5`

## 4. Deferred / known limits

- Per-chunk orphan `actorprefix` record GC when regenerating digests.
- Collision-reserving actor session ID allocation and client/runtime world loading.
- Legacy list decode builds all records in memory up to the 16 MiB cap.

## 5. Evidence and docs

- `EV-045`, `IMPL-032`, parity `SYS-05`, taxonomy `BOL.07.02`, `PROGRESS.md`.
