# HANDOVER — Wave 18: Multi-Pack Layering + `.mcpack`/ZIP Loading (`IMPL-020`)

**Date:** 2026-12-29
**Branch / PR:** `arena/ada16544-bol-rust` (this PR, #32)
**Scope:** real `PackStack` layering (directories + in-memory `.mcpack`/ZIP archives), a bounded pure-Rust ZIP reader (no new dependencies), repeatable `--pack-dir` + new `--pack-file <archive>` client flags layered in flag order, and a real-window override-priority test. No changes to the atlas slot/alias contract, PNG decoder contract, material passes, meshing, or any pipeline state. No new crate dependencies (`flate2` only, already present), so `tools/layers.json`/`docs/architecture/workspace.md` are untouched.

## 1. What was implemented

- **Bounded ZIP reader (`crates/bol-assets/src/archive.rs`, pure Rust):**
  - `ZipArchive::parse(Vec<u8>) -> Result<ZipArchive>`: scans backwards for the end-of-central-directory record (spec-max 64 KiB comment window, comment-length consistency validates the hit), then parses the central directory. All reads derive from central metadata, so stream-written archives (data-descriptor flag, zeroed local sizes) work via the local header's own name/extra lengths.
  - STORE (method 0) + DEFLATE (method 8) only, decompressing on demand with `flate2::read::DeflateDecoder` (raw DEFLATE, not zlib). Rejects encryption (flag bit 0), ZIP64 markers (`0xFFFF` entry counts, `0xFFFFFFFF` sizes/offsets), unknown methods, truncated structures, and non-UTF-8 names — all as errors, never panics.
  - Every entry name is validated with `normalize_relative_asset_path` (rejects `..`, absolute, backslashes, drive prefixes, `%`, control bytes); duplicates are hard errors. There is no extraction step, so a hostile archive fails hard instead of partially loading.
  - Caps enforced **before any decompression** from central metadata: `MAX_ZIP_BYTES = 64 MiB` input, `MAX_ZIP_ENTRIES = 512`, `MAX_ZIP_DECOMPRESSED_BYTES = 64 MiB` total declared. Per-read: exact decompressed-size + CRC-32 verification.
  - Nothing is written to disk; the archive stays in memory (`Arc<Vec<u8>>`, cheap clones) and entries decompress per read.
- **Layered pack stack (`crates/bol-assets/src/pack_stack.rs`):**
  - `PackLayerSource::{None, Directory, Archive}`; `PackLayer` gains `source()` and real constructors:
    - `from_directory(name, dir)`: canonical root + bounded walk (512 files, depth 16); reads re-canonicalize each file and require `starts_with(canonical_root)`, so symlink escapes are hard `AssetError::UnsafePath` at read time (walk-listed but escaping = rejected, never silently followed).
    - `from_archive(name, bytes)` / `from_archive_file(name, path)` (bounded disk read): the parsed archive's validated entry names become the file list; entries decompress on demand.
  - `PackStack::read(raw) -> Result<Option<Vec<u8>>>` returns the highest-priority layer's bytes (`Ok(None)` when no layer lists the path; `Io` error when a metadata-only layer claims it). `layer_names()`/`layer_count()` for logging. `from_entries` metadata layers and `resolve()` unchanged.
- **Atlas across layers (`crates/bol-assets/src/pack_atlas.rs`):**
  - `build_atlas` refactored onto a byte-provider core (`build_atlas_from_provider`); `build_pack_atlas_from_dir` behavior is byte-identical (all existing tests pass unchanged).
  - New `build_pack_atlas_from_stack(&PackStack)`: reads `textures/terrain_texture.json` and every referenced PNG through the stack — **the first layer providing each file wins**, so an override pack replaces individual tiles of a base pack. Caps (`MAX_ASSET_JSON_BYTES`, `MAX_PNG_BYTES`), nearest resampling (HD downsample, animated-strip top frame), canonical confinement (directory layers), and per-block clean-room fallbacks with recorded reasons are unchanged.
- **Client (`crates/bol-client/src/app.rs`):**
  - `AppConfig.pack_dir: Option<PathBuf>` replaced by `packs: Vec<PackSource>`; `PackSource::{Dir, Archive}`.
  - Repeatable `--pack-dir DIR` and new `--pack-file <archive.mcpack>`; **packs are layered in flag order — the first pack flag has the highest priority** (documented in `USAGE`).
  - `resumed()` builds one `PackStack` from the inputs (Dir → `from_directory`, Archive → `from_archive_file`), composes the atlas via `build_pack_atlas_from_stack`, uploads it, and logs `pack atlas: N layer(s) [dir:0: ..., zip:1: ...]: T tile(s) from pack, F fallback tile(s)` plus per-block fallback reasons. No flags → clean-room fallback atlas (unchanged).
- **Tests:** archive suite (STORE/DEFLATE reads incl. directory entries, traversal/backslash/duplicate-name rejection, entry-count + decompressed-size caps, ZIP64-marker + encryption-flag rejection, CRC-mismatch-on-read), stack suite (priority reads across dir+archive layers with order flip, metadata-only read error, symlink-escape rejection), stack-atlas tests (override wins per tile, order flip flips the winner, missing JSON error), client parse tests (flag order preserved, empty-value rejections for both flags), missing-archive smoke test, and a new real-window binary `crates/bol-render/tests/pack_layering.rs`.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/src/archive.rs` | New bounded ZIP reader + `cfg(test)` `TestZipBuilder` + 6 tests |
| `crates/bol-assets/src/png.rs` | `crc32` made `pub(crate)` for the zip/CD verification |
| `crates/bol-assets/src/pack_stack.rs` | `PackLayerSource` + `from_directory`/`from_archive`/`from_archive_file` + `PackStack::read`/`layer_names`/`layer_count` + 3 tests |
| `crates/bol-assets/src/pack_atlas.rs` | Provider-core refactor + `build_pack_atlas_from_stack` + 2 tests |
| `crates/bol-assets/src/lib.rs` | `pub mod archive` + exports |
| `crates/bol-client/src/app.rs` | `PackSource`, repeatable pack flags, stack-based load path, log line, 2 updated + 1 new parse test |
| `crates/bol-client/tests/run_smoke.rs` | Layered log assertion + missing-`--pack-file` smoke test |
| `crates/bol-render/tests/pack_layering.rs` | New per-process real-window override-priority test |
| `docs/project/task-registry.md` | `IMPL-020` row; `IMPL-006` remaining refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-09` multi-pack status + test counts |
| `docs/research/evidence-ledger.md` | `EV-032` zip/EOCD/central-directory/priority facts |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

## 3. Public API changed/added

```rust
bol_assets::archive::{ZipArchive, ZipEntry, MAX_ZIP_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_DECOMPRESSED_BYTES}
bol_assets::archive::ZipArchive::{parse(Vec<u8>) -> Result<ZipArchive>, read(&str) -> Result<Option<Vec<u8>>>, file_count, file_names}
bol_assets::pack_stack::{
    PackLayerSource::{None, Directory(PathBuf), Archive(ZipArchive)},
    PackLayer::{from_directory(name, &Path), from_archive(name, Vec<u8>), from_archive_file(name, &Path), source(&self)},
    PackStack::{read(&self, &str) -> Result<Option<Vec<u8>>>, layer_names, layer_count},
    MAX_PACK_FILE_BYTES,
}
bol_assets::{ZipArchive, ZipEntry, MAX_ZIP_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_DECOMPRESSED_BYTES, MAX_PACK_FILE_BYTES} // re-exports
bol_assets::build_pack_atlas_from_stack(&PackStack) -> Result<PackAtlas>
bol_client::app::{PackSource::{Dir, Archive}, AppConfig { packs: Vec<PackSource>, .. }}
```

`AppConfig.pack_dir` was **replaced** by `packs: Vec<PackSource>` (the `--pack-dir` flag remains, now repeatable). No other existing public signature changed; `build_pack_atlas_from_dir` output is identical (all prior tests pass unchanged).

## 4. How to run

```bash
cargo run -p bol-client -- --pack-file my-pack.mcpack                 # single archived pack
cargo run -p bol-client -- --pack-file override.mcpack --pack-dir base/  # override wins per tile
cargo test -p bol-assets                                              # png/atlas/archive/stack suites
cargo test -p bol-render --test pack_layering                         # real-window override priority (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI)
  bol-assets: 15 -> 24 tests (archive 6, stack +3, stack-atlas +2; png/dir suites unchanged)
  bol-render: 36 lib + 9 per-process integration binaries (new pack_layering) = 45
  bol-client: 25 -> 28 (25 unit incl. pack-order parse tests + 3 integration incl.
    the missing-archive smoke)
python3 tools/check_layers.py                                                  -> OK (15 crates; no new edge)
python3 tools/check_public_tree.py                                             -> OK
```

Dev-sandbox gates are `check_layers.py`/`check_public_tree.py` + rustc parse/≤100-col passes on every touched file (crates.io unreachable there); fmt/clippy/workspace tests run on the PR's CI runners; windowed tests skip headless and run on GPU hosts.

## 6. Runtime verification notes (real GPU/window, not mocked)

- `crates/bol-render/tests/pack_layering.rs` (one `EventLoop` per process, `with_any_thread` test-only): base directory pack (blue `stone`) + override STORE-zip (red `stone`) —
  - override-first stack: `atlas.tile_pixel(TILE_STONE, 0, 0) == RED`, on-screen center pixel is red;
  - base-first stack (same uploads, rebuilt atlas): tile is blue, on-screen center pixel is blue — proving per-frame atlas output follows stack priority, not just builder logic.
- The zip consumed by the window test is a hand-rolled valid STORE archive built in-test (CRC-correct local headers + central directory + EOCD), and PNGs are hand-rolled zlib-stored PNGs — zero bundled assets.
- Decoder/loader robustness is pinned by the archive suite (caps checked from central metadata before decompression; CRC verified per read), so a malformed `.mcpack` fails with a clear `AssetError` and the client reports `asset pack error:` on stderr with exit 1.

## 7. Remaining limitations

- **Fixed 10-block alias/slot table:** other `terrain_texture.json` aliases are ignored; slots 11..=15 remain the missing-texture tile; no pack-manifest/priority JSON (priority is flag order only).
- **No `.mcpack` sub-pack / `pack_manifest.json` validation:** manifest parsing exists (`PackManifest`) but is not wired into priority resolution yet.
- **Zip subset:** STORE + DEFLATE only; encrypted and ZIP64 archives are rejected (clear errors), as are archives whose declared decompressed total exceeds 64 MiB.
- **Non-indexed `tRNS` transparency ignored**; no flipbook playback (top frame only); no per-face block mapping (`grass_side`/`grass_bottom`); no tint palettes; no mipmaps.
- **No world streaming, no per-triangle translucent sort, no collision/gameplay** (unchanged).

## 8. Known risks / constraints

- Priority is purely positional (layer index 0 = highest). Document it in `USAGE`; `PackManifest`-based priority is future work (`IMPL-021+`).
- `AppConfig.pack_dir` was replaced by `packs` — code matching on the old field must update (the binary is the only constructor of `AppConfig` besides tests).
- Directory-layer walks are bounded (512 files / depth 16); packs exceeding that fail with a clear `Io` error rather than walking unbounded trees.
- One `EventLoop` per process (`EV-022`) still governs windowed tests; `EV-024`/`EV-025`/`EV-027`–`EV-032` remain applicable.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-021`): Per-face block mapping + biome tint palettes for pack tiles.**

- **Why next:** the atlas loader is functionally complete for single-face blocks, but Bedrock packs map grass/leaves per face (`grass_side`, `grass_bottom`, `grass_top`) and tint biome-colored blocks (`tint_color`/`color` fields in `terrain_texture.json` entries; leaves/water/grass need biome tinting). The shader already carries a `tinted` flag and `tint_rgb` per vertex (`PackedChunkVertex`), so the mesher pipeline is ready — the resolver and alias table are the gap.
- **Where:** `crates/bol-assets/src/pack_atlas.rs` (alias table becomes per-face: `block_id:face -> slots/aliases`; optionally extend the atlas to an 8x4 or 8x8 grid with face-suffixed slots), `crates/bol-render/src/atlas.rs` (`tile_index_for_block` stays for compat; add `tile_index_for_face(block, face)` and widen the default atlas only if the slot count grows — check the shader's `textureDimensions`-derived grid handles non-square before choosing), `crates/bol-client/src/demo_scene.rs` (`resolve_block` emits per-face layers + real tints for grass/leaves/water), docs/tests.
- **Concrete scope:**
  1. Extend the alias table to per-face candidates (`grass_block` top/side/bottom, leaves cap, water) and add face-suffixed slots (e.g. `grass_block_side` slot 11, `grass_block_bottom` slot 12) — keep the 4x4 grid if slots fit in 16, otherwise widen to `4x8`/`8x8` and verify the WGSL grid math (`cols = dims.x / 16`) with a real-window non-square test.
  2. Wire `terrain_texture.json` `tint_color`/`color` (or the alias table's documented clean-room tints) through `resolve_block` so grass tops, leaves, and water carry non-white `tint_rgb` + `tinted: true`; verify the shader multiplies tint (it should already).
  3. Real-window test: a grass-top tile renders tinted (e.g. neutral gray texture × green tint ≈ green), and per-face mapping shows different tiles on top vs. side of the same block.
  4. Docs: registry `IMPL-021` + `IMPL-006` refresh; parity `SYS-08`/`SYS-09`; evidence `EV-033`; `UNK-012`; `PROGRESS.md`; `HANDOVER.md` (candidates after: pack-manifest priority JSON, HD tiles + mipmaps, world streaming).
- **Do not:** change `PackedChunkVertex`'s 12-byte layout or `uv_corner` mapping, bundle proprietary assets, use `unsafe`/async, add workspace deps without `tools/layers.json` + workspace docs, or break the `tile_index_for_block` compat contract.

## 10. Git state

- Branch `arena/ada16544-bol-rust` off `7d988b5` (PR #29 merge). PR #32 open; merge with `gh pr merge 32 --merge` after checks pass.
- History: #29 (Wave 16 neighbor-aware meshing) -> #28 (Wave 15 translucent sort) -> #27 (Wave 14 pack atlas) -> #24 (Wave 13 frustum culling) -> #22/#19/#18/#15/#17 (Waves 8c–12). Open elsewhere: #25 (bol-world Data3D), #23 (client capture/benchmark), #21 (protocol packets).
- Note: the IMPL-020 code commit (`e68b2e4`) landed before the docs commit in this same PR — review them together; no commits on other branches.
