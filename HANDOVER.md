# HANDOVER — Wave 30: Chunk Records (`IMPL-033`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave30-chunk-records` (from `feat/wave29-legacy-actor-list@8bdb373`; PR #52, stacked on PR #51)
**Scope:** Complete modern chunk-column storage end-to-end: full `Data3D` biome codec, signed-Y chunk column load/store/delete over a raw record-store trait implemented by `WorldStore`, strict SubChunk validation, finalization state, and block entities. Supersedes unmerged IMPL-027 PRs #45/#47 (signed-Y fix from #45 plus our stronger strictness/actor coexistence). No new dependencies, no `unsafe`.

## 1. What was implemented

- **`crates/bol-world/src/data3d.rs` (new):**
  - `Data3D` (`[i16; 256]` heightmap + 24 `BiomeSection`s), `BiomeSection::{uniform,get}`, `Data3D::biome(x, world_y, z)` over world Y `-64..=319`.
  - Wire format: section header `bpb << 1`; `bpb` in `{0,1,2,3,4,5,6,8,16}`; `bpb == 127` repeat-previous sentinel (clones previous, rejected first); `bpb == 0` single `i32 LE` biome id with omitted palette length/words; `bpb > 0` packed YZX `u32 LE` words + bounded `i32 LE` palette length + `i32 LE` ids; exactly 24 sections and no trailing bytes; encode validates indices/palette/bpb.
- **`crates/bol-world/src/subchunk.rs`:**
  - `SubChunk::decode` rejects trailing bytes; `SubChunk::encode` requires embedded Y for v9 (`MissingSubchunkY`) and rejects embedded Y on v8 (`UnexpectedSubchunkY`); palette length bounded by `1 << bpb` and volume on decode/encode.
- **`crates/bol-world/src/chunk.rs` (new):**
  - Constants `CHUNK_VERSION_1_18_30=40`, `CHUNK_VERSION_1_21_40=41`, `MIN_SUBCHUNK_Y=-4`, `MAX_SUBCHUNK_Y=19`, `MAX_BLOCK_ENTITIES_BYTES=16 MiB`.
  - `ChunkFinalization` one-byte `0x36` state (`0`/`1`/`2`, absent = `Done`).
  - `ChunkColumn { version, pos, dimension, data3d, subchunks: BTreeMap<i8, SubChunk>, finalization, block_entities }`; `section_y_for_world_y`; `set_subchunk`/`subchunk`/`remove_subchunk`; `block`/`biome`/`heightmap`.
  - `ChunkRecordStore::{get,put,delete}_record`, `ChunkRecordError`, typed `ChunkError`.
  - `load_chunk`: exact one-byte `0x2C`; legacy `0x76` -> `LegacyVersionRecord`; `Data2D` (`0x2D`) without `Data3D` -> `LegacyData2D`; 24-section `Data3D`; signed-Y `0x2F` records `-4..=19` (`-4 -> 0xFC`) with v9 embedded-Y match; one-byte finalization; concatenated LE NBT block entities `0x31` (16 MiB cap); `Ok(None)` only when no chunk record exists.
  - `store_chunk`: validates/encodes everything before first write; writes `Data3D`/subchunks/block entities/finalization; deletes absent records + legacy `0x76`/`0x2D`; writes `0x2C` last.
  - `delete_chunk`: removes all chunk-scoped tags for the column; returns whether a version/`Data2D` existed; leaves global `actorprefix`/`digp` to actor API.
- **`crates/bol-world/src/storage.rs`:** `impl<F: Files> ChunkRecordStore for WorldStore<F>`.
- **`crates/bol-world/src/keys.rs`:** corrected `0x36` doc to one byte.
- **`crates/bol-world/src/lib.rs`:** module/public exports for `chunk` and `data3d`.

## 2. Tests

- `bol-world` feature unit tests: 40 total (7 `data3d`, 5 `chunk`, 1 new storage on-disk `full_chunk_column_roundtrips_and_deletes_on_disk`, plus existing actor/keys/subchunk/storage tests).
- New `crates/bol-world/tests/chunk_records.rs`: 2 integration tests (always-on Data3D + signed-Y record-store roundtrip/bad-input/pre-write-validation; feature-gated `WorldDirectory` store/reopen/delete with modern actor coexistence).
- Existing `tests/actor_storage.rs` 3 and `tests/level_dat.rs` 7 unchanged.

## 3. Gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (43 `test result: ok` entries, 0 failures)
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (40 + 3 + 2 + 7 pass)
- `python3 tools/check_layers.py` (15 crates OK)
- `python3 tools/check_public_tree.py` (OK)
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5` (exit 0, hardware GL radeonsi, 27 buckets, 18 drawn, 9 culled)

## 4. Deferred / known limits

- Raw `Data3D` heightmap index order is exposed uninterpreted until a live save fixture verifies it.
- Multi-key chunk writes, deletes, and actor add/remove now commit as native LevelDB `WriteBatch` transactions. Power-loss durability still requires `flush`, cross-store transactions with `level.dat` are not atomic, and actor orphan GC assumes the caller is the sole writer between its snapshot scan and delete batch.
- Pre-1.18 legacy chunk (`0x76`/`Data2D`) upgrade/regeneration is rejected with typed errors, not migrated.
- Orphan `actorprefix` GC now uses a bounded single-snapshot scan plus one atomic delete batch (`collect_orphan_actor_keys`/`gc_orphan_actor_records`); collision-reserving actor ID allocator and client runtime world loading remain deferred.

## 5. Evidence and docs

- `EV-046`, `IMPL-033`, parity `SYS-05`, taxonomy `BOL.07.01`/`.03`/`.04`/`.05`, `UNK-005`/`UNK-006` resolution notes, `PROGRESS.md`.
