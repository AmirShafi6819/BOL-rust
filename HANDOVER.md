# HANDOVER — Wave 27: World Discovery & Listing (`IMPL-030`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave27-world-listing` (from `feat/wave26-world-lifecycle@aeb565e`; PR #49)
**Scope:** Extends `bol-world`'s feature-gated `WorldDirectory` work with resilient, deterministic world discovery: scan a worlds directory, validate each world directory/metadata, skip corrupt candidates with typed reasons, and return valid worlds sorted newest-first. No dependency changes, no `unsafe`.

## 1. What was implemented

- **`crates/bol-world/src/storage.rs` (feature `leveldb-storage`):**
  - `WorldInfo { root: PathBuf, metadata: LevelDat }` with `level_name()` convenience accessor.
  - `SkippedWorld { path: PathBuf, error: WorldDirectoryError }`.
  - `WorldList { worlds: Vec<WorldInfo>, skipped: Vec<SkippedWorld> }` (derives `Default`).
  - `list_worlds(worlds_root) -> Result<WorldList, WorldDirectoryError>`:
    - reads `worlds_root` (I/O errors propagate; empty root yields empty list);
    - considers only real directories via `DirEntry::file_type()` (regular files and symlinks ignored, never followed);
    - validates each dir with `is_valid_world_dir` (`level.dat` file + `db/` dir), skipping with `WorldDirectoryError::NotAWorld` on mismatch;
    - reads metadata via bounded `LevelDat::read_from_file`, skipping with `WorldDirectoryError::LevelDat` on codec/I/O error;
    - validates inline metadata via `LevelDat::validate_world_metadata`, skipping with `WorldDirectoryError::Metadata`;
    - sorts valid worlds by `LastPlayed` descending (missing sorts last), then `LevelName`, then root path; skipped entries are deterministic by path.
- **`crates/bol-world/src/lib.rs`:** re-exports `WorldInfo`, `SkippedWorld`, `WorldList`, and `list_worlds`.

## 2. Tests

- `crates/bol-world/src/storage.rs` feature unit tests 16 -> 17: `list_worlds_sorts_valid_worlds_and_reports_skipped_candidates` covers six valid worlds (LastPlayed descending; same-time name tie-break; same name/time path tie-break), three skipped candidates (invalid metadata `MissingRequiredTag("NetworkVersion")`, layout-only `NotAWorld`, malformed `level.dat` `TruncatedHeader`) with exact errors, ignored regular file + symlinked world, missing-root/file-root I/O errors, and empty-root listing.
- Existing `level_dat.rs` integration tests (7) unchanged and passing.

## 3. Verified gates

- `cargo fmt --all -- --check`
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`
- `CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`
- `CARGO_BUILD_JOBS=2 cargo test -p bol-world --features leveldb-storage` (17 unit + 7 integration)
- `python3 tools/check_layers.py`, `python3 tools/check_public_tree.py`
- `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5` (exit 0)

## 4. Deferred / known limits

- Symlinked world directories are intentionally ignored by listing (consistent with symlink-safe deletion); adding explicit opt-in symlink roots would need a policy decision.
- Live BDS `level.dat_old`/`levelname.txt`/lock semantics and runtime client world-selection UI remain deferred (`UNK-006`).
- Listing reads/validates metadata per candidate sequentially; no caching/sorting index yet.

## 5. Evidence and docs

- `EV-043`, parity `SYS-05`, taxonomy `BOL.07.06`, `PROGRESS.md`.
