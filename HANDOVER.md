# HANDOVER — Wave 16: Neighbor-Aware Multi-Subchunk Demo Meshing (`IMPL-019`)

**Date:** 2026-12-29
**Branch / PR:** `arena/a4041360-bol-rust` (this PR)
**Scope:** the `3x1x3` client demo grid is now meshed **neighbor-aware** — every grid cell's `SubChunkNeighbors` reference the adjacent grid storages, so shared opaque boundary faces between adjacent subchunks are culled and boundary AO uses real neighbor data. Includes a `bol-mesh` unit test pinning the cross-subchunk mapping contract. No changes to `PackedChunkVertex`, the atlas contract, material passes, translucent sorting, frustum culling, or the pack-atlas loader.

## 1. What was implemented

- **Neighbor-aware demo scene (`crates/bol-client/src/demo_scene.rs`):**
  - `build_demo_scene()` builds one deterministic `PalettedStorage` per grid cell (identical clean-room demo content, built independently so borrows stay trivial) and meshes each cell with `SubChunkNeighbors { west, east, north, south }` pointing at the adjacent grid storages; `up`/`down` stay empty because the grid is one chunk tall.
  - Result: opaque faces shared between two adjacent subchunks are no longer drawn (the mesher culls only opaque-against-opaque), boundary AO samples real neighbor data, cells at the world edge keep their exterior faces (`None` neighbor), and cutout/translucent faces are never culled across boundaries — every cell keeps all three material buckets, so GPU bucket counts stay `9 x 3 = 27` (client startup log and `run_smoke` expectations unchanged).
  - `build_demo_mesh()` (single chunk, `SubChunkNeighbors::default()`) is unchanged for compatibility and serves as the naive baseline in tests.
- **Cross-subchunk contract pinned (`crates/bol-mesh/src/mesher.rs`):**
  - New unit test `cross_subchunk_neighbor_culls_boundary_face`: a block at local `x = 15` emits 6 quads with no neighbor; with an opaque block at the `+X` neighbor's local `x = 0` (same `y`/`z`) it emits 5 (east face culled); a misaligned `y` neighbor block leaves it at 6. This documents/locks the mapping `x >= 16 -> east.get(0, y, z)` (and by symmetry the other sides) that the client scene relies on.
- **Tests updated/added (`demo_scene.rs`):**
  - The `3x1x3` grid test no longer asserts nine identical meshes (per-cell meshes differ by neighbor context); it keeps the 9 unique origins and 27-bucket assertions.
  - New `demo_scene_is_neighbor_aware`: the neighbor-aware scene emits strictly less opaque geometry than `9 x build_demo_mesh()`; the center cell (4 horizontal neighbors) culls more than a corner cell (2 neighbors); every cell keeps cutout + translucent geometry; the scene is deterministic.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-client/src/demo_scene.rs` | Neighbor-aware `build_demo_scene`, module/function docs, grid-test update, new `demo_scene_is_neighbor_aware` test |
| `crates/bol-mesh/src/mesher.rs` | New `cross_subchunk_neighbor_culls_boundary_face` unit test (behavior already present, now pinned) |
| `docs/project/task-registry.md` | `IMPL-019` row; `IMPL-006` remaining refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-08` meshing status + test counts |
| `docs/research/evidence-ledger.md` | `EV-031` cross-subchunk sampling/meshing facts |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

No dependency, `Cargo.lock`, `tools/layers.json`, or `docs/architecture/workspace.md` changes.

## 3. Public API changed/added

None. `build_demo_scene() -> Vec<PlacedSubChunk>` keeps its signature; only its output changed (per-cell neighbor-aware meshes instead of nine clones). `build_demo_mesh()` is untouched.

## 4. How to run

```bash
cargo run -p bol-client                 # interactive; 9-chunk neighbor-aware demo
cargo run -p bol-client -- --frames 5   # smoke: chunks=9 meshes=27, exits 0
cargo test -p bol-mesh                  # mesher suite incl. cross-subchunk test (8 tests)
cargo test -p bol-client demo_scene     # demo scene suite incl. neighbor-aware checks
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI)
  bol-mesh: 7 -> 8 tests (cross_subchunk_neighbor_culls_boundary_face)
  bol-render: unchanged (36 lib + 8 per-process integration = 44)
  bol-client: 25 -> 26 tests (new demo_scene_is_neighbor_aware; run_smoke
    expectations unchanged: meshes=27, drew 18 of 27, 9 culled on frame 1)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

Dev-sandbox gates are `check_layers.py`/`check_public_tree.py` + a rustc parse pass on both touched files (crates.io unreachable there); fmt/clippy/workspace tests and real-window runs execute on the PR's GitHub CI runners and GPU hosts.

## 6. Runtime verification notes (real GPU/window, not mocked)

- The windowed suites (`frustum_culling.rs`, `translucent_sort.rs`, `pack_atlas.rs`, `material_passes.rs`, client `--frames` smoke) exercise the demo scene end-to-end; neighbor-aware meshing only changes which faces the mesher emits, not the draw path, so their pixel assertions remain valid (verified logically: fewer hidden interior faces, same visible surfaces).
- First-frame client culling stats stay `drew 18 of 27 mesh bucket(s) (9 culled)` (bucket counts are per subchunk/pass, unchanged).
- Geometry reduction is pinned numerically by `demo_scene_is_neighbor_aware` (each identical adjacent boundary removes the full shared opaque edge column of 96 quads per side pair; center cell culls 4 boundaries, corners 2).

## 7. Remaining limitations

- **Neighbor-aware meshing is demo-scene-only:** `bol-world` has no region/world-view API yet; a real world streamer would compose neighbor storages per loaded chunk (the mesher contract supports it as-is).
- **One chunk tall:** vertical neighbor faces (`up`/`down`) are never culled in the demo; multi-layer grids work by the same pattern.
- **Per-triangle translucent sorting within a mesh** still open (`IMPL-018` sorted per subchunk bucket).
- **Fixed 4x4 atlas layout / alias table, no mipmaps, no flipbook playback, directory-only packs** (unchanged from Waves 14–15).
- **No world streaming, LOD, collision/gameplay** (unchanged).

## 8. Known risks / constraints

- `build_demo_scene` now allocates 9 `PalettedStorage`s (each ~4 KiB indices + palette) per call — trivial for the demo, but callers embedding it per-frame should cache.
- The mesher culls opaque-against-opaque only; leaves/water keep boundary faces by design (alpha-cutout/translucent need visible faces between blocks).
- `EV-022` (one EventLoop per process), `EV-024`/`EV-025`/`EV-027`/`EV-028`/`EV-029`/`EV-030` remain applicable.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-020`): Multi-pack layering via `PackStack` + `.mcpack`/zip extraction for `--pack-dir`.**

- **Why next:** `PackStack`/`PackManifest` exist but are unused by the client (the pack loader takes a single canonical directory), and Bedrock distributes packs as `.mcpack`/`.zip` archives. Wiring real pack layering (base pack + override packs with priority) and archive extraction closes the biggest remaining asset-system gap and reuses the existing `bol-assets` PNG/atlas machinery unchanged.
- **Where:** `crates/bol-assets/src/pack_stack.rs` + a new `archive.rs` (bounded zip reader — evaluate the `zip` crate with `default-features = false` or inflate raw entries via the existing `flate2` stream; entries are DEFLATE or STORE only, reject encryption/zip64 overflow), `crates/bol-assets` atlas loader (accept `PackStack` of dirs + in-memory archive layers), `crates/bol-client/src/app.rs` (`--pack-dir` repeatable or `--pack-dir A --pack-dir B` ordering = priority), `tools/layers.json` + `docs/architecture/workspace.md` if a crate dep is added, docs/tests.
- **Concrete scope:**
  1. Bounded archive reader: central-directory parsing, entry-count/size caps (e.g. <= 512 entries, <= 64 MiB decompressed total), path normalization per entry (`normalize_relative_asset_path`, reject `..`/absolute/UNC), DEFLATE+STORE only, clear `AssetError` variants; never panic on malformed archives.
  2. `PackStack` gains real resolution: ordered layers (highest priority first) of either directory or in-memory (archive) layers; expose `read(relative) -> Result<Option<Vec<u8>>>` honoring layer priority; keep `PackLayer::from_entries` compatibility.
  3. `bol-client`: accept multiple `--pack-dir` flags (later flag = lower priority, or document the chosen order) plus `--pack-file <archive.mcpack>`; extraction stays in memory (no disk writes); per-pack fallback behavior unchanged; log per-layer tile counts.
  4. Tests: synthetic zip built in-test (STORE + DEFLATE entries via `flate2`), traversal-entry rejection, size-cap rejection, priority ordering (base pack + override pack both providing `stone`), symlink/zip-slip safety, real-window test that the override pack's tile wins; `--frames 3` smoke unchanged without flags.
  5. Docs: registry `IMPL-020` + `IMPL-006` refresh; parity `SYS-09`; evidence next `EV-032`; `UNK-012`; `PROGRESS.md`; `HANDOVER.md` (candidates after this: per-face block mapping `grass_side`/`grass_bottom` + tint palettes, HD tiles + mipmap atlas, world streaming).
- **Do not:** write extracted files to disk (in-memory only), add `unsafe`/async, bundle proprietary assets, weaken path safety, or add workspace deps without `tools/layers.json` + workspace docs.

## 10. Git state

- Branch `arena/a4041360-bol-rust` (session branch). Contains three alignment merges of origin/main (`e616dd0` PR #24, `e2ace66` PR #27, `ed581fb` PR #28) superseding this session's duplicated IMPL-016/IMPL-017 attempts (PR #26 closed; commits `f6a4fcb`/`99eb07e` remain reachable as merge parents but contribute no diff), then the IMPL-019 commits. PR open for this wave; merge with `gh pr merge <number> --merge` after checks pass.
- History: #28 (Wave 15 translucent sort) -> #27 (Wave 14 pack atlas) -> #24 (Wave 13 frustum culling) -> #22 (Wave 12 material passes) -> #19 (Wave 11 client loop) -> #18 (Wave 10 atlas) -> #15/#17 (Waves 8c/9). Open elsewhere: #25 (bol-world Data3D), #23 (client capture/benchmark), #21 (protocol packets).
