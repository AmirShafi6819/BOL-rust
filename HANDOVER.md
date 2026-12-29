# HANDOVER — Wave 16: Neighbor-Aware `3x1x3` Demo Grid Meshing (`IMPL-019`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave16-neighbor-meshing` (code+docs commit; PR TBD)
**Scope:** `bol-client::demo_scene::build_demo_scene()` now meshes each cell of the fixed `3x1x3` demo grid with its real horizontal `SubChunkNeighbors` instead of cloning one isolated mesh, culling hidden boundary faces between adjacent solid demo subchunks. No `bol-mesh`, `bol-render`, or protocol changes.

## 1. What was implemented

- **Per-cell neighbor-aware meshing (`crates/bol-client/src/demo_scene.rs`):**
  - Added private `build_demo_grid_storages() -> Vec<Vec<PalettedStorage>>`: a `side x side` grid (`side = 2 * DEMO_GRID_RADIUS + 1 = 3`) of clones of `build_demo_storage()`, indexed `[iz][ix]` in ascending grid order around `DEMO_GRID_CENTER_ORIGIN`.
  - `build_demo_scene()` iterates `dz` outer / `dx` inner exactly as before (same 9 origins, same order), and for each cell calls `mesh_subchunk(center, neighbors, resolve_block)` with:
    - `north` = `grid[iz - 1][ix]` when `iz > 0` (north is `-Z`),
    - `south` = `grid[iz + 1][ix]` when `iz < 2` (south is `+Z`),
    - `west` = `grid[iz][ix - 1]` when `ix > 0` (west is `-X`),
    - `east` = `grid[iz][ix + 1]` when `ix < 2` (east is `+X`),
    - `up`/`down` left `None` (grid is one subchunk tall).
  - Because the demo terrain is opaque across all four vertical boundaries at `y = 0..=5` (6 layers × 16 columns = 96 faces per shared side), boundary faces between adjacent solid cells are culled; the cutout leaf canopy (`x/z 5..8`) and translucent water pond (`x/z 2..5`) never touch a horizontal boundary, so their buckets are unchanged. Outer perimeter faces of the whole `3x1x3` grid remain.
  - `build_demo_mesh()` still returns the isolated mesh (`SubChunkNeighbors::default()`) for API stability and existing tests. `build_demo_scene()` still returns `Vec<PlacedSubChunk>` with 9 entries, same origins/order, each with non-empty opaque/cutout/translucent buckets (27 GPU buckets total).
  - Updated module/function docs and `crates/bol-client/src/lib.rs` crate docs.
- **Tests (`bol-client` unit tests 22 → 24):**
  - New `demo_scene_culls_cross_subchunk_boundary_faces`: for each of the 9 scene entries derives its horizontal neighbor count from its origin (corners 2, edge centers 3, center 4), asserts opaque quad count equals isolated count minus `neighbors * 96`, asserts cutout/translucent quad counts equal isolated counts, asserts total removed `== 24 * 96 = 2304`, and total scene quads `== 9 * isolated.quad_count() - 2304`.
  - New `demo_scene_is_deterministic`: `build_demo_scene() == build_demo_scene()`.
  - Updated `demo_scene_is_3x1x3_grid_of_placed_subchunks`: removed the obsolete `entry.mesh == expected_mesh` assertion (cells now differ by neighbor count); still asserts 9 unique origins, center/world-origin inclusion, non-empty buckets, and 27 buckets.
  - Test helper `quad_count_by_bucket(&SubChunkMesh) -> (usize, usize, usize)` counts opaque/cutout/translucent quads via `indices.len() / 6`.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-client/src/demo_scene.rs` | `build_demo_grid_storages`, neighbor-aware `build_demo_scene`, docs, updated + 2 new unit tests |
| `crates/bol-client/src/lib.rs` | Crate docs mention horizontal neighbor culling |
| `docs/project/task-registry.md` | `IMPL-019` row; `IMPL-006` remaining updated |
| `docs/compatibility/parity-matrix.md` | `SYS-08` counts (`bol-client` 27) + neighbor-aware demo grid meshing/limitations |
| `docs/research/evidence-ledger.md` | `EV-031` |
| `docs/research/open-unknowns.md` | `UNK-012` counts (`bol-client` 27/27: 24 unit + 3 integration) |
| `PROGRESS.md`, `HANDOVER.md` | Status/log + this handover |

## 3. Public API changed/added

None (behavioral change inside `build_demo_scene`; `build_demo_mesh`, `build_demo_scene`, `build_demo_storage`, `resolve_block` signatures unchanged). No new dependencies; `Cargo.lock` unchanged.

## 4. How to run

```bash
cargo test -p bol-client --lib                         # 24 unit tests incl. neighbor culling math
DISPLAY=:0.0 cargo test --workspace                    # all workspace tests
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5  # hardware GL client smoke
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (see note)
  bol-client: 24 passed unit + 3 integration = 27
  bol-render: 36 lib + 8 integration = 44 (unchanged)
  bol-assets: 15 (unchanged)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                          -> exit 0
  atlas=(64, 64) meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)
  rendered 5 frame(s) ... with 27 mesh bucket(s) across 9 subchunk(s)
```

**Test note:** during the first full workspace run, `client_pack_dir_option_loads_pack_and_reports_errors` in `crates/bol-client/tests/run_smoke.rs` failed once at the malformed-pack stderr assertion (`asset pack error:`) under parallel window-test load; rerunning that test alone and the full `run_smoke` binary three consecutive times passed (3/3 each), and the final full workspace run passed. No code change was made for it — treat as transient host/display contention; if it recurs, capture stderr/stdout in the assertion and serialize spawned window tests.

Culling log note: the hardware GL smoke printed `frame 1 frustum culling: drew 15 of 27 mesh bucket(s) (12 culled)` on this run (previously `18/27`, 9 culled) even though grid origins are unchanged; culling counts depend on the initial window aspect/visibility timing on this host, and `run_smoke` only asserts nonzero culled as designed. No assertion hardcodes 18/9.

## 6. Runtime verification details (real GPU/window, not mocked)

- Unit tests compute exact deterministic face reductions from the real `mesh_subchunk` output (not mocks) and pass for all 9 grid cells.
- Hardware GL `radeonsi` client smoke exits 0 with all 27 buckets across 9 subchunks uploaded/drawn under the existing 3x1x3 assertions.
- `bol-render` real-window tests unchanged and passing (frustum culling, material passes, pack atlas, translucent sort, renderer API/atlas, window smoke/one-frame).

## 7. Remaining limitations

- Neighbor-aware meshing is only for the fixed identical-cell `3x1x3` demo grid; there is no dynamic chunk store/world streaming, no loading arbitrary `PalettedStorage` neighbors from disk/network, and no cross-chunk greedy meshing. The `y` axis has no neighbors (`up/down: None`) because the demo grid is one subchunk tall.
- Mesh LOD, mipmaps/anisotropic filtering, dynamic world streaming, and per-triangle translucent sorting remain unimplemented.
- Demo cell geometry still has hidden faces inside each cell where interior blocks are solid? The `bol-mesh` mesher already culls opaque-to-opaque neighbor faces within a subchunk; only cross-boundary faces were the gap addressed here.
- Verified only on hardware GL `radeonsi` on this host.

## 8. Known risks / constraints

- Keep `build_demo_mesh()` behavior isolated (`SubChunkNeighbors::default()`) unless tests/docs are updated; external tests may compare it against `build_demo_scene` cells and now expect fewer quads in scene cells.
- Coordinate mapping matters: `SubChunkNeighbors::north` samples the neighbor's `+Z` layer at local `z=15` (i.e., neighbor at world `-Z`), `south` samples neighbor local `z=0` (world `+Z`), `west` samples `x=15` (world `-X`), `east` samples `x=0` (world `+X`). Any future change to grid indexing must keep `north = iz - 1`, `south = iz + 1`, `west = ix - 1`, `east = ix + 1`.
- `build_demo_scene` grid storage clones are cheap and deterministic; keep origins/order identical so `run_smoke` (27 buckets) and client initial camera framing stay stable.
- `SubChunkNeighbors` holds `Option<&PalettedStorage>` borrowed from the grid built inside `build_demo_scene`; do not try to store neighbors beyond that function's scope.
- `run_smoke` spawns real windows in parallel test threads; transient display contention can affect spawned processes. Keep `CARGO_BUILD_JOBS=2`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-020`): Tile-safe mipmap chain + minification filtering for the terrain atlas in `bol-render`.**

- **Why next:** the terrain atlas is still a single mip level sampled with `Nearest` minification, causing visible aliasing/shimmering at distance, and the handover/parity repeatedly flag "no mipmaps/anisotropic filtering". A tile-safe mip chain is a contained rendering-quality subsystem: naive global box filtering would bleed between adjacent `16x16` atlas tiles, so per-tile mip generation is required and testable both headlessly (unit) and on a real window.
- **Where:** `crates/bol-render/src/texture.rs`, `crates/bol-render/src/atlas.rs`, `crates/bol-render/src/renderer.rs` (`upload_terrain_atlas` + a mip-level introspection accessor), new per-process real-window test `crates/bol-render/tests/atlas_mipmaps.rs`, docs (`IMPL-020`, parity `SYS-08`, evidence next `EV-032`, `UNK-012` counts, `HANDOVER.md`, `PROGRESS.md`). Optionally `atlas.rs` unit tests.
- **Concrete scope:**
  1. Add a pure function in `atlas.rs`, e.g. `generate_atlas_mip_chain(width: u32, height: u32, rgba: &[u8]) -> Vec<(u32, u32, Vec<u8>)>` (validate `width`/`height` are non-zero multiples of `TILE_SIZE`; return `Result<_, ...>` or document caller-validated precondition and keep validation in `upload_terrain_atlas`): returns level 0 (`width, height, rgba.to_vec()`) followed by levels halving width/height until each tile is `1x1` (for a `64x64` atlas with `16x16` tiles that is `5` levels: `64x64, 32x32, 16x16, 8x8, 4x4`, tile edges `16, 8, 4, 2, 1`). Each next level must be computed **per tile independently** from the previous level's corresponding tile region (2×2 box average; for tile edge still even, average 4 texels per channel with rounding, e.g. `(a+b+c+d+2)/4`), never sampling across tile boundaries. Works generically for any multiple-of-16 atlas size.
  2. In `texture.rs`, add a helper to create/upload a mipmapped RGBA8 texture from the level list (e.g. `upload_rgba8_mipmapped(device, queue, label, levels: &[(u32, u32, Vec<u8>)])` or an internal `upload_rgba8_levels`) while keeping existing `upload_rgba8` untouched for single-level textures/readback targets. Create the texture with `mip_level_count = levels.len() as u32`, upload each level via `queue.write_texture` at `mip_level: k` with tight `bytes_per_row: Some(level_w * 4)`, `rows_per_image: Some(level_h)`. Sampler for the terrain atlas: `mag_filter: Nearest` (keep crisp block look), `min_filter: Nearest` or `Linear`, `mipmap_filter: Nearest` (or `Linear` if tests tolerate cross-tile bilinear at edges; `Nearest` is safest against tile edge bleeding — document choice), clamp address modes.
  3. In `renderer.rs`, `upload_terrain_atlas(width, height, rgba)` generates the mip chain and uploads mipmapped; keeps existing `RendererError::InvalidAtlasDimensions`/`Texture` behavior and "previous atlas stays active on error" contract; scene render target/blit/depth textures remain single-mip. Add `Renderer::terrain_atlas_mip_levels(&self) -> u32` (or similar) returning the active atlas's mip count, and optionally expose `terrain_atlas_dimensions()` unchanged. `Renderer::new` default fallback atlas (`64x64`) should also get the mip chain so mip count is 5 from startup. Update doc comments (`upload_terrain_atlas`, renderer log if desired).
  4. Tests: `atlas.rs` unit tests for the mip generator (level count/dimensions for 64x64 and e.g. 32x64; exact per-tile box-average values for a known 2x2/4x4 pattern; adjacent pure-red/pure-blue tiles stay pure at the 1×1-per-tile mip level proving no cross-tile bleed; non-multiple-of-16 dimensions error). New per-process real-window `crates/bol-render/tests/atlas_mipmaps.rs`: build a 64x64 atlas whose tile 0 is a `16x16` black/white 2×2-pixel checkerboard (so every mip level >= 1 averages to a uniform mid-gray `~127`), upload via `upload_terrain_atlas`, assert `terrain_atlas_mip_levels() == 5`; render a small quad at distance such that the texel footprint is several texels/pixel and assert the center pixel is mid-gray (mipmap sampled), NOT pure black/white (level-0 nearest minification would pick a single texel); also render a large near quad and assert it still shows the crisp black/white checker texel (nearest mag unchanged). Existing `renderer_atlas`, `material_passes`, `pack_atlas`, `translucent_sort` tests must keep passing.
  5. Limitation note: per-tile mips avoid average bleed; with `min_filter`/`mipmap_filter` `Nearest` there is no trilinear cross-level blend or tile-edge bilinear filtering (acceptable for blocky Bedrock look). Do not add anisotropic filtering in this wave unless trivially supported by wgpu sampler (`anisotropy` needs `Features::TEXTURE_ANISOTROPY_FILTERING` request; keep out of scope).
- **Do not:** change atlas slot layout/tile indices, change the single-mip `upload_rgba8` used by other textures, change `MaterialPass` pipelines/blend states, or modify `bol-assets` pack atlas format.

## 10. Git state

- Branch `feat/wave16-neighbor-meshing` created from `main@af750ee`; commit code+docs, push, open PR against `main`, watch checks (`gh pr checks <N> --watch --interval 15`), merge with `gh pr merge <N> --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting `IMPL-020`.
- Other agents may work concurrently: always check `git status`/`git log`, stage only your own files, never run destructive git commands.
