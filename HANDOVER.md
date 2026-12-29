# HANDOVER — Wave 12: Opaque/Cutout/Translucent Material Passes (`IMPL-015`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave12-material-passes` (code commit `e9ff7aa` + this docs commit; PR #22)
**Scope:** adds three `MaterialPass` pipelines and per-pass mesh buckets/upload API to `bol-render`, a clean-room cutout oak-leaves tile in `bol-assets`/`bol-render::atlas`, and cutout leaves + translucent water to the `bol-client` demo scene. No protocol/world/session changes and no changes to `bol-mesh`'s packing/meshing logic.

## 1. What was implemented

- **Three material-pass pipelines (`crates/bol-render/src/pipeline.rs`, `shader.rs`):**
  - `MaterialPass::{Opaque, Cutout, Translucent}` with `MaterialPass::ALL = [Opaque, Cutout, Translucent]` (required draw order) and `name()`.
  - `ChunkPipeline` now holds `opaque`, `cutout`, `translucent` plus the shared camera/texture bind group layouts and `pipeline_for(MaterialPass) -> &wgpu::RenderPipeline`. All three pipelines share the WGSL module, `vs_main`, vertex layout, bind group layouts, primitive state (triangle list, back-face culling), and `DEPTH_FORMAT`.
  - Opaque: `fs_main`, `BlendState::REPLACE`, depth write enabled, depth compare `Less`.
  - Cutout: new `fs_cutout` entry point discards fragments whose sampled atlas alpha is `< 0.5` (extracted shared `sample_terrain` helper in WGSL), `REPLACE` blending, depth write enabled.
  - Translucent: `fs_main`, `BlendState::ALPHA_BLENDING`, depth compare `Less`, depth write **disabled** so translucent geometry never occludes geometry behind it while still depth-testing against opaque/closer geometry.
- **Per-pass mesh buckets and upload API (`crates/bol-render/src/renderer.rs`):**
  - GPU meshes stored in `[Vec<GpuMesh>; 3]` buckets keyed by `MaterialPass`; the scene render pass draws buckets in `MaterialPass::ALL` order, binding bind groups once and switching pipelines per non-empty bucket.
  - New `upload_subchunk_mesh(&mut self, mesh: &SubChunkMesh) -> usize` and `upload_subchunk_meshes(&mut self, meshes: &[SubChunkMesh]) -> usize`: replace all uploaded meshes with the non-empty opaque/cutout/translucent buckets and return total GPU mesh count; draw order is opaque -> cutout -> translucent across all uploaded subchunks regardless of input order.
  - New `mesh_count_for_pass(&self, pass: MaterialPass) -> usize`; `mesh_count()` now totals all buckets.
  - `upload_chunk_meshes(&mut self, meshes: &[MeshBuffer]) -> usize` retained as opaque-only compatibility (clears all buckets, uploads all entries into opaque), so all existing tests/callers keep working.
- **Clean-room cutout leaves tile (`crates/bol-assets/src/fallback.rs`, `crates/bol-render/src/atlas.rs`):**
  - `generate_fallback_tile("minecraft:oak_leaves")` returns a `16x16` RGBA tile with deterministic transparent gaps (alpha `0` where `((x*3 + y*5) % 11) < 3`) and opaque green leaf texels with the same subtle grain/edge pattern as other fallback tiles.
  - `atlas.rs` adds `TILE_OAK_LEAVES = 10`, extends `FALLBACK_TILE_BLOCKS` to 10 entries, keeps the 4x4 `64x64` layout (`TILE_SIZE = 16` contract unchanged); tile 10 sits at col 2,row 2; slot 15 remains the missing tile.
- **Demo scene material coverage (`crates/bol-client/src/demo_scene.rs`, `app.rs`):**
  - Palette now has 9 entries (`bits_per_block = 4`): `0=air`, `1=bedrock`, `2=stone`, `3=dirt`, `4=grass_block`, `5=oak_planks`, `6=sand`, `7=oak_leaves`, `8=water`.
  - Layout preserves the terrain + pillar and adds an alpha-cutout oak-leaf canopy at `x/z = 5..=8`, `y = 11..=13` (48 blocks) and a translucent `4x4` water pond at `x/z = 2..=5`, `y = 6` (16 blocks).
  - `resolve_block` maps leaves to `BlockRenderLayer::Cutout` with `tile_index_for_block("minecraft:oak_leaves")` and water to `BlockRenderLayer::Translucent` with `tile_index_for_block("minecraft:water")`; all demo tints stay `[255,255,255]`, untinted.
  - `build_demo_meshes() -> Vec<MeshBuffer>` replaced by `build_demo_mesh() -> SubChunkMesh`; `app.rs` uploads via `renderer.upload_subchunk_mesh(&mesh)` and logs `meshes=3 (demo subchunk pass buffers: opaque=1 cutout=1 translucent=1)`.
  - `tests/run_smoke.rs` now asserts `meshes=3` in the spawned real-window `--frames 3` run.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/shader.rs` | Extracted `sample_terrain`; added `fs_cutout` fragment entry point (discard alpha `< 0.5`) |
| `crates/bol-render/src/pipeline.rs` | `MaterialPass` enum + `ALL`/`name`/`pipeline_for`; `ChunkPipeline` builds `opaque`/`cutout`/`translucent` pipelines; new unit tests |
| `crates/bol-render/src/renderer.rs` | Per-pass mesh buckets, `upload_subchunk_mesh(es)`, `mesh_count_for_pass`, pass-ordered draw loop; opaque-only `upload_chunk_meshes` compat |
| `crates/bol-render/tests/material_passes.rs` | New per-process real-window integration test for all three passes |
| `crates/bol-assets/src/fallback.rs` | `minecraft:oak_leaves` procedural cutout tile + unit test |
| `crates/bol-render/src/atlas.rs` | `TILE_OAK_LEAVES = 10`, catalog entry, atlas slot test update |
| `crates/bol-client/src/demo_scene.rs` | Leaves/water blocks, resolver layers, `build_demo_mesh() -> SubChunkMesh`, updated tests |
| `crates/bol-client/src/app.rs` | Upload via `upload_subchunk_mesh`, per-pass mesh count log |
| `crates/bol-client/tests/run_smoke.rs` | Smoke asserts `meshes=3` |
| `docs/project/task-registry.md` | `IMPL-015` row; refreshed `IMPL-006` remaining list |
| `docs/compatibility/parity-matrix.md` | `SYS-08`, `SYS-09` updates |
| `docs/research/evidence-ledger.md` | `EV-027` verified wgpu 31 multi-entry pipeline / cutout / blend facts |
| `docs/research/open-unknowns.md` | `UNK-012` test counts (bol-render 40/40) |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

## 3. Public API changed/added

```rust
bol_render::pipeline::{
    MaterialPass::{Opaque, Cutout, Translucent},
    MaterialPass::ALL, MaterialPass::name(self) -> &'static str,
    ChunkPipeline { opaque, cutout, translucent, camera_bind_group_layout, texture_bind_group_layout },
    ChunkPipeline::pipeline_for(&self, MaterialPass) -> &wgpu::RenderPipeline,
}
// NOTE: `ChunkPipeline::pipeline` was replaced by the three pass fields above.
bol_render::renderer::Renderer::{
    upload_subchunk_mesh(&mut self, &bol_mesh::mesher::SubChunkMesh) -> usize,
    upload_subchunk_meshes(&mut self, &[bol_mesh::mesher::SubChunkMesh]) -> usize,
    mesh_count_for_pass(&self, MaterialPass) -> usize,
}
bol_render::atlas::{TILE_OAK_LEAVES: u16 = 10, FALLBACK_TILE_BLOCKS: [(&str, u16); 10]}
bol_client::demo_scene::build_demo_mesh() -> bol_mesh::mesher::SubChunkMesh
```

No public API in `bol-mesh`, `bol-world`, or `bol-core` changed; `bol-client`'s `build_demo_meshes` was replaced by `build_demo_mesh` (only caller was `app.rs`).

## 4. How to run

```bash
cargo run -p bol-client                 # interactive; demo now has cutout leaves + translucent water
cargo run -p bol-client -- --frames 5   # smoke: prints adapter/atlas/mesh counts, exits 0
cargo run -p bol-client -- --help
cargo test -p bol-render --test material_passes   # real-window material pass checks (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS
  bol-assets: 5 passed (fallback cutout leaves test)
  bol-render lib: 35 passed (was 34; new MaterialPass pipeline tests)
  bol-render integration: 5 binaries passed (material_passes, renderer_api,
    renderer_atlas, window_one_frame, window_smoke); 40 tests total for bol-render
  bol-client: 23 passed (21 unit + 2 integration incl. spawned real-window --frames 3 smoke)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

## 6. Runtime verification details (real GPU/window, not mocked)

- New `crates/bol-render/tests/material_passes.rs` (real window, custom 64x64 RGBA atlas with controlled alpha tiles, hardware GL `radeonsi` on this host):
  - Cutout: alpha-0 tile texel -> clear black; opaque red texel in same tile -> red; alpha-127 tile -> clear black (`< 0.5`); alpha-200 tile -> red (`>= 0.5`); discarded cutout quad in front of opaque red leaves the opaque red visible (no depth write); opaque pipeline with same alpha-127 tile renders red (no alpha test, `REPLACE`).
  - Translucent: front green (z=12, drawn first) + back blue (z=8, drawn second, alpha 0.5 each) over opaque red (z=4) -> all RGB channels present (blue asserts > 40, proving the back quad was not depth-rejected); closer opaque red (z=16) hides translucent green behind it (depth test still active).
  - Opaque: front green (z=12) then far red (z=4) in one bucket -> green wins (depth test + depth write unchanged); reversed-winding opaque quad -> clear black (back-face culling unchanged).
- `DISPLAY=:0.0 cargo run -p bol-client -- --frames 5` on this host:
  - `adapter=" (radeonsi, kabini, ACO, DRM 2.51, ...)" summary=AdapterSummary { backend: Gl, device_type: Other } atlas=(64, 64) meshes=3 (demo subchunk pass buffers: opaque=1 cutout=1 translucent=1)`
  - `rendered 5 frame(s) ... with 3 mesh(es)`, exit code `0`.
- Note on alpha cutoff edge (`EV-027`): 8-bit alpha `128` scales to `0.50196 >= 0.5`, so it passes the cutout test; only `<= 127` is discarded. Tests pin `127` (discard) and `200` (pass).

## 7. Remaining limitations

- **No translucent depth sorting / back-to-front ordering:** translucent meshes are drawn in upload order within the translucent bucket; overlapping translucent faces can blend in arbitrary order (visually acceptable for the small water pond, not general glass/water).
- **No frustum culling / multi-subchunk placement:** `Renderer` still draws one local `0..=16` subchunk at the origin; `bol-mesh::frustum::Frustum` exists but has no `from_view_proj` constructor and is unused by the renderer. All uploaded meshes are drawn every frame.
- **No real resource-pack PNG terrain atlas:** still the clean-room 4x4 fallback atlas; `upload_terrain_atlas` accepts raw RGBA8 for a future pack loader. No mipmaps (nearest sampling + texel-center quantization).
- **Water tile is a subtle blend (alpha `0xCC` ≈ 0.80) and the demo tints are neutral white:** no biome tinting or animated/flipbook water yet; shader ignores `FLAG_TINTED`/`FLAG_CUTOUT`/`FLAG_TRANSLUCENT` bits for pipeline selection (bucket/pipeline is chosen by the renderer, flags are informational).
- **No backend/GPU-specific fallback for depth-write or blending differences verified on other adapters:** verified on hardware GL `radeonsi` on this host only (same platform constraint as previous waves).
- **Client still fly-camera only** (no collision/gameplay), no UI/audio/controllers.

## 8. Known risks / constraints

- Do not merge cutout and translucent into one pipeline: opaque/cutout write depth with `REPLACE`, translucent blends with depth write off; draw order `MaterialPass::ALL` matters.
- `ChunkPipeline::pipeline` field was removed/renamed; any external code touching it must use `pipeline_for(pass)` or the named `opaque`/`cutout`/`translucent` fields.
- `upload_chunk_meshes` is opaque-only and clears other pass buckets; use `upload_subchunk_mesh(es)` when geometry is bucketed by pass.
- `EV-025` (Gray-code `uv_corner` mapping) and `EV-024` (display handle + offscreen scene target) still apply; `EV-022` (one EventLoop per process) applies to new windowed tests — keep them in their own integration binaries and use `with_any_thread(true)` in test code only, never in `bol-client` production code.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`; windowed integration tests take ~0.7–4 s each when built, and building after changes to `bol-render` can take 1–2 minutes in debug.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-016`): World-driven multi-subchunk client scene + view-frustum culling.**

- **Why next:** `bol-render` now has the full material-pass pipeline and `bol-client` renders one demo subchunk, but every uploaded mesh is still local-origin and unconditionally drawn. `bol-mesh::frustum::Frustum`/`Aabb3f` exist and are unit-tested, `bol-render::Camera::view_projection_matrix()` already returns the matrix, and `bol-world` subchunk storages can be instanced at world origins — the next visible/maturity step is placing several subchunks in world space and culling those outside the camera frustum.
- **Where:** `crates/bol-mesh/src/frustum.rs` (+ `lib.rs` exports), `crates/bol-render/src/{pipeline.rs,renderer.rs,camera.rs}` (and `shader.rs` if adding an instance origin attribute), `crates/bol-client/src/{demo_scene.rs,app.rs}`, new/updated per-process real-window integration test in `crates/bol-render/tests/`, plus docs.
- **Concrete scope:**
  1. `bol-mesh::frustum`: add `Frustum::from_view_proj(&glam::Mat4)` (or an equivalent `[[f32;4];4]` API if `bol-mesh` must stay glam-free — `bol-mesh` currently has no glam dependency; check `tools/layers.json`/Cargo before choosing; a pure `[f32; 16]` Gribb-Hartmann extraction avoids a new dependency) that extracts and normalizes the six inward-facing planes matching the existing `Plane` convention `dot(n,p)+d >= 0`; add `Aabb3f::for_subchunk(origin: [f32; 3])` covering `[origin, origin + 16]`; unit tests with a `Camera::view_projection_matrix()`-style perspective matrix proving visible/in-front vs behind-camera/outside-side boxes, plus the existing hand-built-plane test kept passing.
  2. `bol-render` world placement: extend GPU meshes with a per-subchunk world origin applied in the vertex shader (e.g. a per-mesh instance buffer bound at vertex buffer slot 1 with `VertexStepMode::Instance` and a `@location(3) origin: vec3<f32>` input, `world_pos = vec3(x,y,z) + origin`; `draw_indexed(..., instance_range)` selects one origin). Keep `upload_chunk_meshes`/`upload_subchunk_mesh` defaulting to origin `(0,0,0)` so existing tests/API stay unchanged. Add `SubChunkOrigin`/placement upload API (e.g. `upload_subchunk_mesh_at(&mut self, origin: [f32; 3], mesh: &SubChunkMesh) -> usize` and/or `upload_subchunk_meshes_at(&mut self, entries: &[([f32; 3], SubChunkMesh)]) -> usize`); document which coordinate system the origin is in (world units, matching camera).
  3. Frustum culling in `Renderer`: compute the camera frustum from `camera.view_projection_matrix()` each frame (or accept one explicitly), test each placed mesh's world AABB `[origin, origin+16]` (all passes share the same subchunk origin; count a mesh as visible if any pass bucket intersects), skip non-intersecting meshes in every pass draw loop, and expose stats e.g. `drawn_mesh_count()`, `culled_mesh_count()` and/or `last_frame_draw_stats()`. Keep culling opt-outable or always-on with origins at `(0,0,0)` and existing camera setups passing (verify old tests still see their geometry; camera near/far planes must cover the demo scene).
  4. `bol-client::demo_scene`/`app.rs`: build a small multi-subchunk scene (e.g. a 3x1x3 grid around the original demo subchunk at 16-block spacing, with varied terrain/leaves/water or reuse `build_demo_storage()` per chunk) and upload with world origins; keep the initial camera at `(8, 13.5, 24)` (inside/above the center chunk) and log drawn vs culled mesh counts in the summary/startup line. `--frames 3` child-process smoke in `tests/run_smoke.rs` must still pass (update expected `meshes=` count/log if the summary line changes).
  5. Tests: unit tests for frustum extraction/AABB culling; new real-window per-process integration test in `crates/bol-render/tests/` proving (a) two placed subchunks at distinct world origins render at their translated screen positions (e.g. left/right colored quads or distinct tiles), (b) turning the camera toward one chunk culls the other (`culled_mesh_count() > 0`, frame still renders the visible chunk), (c) default-origin uploads and all existing material-pass behavior remain intact; update `material_passes`/`renderer_api`/`renderer_atlas` tests if the vertex layout changes.
  6. Docs: task registry `IMPL-016` + `IMPL-006` remaining refresh; parity `SYS-08` (multi-subchunk placement + culling status); evidence ledger for frustum/matrix conventions verified; `PROGRESS.md`; `HANDOVER.md` next task (suggest after this: `IMPL-017` real resource-pack PNG atlas loader via `bol-assets` pack stack -> `Renderer::upload_terrain_atlas` with mipmaps/nearest filtering); run fmt/clippy/test/layers/public-tree; commit/push/PR/merge.
- **Do not:** add proprietary assets, change the `uv_corner` mapping or `PackedChunkVertex` 12-byte layout, add `unsafe`/async runtime, use `with_any_thread` in `bol-client` production code, or add new workspace crate deps/layers without updating `tools/layers.json` + `docs/architecture/workspace.md`. If `bol-mesh` crate needs a geometry/matrix dependency for the frustum constructor, update `tools/layers.json` + workspace docs accordingly.

## 10. Git state

- Branch `feat/wave12-material-passes`; PR #22 (`feat(bol-render): opaque/cutout/translucent material passes`) open against `main`; code commit `e9ff7aa`, docs commit on top (this handover). Verify with `gh pr view 22`, wait for checks, merge with `gh pr merge 22 --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting the next wave.
- Other agents may work in the same repo concurrently: always check `git status`/`git log` before committing, stage only your own paths, and never run destructive git commands. If `main` advanced concurrently, rebase/merge as needed before opening/merging the PR.
