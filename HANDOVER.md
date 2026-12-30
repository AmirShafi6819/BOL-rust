# HANDOVER — Wave 26: World Metadata Defaults + World Directory Lifecycle (`IMPL-029`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave26-world-lifecycle` (stacked on `feat/wave25-world-leveldat@40ae4a8`; PR TBD)
**Scope:** Extends `bol-world` `level.dat`/`WorldDirectory` with PMMP-verified world creation defaults, required inline metadata validation, save-time version refresh, and safe on-disk world lifecycle (`create`, `open_existing`, `save`, `delete`). No dependency changes, no `unsafe`, synthetic clean-room fixtures only.

## 1. What was implemented

- **`crates/bol-world/src/level_dat.rs`:**
  - `WorldGenerator::{Infinite, Flat}` with `legacy_id()` (`1`/`2`) and `name()` (`"normal"`/`"flat"`), plus `GENERATOR_LIMITED/INFINITE/FLAT` constants and `LEVEL_DAT_NETWORK_VERSION_MODERN = 766`.
  - `WorldCreationOptions` mirroring pinned PMMP `5.44.3` `WorldCreationOptions` / `BedrockWorldData::generate` defaults: difficulty `2`, infinite generator, empty `generatorOptions`, spawn `[256, 70, 256]`, current Unix `LastPlayed`, target `TargetVersion::PRIMARY` (1.21.51); builder methods `with_difficulty`, `with_generator`, `with_generator_options`, `with_spawn`, `with_last_played`, `with_target`; `target_version_array` returns `[1,21,51,0,0]` / `[1,21,50,0,0]`.
  - `LevelDat::new_world(&WorldCreationOptions)` emits all 30 PMMP `generate` tags sorted via `BTreeMap` (`DayCycleStopTime=-1`, `Difficulty`, `ForceGameType=0`, `GameType=0`, `Generator`, `LastPlayed`, `LevelName`, `NetworkVersion=766`, `RandomSeed`, `SpawnX/Y/Z`, `StorageVersion=10`, `Time=0`, `commandsEnabled=1`, `eduLevel=0`, `falldamage=1`, `firedamage=1`, `generatorName`, `generatorOptions`, `hasBeenLoadedInCreative=1`, `immutableWorld=0`, `lastOpenedWithVersion` Int list, `lightningLevel=0.0`, `lightningTime=0`, `pvp=1`, `rainLevel=0.0`, `rainTime=0`, `spawnMobs=1`, `texturePacksRequired=0`).
  - `LevelDat::validate_world_metadata()` requires inline Int `StorageVersion` and `NetworkVersion`; rejects storage `> 10`, network `> 766`, accepts older values (matching PMMP load checks). New typed `LevelDatError::{MissingRequiredTag(&'static str), UnsupportedStorageVersion{found,supported}, UnsupportedNetworkVersion{found,supported}}`.
  - `LevelDat::mark_saved(target)` refreshes `StorageVersion`, `NetworkVersion`, and `lastOpenedWithVersion` (PMMP `save` behavior; PMMP-specific `PMMPDataVersion` intentionally not written).
- **`crates/bol-world/src/storage.rs` (feature `leveldb-storage`):**
  - `WorldDirectoryError::{Metadata, AlreadyExists, NotAWorld}`.
  - `WorldDirectory::create(root, &options)`: allows absent or empty directories; rejects files/symlinks/non-empty dirs/any existing `level.dat` or `db` without modification; creates `db/` + LevelDB + generated `level.dat`, with rollback of created directories on failure.
  - `WorldDirectory::open_existing(root)`: requires valid layout (`level.dat` file + `db/` dir), decodes and validates metadata, then opens LevelDB without creating; surfaces `NotAWorld`, `LevelDat`, `Metadata`, or `Storage` errors clearly.
  - `WorldDirectory::save(&mut self, &dat)`: validates metadata first, flushes LevelDB, then atomically rewrites `level.dat`; invalid metadata leaves existing directory/file untouched.
  - `WorldDirectory::delete(root)`: returns `false` if path is missing; requires root directory plus real (non-symlink) `level.dat` file and `db/` directory, else `NotAWorld` leaving data untouched; removes the world directory only on valid layout.
- **`crates/bol-world/src/lib.rs`:** exports new constants, `WorldGenerator`, `WorldCreationOptions`, and `target_version_array`.

## 2. Tests

- `crates/bol-world/tests/level_dat.rs` (7 tests, +2): `new_world_metadata_matches_pinned_pmpm_defaults_and_roundtrips` (all 30 tags/accessors, encode/decode, `mark_saved`, target arrays, default options); `world_metadata_validation_requires_versions_and_rejects_future_ones` (missing/wrong type/future storage/network, legacy acceptance).
- `crates/bol-world/src/storage.rs` feature unit tests (16 total, +3): on-disk create -> metadata -> record -> close -> reopen -> save/rename/version refresh -> record persistence -> reopen -> delete; create rejection for non-empty/file targets and missing parent, empty-dir acceptance and no recreate; open_existing rejection for missing/non-world/malformed/future metadata, delete safety for symlinked root and symlinked `level.dat`.

## 3. Verified gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (all pass; `bol-world` 5 lib + 7 integration default)
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (16 unit + 7 integration pass)
- `python3 tools/check_layers.py` (15 crates), `python3 tools/check_public_tree.py`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5` (exit 0, hardware GL radeonsi, 27 buckets, 18 drawn / 9 culled)

## 4. Deferred / known limits

- Live BDS `level.dat_old` backup/crash recovery, `levelname.txt`, and concurrent-process lock semantics are not implemented; `UNK-006` records these as open.
- `levelname.txt` / world list UI and runtime client world selection/open remain future client work; `bol-client` still renders the deterministic demo scene.
- `create` metadata uses target `NetworkVersion = 766` rather than PMMP 5.44.3's current 924 because this project targets Bedrock 1.21.50/1.21.51 (`protocol 766`).

## 5. Evidence and docs

- `EV-042` (pinned PMMP `5.44.3` world generation/load/save/isValid semantics + lifecycle tests), parity `SYS-05`, taxonomy `BOL.07.06`, `UNK-006`, `PROGRESS.md`.
