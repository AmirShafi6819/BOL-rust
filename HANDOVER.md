# HANDOVER — Wave 13: World-Placed Subchunks + View-Frustum Culling (`IMPL-016`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave13-frustum-culling` (code commit `22c7932` + this docs commit; PR #24)
**Scope:** makes `bol-mesh::frustum` usable from a real `view_proj` matrix, adds per-subchunk world-space placement and per-frame view-frustum culling to `bol-render`, and turns the `bol-client` demo into a `3x1x3` placed subchunk grid. No protocol/world/assets/mesher logic changes.

## 1. What was implemented

- **Frustum extraction (`crates/bol-mesh/src/frustum.rs`):**
  - `Frustum::from_view_proj(view_proj: [[f32; 4]; 4]) -> Frustum`: column-major Gribb-Hartmann extraction of the six inward planes `[left, right, bottom, top, near, far]` using `wgpu` clip-space conventions (`x`/`y` in `-w..=w`, depth `z` in `0..=w`, so near = matrix row 2, far = `row3 - row2`). Planes are normalized; degenerate/zero-normal planes become non-culling `(0,0,0,1)` so bad matrices never cull everything.
  - `Aabb3f::new(min, max)` and `Aabb3f::for_subchunk(origin)` (box `[origin, origin + 16]` on all axes).
  - Three new unit tests: frustum keeps in-frustum, behind-camera, beyond-far, before-near, off-side and edge-straddling boxes; degenerate matrix culls nothing; subchunk AABB spans 16 blocks. `bol-mesh` now has 7 unit tests.
- **Per-subchunk world origin + culling (`crates/bol-render/src/{shader,pipeline,renderer}.rs`):**
  - WGSL vertex input adds `@location(3) chunk_origin: vec3<f32>` and computes `world_pos = local + chunk_origin` before `view_proj`.
  - `ChunkPipeline` adds a second vertex buffer layout at slot 1 (`VertexStepMode::Instance`, one `Float32x3` at shader location 3, stride 12) shared by all three material-pass pipelines; covered by a new unit test.
  - `Renderer` now stores GPU meshes as `PlacedMesh { gpu, origin, instance_slot }` in per-pass buckets `[Vec<PlacedMesh>; 3]`, plus one shared instance-origin vertex buffer (`[f32; 3]` per uploaded bucket). Each draw binds that bucket's 12-byte origin slice as slot 1 and calls `draw_indexed(..., 0..1)`, so `first_instance` stays 0.
  - Per-frame culling: `Frustum::from_view_proj(camera.view_projection_matrix().to_cols_array_2d())`; each placed bucket is skipped when `!frustum.intersects_aabb(Aabb3f::for_subchunk(origin))`. Counts are exposed via `Renderer::drawn_mesh_count()` and `Renderer::culled_mesh_count()` after `render`/`render_and_capture` (reset by mesh uploads).
  - New placement API: `PlacedSubChunk { origin: [f32; 3], mesh: SubChunkMesh }`, `Renderer::upload_subchunk_mesh_at(origin, &SubChunkMesh)`, `Renderer::upload_subchunk_meshes_placed(&[PlacedSubChunk])`. Existing `upload_subchunk_mesh(es)` and `upload_chunk_meshes` remain at origin `(0,0,0)` (all existing material-pass/atlas/window tests unchanged and passing).
- **Multi-subchunk client scene (`crates/bol-client/src/{demo_scene,app,main,lib}.rs`, `tests/run_smoke.rs`):**
  - `demo_scene::build_demo_scene() -> Vec<PlacedSubChunk>`: `3x1x3` grid of the clean-room demo subchunk at 16-block spacing, centered on `DEMO_GRID_CENTER_ORIGIN = [0.0, 0.0, 16.0]` (the subchunk containing the initial camera at `(8, 13.5, 24)`). Origins are x `{-16, 0, 16}` and z `{0, 16, 32}` (includes the original world-origin chunk at `[0,0,0]`; grid spans 48x48 blocks). Constants `SUBCHUNK_SIZE = 16.0`, `DEMO_GRID_CENTER_ORIGIN`, `DEMO_GRID_RADIUS = 1`.
  - `app.rs` uploads the scene via `upload_subchunk_meshes_placed` (27 GPU pass buckets: 9 opaque + 9 cutout + 9 translucent), logs `meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)` and, after frame 1, `frame 1 frustum culling: drew 18 of 27 mesh bucket(s) (9 culled)` (the three `z = 32..48` chunks lie behind the initial camera).
  - `RunSummary` gains `subchunk_count`; `main.rs` prints `with 27 mesh bucket(s) across 9 subchunk(s)`.
  - `tests/run_smoke.rs` now asserts `meshes=27`, `9 placed subchunks 3x1x3`, `opaque=9 cutout=9 translucent=9`, a first-frame `frustum culling:` line with drawn/culled counts, and that the culled count is nonzero.
- **New real-window integration test (`crates/bol-render/tests/frustum_culling.rs`):** two colored chunks at origins `(-48, 0, -16)` and `(-8, 0, -8)`; verifies origin translation separates them across screen thirds, aiming at each chunk renders it centered while culling the other (`drawn=1 culled=1`, zero wrong-color pixels), looking away culls both (`drawn=0 culled=2`, clear black).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-mesh/src/frustum.rs` | `Frustum::from_view_proj`, `Aabb3f::{new, for_subchunk}`, 3 unit tests |
| `crates/bol-render/src/shader.rs` | `@location(3) chunk_origin` instance attribute added to local vertex position |
| `crates/bol-render/src/pipeline.rs` | `chunk_origin_vertex_layout()` (slot 1, instance step) + layout unit test |
| `crates/bol-render/src/renderer.rs` | `PlacedSubChunk`, per-mesh origin/instance slot, shared origin buffer, culling in render loop, new upload APIs + stats |
| `crates/bol-render/tests/frustum_culling.rs` | New per-process real-window world placement + frustum culling test |
| `crates/bol-client/src/demo_scene.rs` | `build_demo_scene()` 3x1x3 placed grid + constants + unit test |
| `crates/bol-client/src/app.rs` | Upload placed scene, first-frame culling log, `RunSummary.subchunk_count` |
| `crates/bol-client/src/main.rs` | Summary prints mesh bucket + subchunk counts |
| `crates/bol-client/src/lib.rs` | Crate docs updated for placed scene |
| `crates/bol-client/tests/run_smoke.rs` | Updated real-window smoke assertions (27 buckets, placed grid, nonzero culling) |
| `docs/project/task-registry.md`, `docs/compatibility/parity-matrix.md`, `docs/research/evidence-ledger.md`, `docs/research/open-unknowns.md`, `PROGRESS.md`, `HANDOVER.md` | Status/evidence sync (`IMPL-016`, `EV-028`) |

## 3. Public API changed/added

```rust
bol_mesh::frustum::{
    Aabb3f::new(min: [f32; 3], max: [f32; 3]) -> Self,
    Aabb3f::for_subchunk(origin: [f32; 3]) -> Self,
    Frustum::from_view_proj(view_proj: [[f32; 4]; 4]) -> Self,
}
bol_render::renderer::{
    PlacedSubChunk { pub origin: [f32; 3], pub mesh: bol_mesh::mesher::SubChunkMesh },
    Renderer::upload_subchunk_mesh_at(&mut self, origin: [f32; 3], &SubChunkMesh) -> usize,
    Renderer::upload_subchunk_meshes_placed(&mut self, &[PlacedSubChunk]) -> usize,
    Renderer::drawn_mesh_count(&self) -> usize,
    Renderer::culled_mesh_count(&self) -> usize,
}
bol_client::demo_scene::{
    SUBCHUNK_SIZE: f32 = 16.0,
    DEMO_GRID_CENTER_ORIGIN: [f32; 3] = [0.0, 0.0, 16.0],
    DEMO_GRID_RADIUS: i32 = 1,
    build_demo_scene() -> Vec<bol_render::renderer::PlacedSubChunk>,
}
bol_client::app::RunSummary { pub subchunk_count: usize, .. }
```

`bol-mesh` still has no `glam` dependency (frustum extraction takes a plain column-major `[[f32; 4]; 4]`). `bol-render` drawn/culled counts count pass-bucket meshes (a subchunk with 3 non-empty passes contributes 3 buckets), matching `mesh_count()`.

## 4. How to run

```bash
cargo run -p bol-client                 # interactive; 3x1x3 placed scene with frustum culling
cargo run -p bol-client -- --frames 5   # smoke: prints adapter/atlas/mesh/culling logs, exits 0
cargo test -p bol-render --test frustum_culling   # real-window placement + culling checks (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS
  bol-mesh: 7 passed (3 new frustum tests)
  bol-render lib: 36 passed (1 new instance-origin layout test)
  bol-render integration: 6 binaries passed (frustum_culling, material_passes,
    renderer_api, renderer_atlas, window_one_frame, window_smoke); 42 total
  bol-client: 24 passed (22 unit incl. demo-scene grid test + 2 integration incl.
    spawned real-window --frames 3 smoke)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

## 6. Runtime verification details (real GPU/window, not mocked)

- Hardware GL `radeonsi` via `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5`:
  - `atlas=(64, 64) meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)`
  - `bol-client: frame 1 frustum culling: drew 18 of 27 mesh bucket(s) (9 culled)`
  - `rendered 5 frame(s) ... with 27 mesh bucket(s) across 9 subchunk(s)`, exit 0.
- `crates/bol-render/tests/frustum_culling.rs` (first run passed): origin translation and culling verified by pixel assertions and draw/cull counters; culled chunks contribute zero pixels.

## 7. Remaining limitations

- **No real resource-pack PNG terrain atlas:** still the clean-room 4x4 fallback atlas; `upload_terrain_atlas` accepts raw RGBA8 only. No mipmaps (nearest filtering).
- **No world streaming / dynamic chunk loading:** the placed scene is a fixed `3x1x3` grid built once at startup; all 9 copies of the demo subchunk are meshed independently with `SubChunkNeighbors::default()` (no cross-subchunk neighbor-aware face culling, so shared chunk-boundary faces are emitted).
- **Translucent meshes are not depth-sorted** (draw in upload order within the translucent bucket); acceptable for the small water pond, not general glass/water.
- **Culling is per non-empty pass bucket** (a subchunk with 3 passes is tested three times and contributes 3 to drawn/culled counts), using conservative AABBs (`[origin, origin+16]`), not per-face or occlusion culling. No LOD.
- **No gameplay/collision/UI/audio:** still fly-camera; camera can leave the grid freely.
- **Verified only on hardware GL `radeonsi` on this host** (same platform constraint as previous waves).

## 8. Known risks / constraints

- The vertex layout now requires vertex buffer slot 1 (instance-step origin) to be bound for every chunk draw; `Renderer` always binds a 12-byte origin slice from its shared buffer. Any new pipeline that reuses the shader must also provide slot 1 (`chunk_origin_vertex_layout`).
- `ChunkPipeline`'s vertex layout change is internal to `bol-render` (layout built in `pipeline.rs`); keep `PackedChunkVertex`'s 12-byte layout and `uv_corner` mapping untouched (`EV-025`).
- `Frustum::from_view_proj` assumes column-major `[[f32;4];4]` and `wgpu` `0..=1` depth (`near = row2`). Do not swap to OpenGL `-w..=w` near/far conventions.
- `Renderer::upload_subchunk_mesh(es)` / `upload_chunk_meshes` reset all buckets and place geometry at origin `(0,0,0)`; use the `_at` / `_placed` variants for world placement. Drawn/culled counts are reset on upload and updated per `render`/`render_and_capture`.
- `bol-client --frames 3` smoke asserts `meshes=27` and nonzero culling for the current 3x1x3 grid/camera; update `tests/run_smoke.rs` if the demo scene or startup line changes.
- Keep windowed tests in their own integration binaries with `with_any_thread(true)` (test-only); `bol-client` production code must stay main-thread. Keep `CARGO_BUILD_JOBS=2`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-017`): Real resource-pack PNG terrain atlas loader (pure Rust) + client `--pack-dir` integration.**

- **Why next:** the renderer already accepts raw RGBA8 atlases (`Renderer::upload_terrain_atlas`) and `bol-assets` already parses `terrain_texture.json` + manifests, but the actual texture path is still the clean-room fallback atlas. The missing system is decoding user-supplied resource-pack PNG textures safely and building the 4x4 terrain atlas from them, falling back per-tile to the clean-room tile when a texture is absent/invalid.
- **Where:** `crates/bol-assets/` (new `png.rs` + `atlas.rs` modules, `AssetError` variants, `Cargo.toml` adds `flate2 = { version = "1.2", default-features = false, features = ["rust_backend"] }` already used by `bol-protocol` and present in `Cargo.lock` cache), `crates/bol-client/src/{app.rs,main.rs}` (new `--pack-dir <DIR>` option), `crates/bol-client/tests/`, docs.
- **Concrete scope:**
  1. `bol-assets` PNG decoder (safe Rust, no `unsafe`, bounded input): parse PNG signature, validate chunk lengths/CRC32, require IHDR (non-interlaced, bit depth 8, color types RGB=2, RGBA=6, grayscale=0, gray+alpha=4, indexed=3 with optional PLTE/tRNS), concatenate IDAT, inflate with `flate2::read::ZlibDecoder`, undo PNG row filters (None/Sub/Up/Average/Paeth), convert to tightly packed RGBA8. Enforce caps (e.g. max 2048x2048, max 16 MiB input, max output bytes) and return descriptive `AssetError::Png`/size errors; never panic on malformed input.
  2. Atlas composition in `bol-assets`: expose `PngImage { width, height, rgba: Vec<u8> }` and a function that builds a 4x4 `64x64` RGBA8 atlas using per-block tile slots compatible with `bol-render::atlas` (`FALLBACK_TILE_BLOCKS`/tile 0..9, tile 15 missing) from a path-safe resource-pack directory or in-memory file map: read `textures/terrain_texture.json` via existing `TerrainTextureAtlasMap`, map our block IDs to texture aliases (e.g. stone/dirt/grass_block top/planks/sand/bedrock/leaves/water; document the alias mapping and fall back to `generate_fallback_tile` per block when alias/path/PNG is missing or not 16x16), and verify canonical root containment before reading files on disk (symlink escape blocked). No proprietary assets committed; tests generate synthetic PNGs programmatically in-test (small solid-color 16x16 tiles encoded to PNG with valid CRCs or hand-built minimal PNG bytes).
  3. `bol-client`: add optional `--pack-dir <DIR>` (update `AppConfig`, `USAGE`, parsing tests); when provided, build the atlas from that user-supplied pack via the new `bol-assets` API and upload with `Renderer::upload_terrain_atlas(64, 64, &rgba)`; on missing/invalid pack return a clear `ClientError` (or log + fallback only for missing individual tiles as specified by `bol-assets` API). Default (no flag) keeps the clean-room fallback atlas. Ensure `--pack-dir` cannot read outside the given directory.
  4. Tests: `bol-assets` unit tests for CRC rejection, each supported color type/filter, size cap, alias mapping/missing-tile fallback, path traversal/canonical containment; real-window test (separate integration binary in `crates/bol-render/tests/` or `bol-client/tests/` using a temp dir is fine only if cleaned up; prefer a synthetic PNG helper) proving a pack PNG tile's color appears on screen after atlas upload; `bol-client --frames 3` smoke still passes without `--pack-dir` (and with a generated temp pack if added). Update `renderer_api`/`material_passes` expected fallback atlas tests only if the atlas builder changes default behavior (it must not).
  5. Docs: task registry `IMPL-017` row + `IMPL-006` remaining; parity `SYS-09` (PNG decode + pack atlas) and `SYS-08` (atlas upload path); evidence ledger next `EV-029` for verified PNG/pack behavior; `UNK-012` counts; `PROGRESS.md`; `HANDOVER.md` next task (suggest after this: translucent back-to-front sort + neighbor-aware multi-subchunk meshing, or mipmap generation for the atlas). Run all gates, commit/push/PR/merge.
- **Do not:** bundle proprietary assets, add `unsafe`, use external image-processor commands, add workspace crate deps without `tools/layers.json` + docs updates, or silently skip malformed pack files (report errors clearly). Keep `bol-assets` at layer 0 (only external crates allowed; `flate2` is fine).

## 10. Git state

- Branch `feat/wave13-frustum-culling`; PR #24 (`feat(bol-render): world-placed subchunks and view-frustum culling`) open against `main`; code commit `22c7932`, docs commit on top (this handover). Verify with `gh pr view 24`, wait for checks, merge with `gh pr merge 24 --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting the next wave.
- Other agents may work in the same repo concurrently: always check `git status`/`git log` before committing, stage only your own paths, and never run destructive git commands. If `main` advanced concurrently, rebase/merge as needed before opening/merging the PR.
