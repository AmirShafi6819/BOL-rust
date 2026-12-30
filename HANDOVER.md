# HANDOVER — Wave 28: Modern Actor Storage (`IMPL-031`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave28-actor-storage` (from `feat/wave27-world-listing@51235c6`; PR #50, stacked on PR #49)
**Scope:** Implement modern Bedrock actor storage (`digp` chunk digests + global `actorprefix` records) end-to-end in `bol-world`, with lossless non-UTF-8 NBT string support in `bol-nbt` and feature-gated `WorldStore` actor persistence. No dependency changes, no `unsafe`.

## 1. What was implemented

- **`crates/bol-nbt/src/lib.rs`:**
  - New `Tag::RawString(Vec<u8>)` variant for `TAG_String = 8` payloads that are not valid UTF-8. Valid UTF-8 still decodes to `Tag::String`; both encode with tag id `8` and raw length-prefixed bytes in Disk LE (`u16 LE`) and Network LE (`VarUInt32`), capped at `DEFAULT_MAX_STRING_LEN` on network read.
  - Required because modern actor records embed `EntityStorageKeyComponent.StorageKey` as a raw 8-byte NBT string whose bytes are frequently non-UTF-8.
- **`crates/bol-world/src/actors.rs` (new, always available):**
  - `ActorStorageKey` (8-byte key), `ACTOR_PREFIX = b"actorprefix"`, `ACTOR_DIGEST_PREFIX = b"digp"`, `ACTOR_STORAGE_KEY_LEN = 8`, `ACTOR_DIGEST_VERSION_TAG = 0x41`, `MAX_ACTOR_DIGEST_BYTES = 512 KiB` (`65,536` entries), `MAX_ACTOR_RECORD_BYTES = 16 MiB`.
  - `derive_actor_storage_key(unique_id, has_internal_components)` with the two corpus-pinned formulas (formula A with `internalComponents`: `BE32(-(id >> 32)) ++ BE32(id as i32)`; formula B without: `LE64((id as i32) as u32 as u64)`), wrapping safely for extreme `i64`.
  - `ActorRecord`: uncompressed Disk LE NBT compound with unnamed compound root, exact no-trailing-bytes, bounded size, `unique_id`, `storage_key`, `get`/`insert`, and `stamp_new_actor(unique_id) -> Result<ActorStorageKey, ActorError>` which writes `UniqueID`, ensures the `internalComponents.EntityStorageKeyComponent` compound path, writes the raw 8-byte `StorageKey` as `Tag::RawString`, rejects existing `UniqueID` (`AlreadyHasUniqueId`) and non-compound path fields (`ExpectedCompoundField`) without mutating the record.
  - `actor_storage_key_for_record`: embedded 8-byte `StorageKey` (String or RawString) preferred verbatim over `UniqueID` derivation.
  - `ActorDigest`: ordered unique key set; `decode` rejects malformed lengths, >512 KiB values, duplicates (via `BTreeSet`), `insert`/`remove`/`contains`/`keys`; flat codec `decode_actor_digest`/`encode_actor_digest`.
  - `encode_actor_storage_key`/`decode_actor_storage_key` (`actorprefix` + 8 key bytes).
  - `decode_actor_digest_version`/`encode_actor_digest_version` enforcing an exact one-byte value; typed `ActorError` implementing `Display`/`Error`.
- **`crates/bol-world/src/storage.rs` (feature `leveldb-storage`):**
  - `ActorStoreError { Storage, Codec, AlreadyInChunk }` and `ChunkActors { present, missing }`.
  - `WorldStore` actor methods: `load_actor_digest` (missing key -> empty digest), `save_actor_digest`, `load_actor_record` (`None` if absent), `save_actor_record`, `delete_actor_record`, `add_actor` (duplicate check -> `AlreadyInChunk`; pre-encodes enlarged digest before writing record so capacity failure leaves no orphan record; writes record before digest), `remove_actor` (updates digest before deleting record; returns `false` when not in digest), `load_chunk_actors` (resolves `digp` to records; missing records reported in `ChunkActors::missing`, malformed payloads error), `load_actor_digest_version`/`save_actor_digest_version` (chunk key tag `0x41`).
- **`crates/bol-world/src/lib.rs`:** module `actors`, re-exports codec types/functions, and feature-gated `ActorStoreError`/`ChunkActors`.

## 2. Tests

- `bol-nbt` 4 unit tests (existing roundtrip now includes non-UTF-8 `Tag::RawString` in both Disk LE and Network LE).
- `bol-world` without feature: 10 lib unit tests + 1 always-on `tests/actor_storage.rs` codec integration test.
- `bol-world --features leveldb-storage`: 24 lib unit tests (includes 5 `actors` tests and 2 new storage actor tests: persistence/reopen + full-digest no-orphan capacity), 2 `actor_storage` integration tests (one feature-gated on-disk `WorldDirectory` create/add/close/reopen/remove), 7 `level_dat` integration tests unchanged.
- Existing workspace tests and hardware GL client smoke remain unchanged and green.

## 3. Verified gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (all pass)
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (24 + 2 + 7 pass)
- `python3 tools/check_layers.py` (15 crates OK)
- `python3 tools/check_public_tree.py` (OK)
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5` (exit 0, hardware GL radeonsi, 27 buckets, 18 drawn, 9 culled)

## 4. Deferred / known limits

- Legacy inline chunk `0x32` entity list codec/merging remains separate.
- Collision-reserving actor session ID allocation beyond caller-supplied `UniqueID` remains deferred (caller chooses IDs; `stamp_new_actor` refuses overwriting existing IDs).
- Client/runtime world loading and actor playback remain deferred; this wave is codec + `WorldStore` persistence only.
- `0x41` version byte is validated for length only; any single byte round-trips (corpus values are all `0`).
- Actor records preserve tag values but `Tag::Compound` is a sorted `BTreeMap`, so encoding reorders compound keys deterministically rather than preserving original on-disk field order.

## 5. Evidence and docs

- `EV-044`, `IMPL-031`, parity `SYS-05`, taxonomy `BOL.07.02`, open unknown `UNK-006` update, `PROGRESS.md`.
