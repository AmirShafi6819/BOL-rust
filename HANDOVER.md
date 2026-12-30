# HANDOVER — Wave 25: `level.dat` Metadata Codec + World Directory (`IMPL-028`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave25-world-leveldat` (from `main@4d8d2a6`; PR TBD)
**Scope:** Bounded Bedrock `level.dat` header + Disk Little-Endian NBT root compound codec with file I/O (`crates/bol-world/src/level_dat.rs`) and feature-gated on-disk `WorldDirectory` (`level.dat` + `db/`) wrapping the existing `WorldStore` (`crates/bol-world/src/storage.rs`). No dependency changes; synthetic clean-room fixtures only.

## 1. What was implemented

- **`crates/bol-world/src/level_dat.rs`:**
  - Constants `LEVEL_DAT_FILE_NAME = "level.dat"`, `LEVEL_DAT_VERSION_MODERN = 10`, `LEVEL_DAT_HEADER_LEN = 8`, `MAX_LEVEL_DAT_BYTES = 16 MiB`, `MAX_LEVEL_DAT_FILE_BYTES = 8 + 16 MiB`.
  - `LevelDat { format_version: i32, data: BTreeMap<String, Tag> }` with strict `decode(&[u8])` / `encode() -> Result<Vec<u8>, LevelDatError>`: requires `>= 8` header bytes, non-negative exact `nbt_length` matching remaining bytes, `<= 16 MiB`, non-empty payload, uncompressed Disk LE NBT root `TAG_Compound`, and no trailing bytes after root end. `LevelDatError::{Codec,Nbt,TruncatedHeader,EmptyPayload,LengthMismatch,PayloadTooLarge,TrailingBytes}`.
  - Metadata accessors: `level_name`, `storage_version`, `network_version`, `game_type`, `difficulty`, `generator`, `random_seed`, `spawn_position`, `time` (Long or legacy Int), `last_played`, `generator_name`, `generator_options`, `last_opened_with_version` (int list).
  - `read_from_file` checks file metadata length against the cap before reading, then caps the actual read (`take(limit + 1)`); `LevelDatFileError::{Io,Codec,TooLarge}`.
  - `write_to_file` encodes first, then atomically writes a same-directory `.level.dat.tmp-<pid>-<seq>` file with `create_new`, `write_all`, `sync_all`, `rename`, removing the temp file on failure; existing target untouched if encode or write fails.
- **`crates/bol-world/src/storage.rs` (feature `leveldb-storage`):**
  - `WORLD_DB_DIR_NAME = "db"`; `WorldDirectoryError::{Storage,LevelDat,Io}`; `WorldDirectory::{open,root,level_dat_path,db_dir,read_level_dat,write_level_dat,store_mut,close}`; `is_valid_world_dir(root)` checks `level.dat` file + `db/` directory (mirrors pinned PMMP `LevelDB::isValid`). `open(root, create_if_missing)` creates `root/db` only when requested and never implicitly creates `level.dat`.
- **Exports (`crates/bol-world/src/lib.rs`):** `pub mod level_dat`; re-exports constants, `LevelDat`, errors; feature-gated re-exports of storage/`WorldDirectory` items.

## 2. Tests

- New `crates/bol-world/tests/level_dat.rs` (5 integration tests): independent 329-byte synthetic golden fixture round-trip with byte-level header/root checks and all metadata accessors; missing/wrong-type accessor behavior; malformed header/payload matrix (truncated, empty, negative length, oversize, length mismatch both directions, trailing bytes inside payload, non-compound root, truncated NBT, unknown tag); encode cap + atomic overwrite preserving prior file and leaving no temp files; bounded file I/O (missing, malformed, sparse >16 MiB+8 rejected from metadata, missing parent).
- `crates/bol-world/src/storage.rs` (13 unit tests with feature): new `world_directory_roundtrips_level_dat_and_records_on_disk` (create world, missing metadata error, write metadata, chunk+actor records, close, reopen, verify records/metadata, rewrite metadata + second record, close, reopen again) and `world_directory_open_without_create_rejects_missing_world` (missing root fails in storage; `is_valid_world_dir` requires both `level.dat` file and `db/` dir).

## 3. Verified gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (all pass)
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (13 unit + 5 integration pass)
- `python3 tools/check_layers.py` (15 crates), `python3 tools/check_public_tree.py`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5` (exit 0, hardware GL radeonsi, 27 buckets, 18 drawn / 9 culled)

## 4. Deferred / known limits

- `level.dat_old` backup/crash recovery, deletion, `levelname.txt`, and live BDS save locking are not implemented; `level.dat` is metadata-only (chunk/actor persistence remains in `WorldStore`).
- Header `format_version` is preserved on decode/encode and validated only as `i32`; PMMP ignores the first 4 header bytes on load, and required inline tags (`StorageVersion`/`NetworkVersion`) are exposed via accessors but not mandatory for decoding minimal compounds.
- Tag `0x41` semantics and live `1.21.50`/`1.21.51` BDS `level.dat` remain tracked under `UNK-006`.

## 5. Evidence and docs

- `EV-041` (pinned PMMP `5.44.3` `BedrockWorldData.php` + `WorldDataVersions.php`), parity `SYS-05`, taxonomy `BOL.03.05` / `BOL.07.06`, and `UNK-006` updated.
