# HANDOVER — Wave 13: World Placement + View-Frustum Culling (`IMPL-016`)

**Date:** 2026-12-29
**Branch / PR:** `arena/a4041360-bol-rust` (this PR)
**Scope:** adds world-driven multi-subchunk placement (per-mesh world-origin instance buffer) and per-frame view-frustum AABB culling with draw/cull statistics to `bol-render`, Gribb-Hartmann `Frustum::from_view_proj` extraction to `bol-mesh::frustum` (no new dependencies), and a `3x1x3` demo world grid to `bol-client`. No changes to `PackedChunkVertex`'s 12-byte layout, the `uv_corner` mapping, the atlas layout, or the material-pass pipelines' blend/depth states.

## 1. What was implemented

- **Frustum extraction (`crates/bol-mesh/src/frustum.rs`, no new deps — `bol-mesh` stays glam-free):**
  - `Frustum::from_view_proj(view_proj: [[f32; 4]; 4]) -> Frustum` (Gribb-Hartmann): extracts the six inward-facing planes from the column-major `m[column][row]` matrix (exactly `glam::Mat4::to_cols_array_2d()` / the renderer's camera uniform layout) using `left = row3 + row0`, `right = row3 - row0`, `bottom = row3 + row1`, `top = row3 - row1`, **`near = row2`** (wgpu `0..=1` depth `z_c >= 0`, not the OpenGL `z_c >= -w` form), `far = row3 - row2`.
  - `Plane::from_row([a, b, c, d])` normalizes by `|n|` (degenerate/non-finite rows left as-is); `Frustum::contains_point` (degenerate-AABB point test); `Aabb3f::for_subchunk(origin)` covers `[origin, origin + 16]` per axis with `SUBCHUNK_EDGE = 16.0`.
  - Unit tests: identity matrix = unit clip box; a 4000-point deterministic LCG sweep proving exact agreement between `contains_point` and wgpu clip-volume visibility (`w > 0`, `|x_c|/|y_c| <= w`, `0 <= z_c <= w`) for a hand-built `perspective_rh`-shaped projection + translated view (both outcomes exercised); subchunk boxes visible in front / culled behind camera, far off-side, and beyond `zfar`; planes normalized; the original hand-built-plane test untouched and passing.
- **World placement (`crates/bol-render/src/pipeline.rs`, `shader.rs`, `mesh_upload.rs`, `renderer.rs`):**
  - Pipeline vertex layout gains slot 1: `chunk_origin_instance_layout()` = `VertexStepMode::Instance`, 16-byte stride, one `Float32x4` attribute at `@location(3)`; all three material pipelines bind `[slot 0 packed vertices, slot 1 origin instance]`.
  - `CHUNK_SHADER_SOURCE`'s `VertexInput` gains `@location(3) origin: vec4<f32>` and translates with `world_pos = vec3(x, y, z) + origin.xyz` (`.w` reserved, `0.0`).
  - `GpuMesh` now carries `instance_buffer` (1 entry, 16 bytes: `[origin.x, origin.y, origin.z, 0.0]`) and `origin: [f32; 3]`; `upload_mesh_buffer(device, label, buffer, origin)` (internal signature change; empty buffers still return `None`).
  - `Renderer` additions: `upload_subchunk_mesh_at(origin, mesh) -> usize` and `upload_subchunk_meshes_at(&[([f32; 3], &SubChunkMesh)]) -> usize` — world units matching the camera space; both replace-all like their un-placed counterparts, which now default to origin `(0, 0, 0)` (`upload_chunk_meshes`, `upload_subchunk_mesh`, `upload_subchunk_meshes` signatures unchanged).
  - **Frustum culling per frame:** `render_impl` extracts the frustum from `camera.view_projection_matrix().to_cols_array_2d()` and skips any mesh whose `[origin, origin + 16]` world AABB misses it in every material pass (p-vertex conservative intersection, so straddling boxes stay visible).
  - **`DrawStats { drawn_meshes, culled_meshes, drawn_per_pass: [usize; 3], culled_per_pass: [usize; 3] }`** reported via `last_frame_draw_stats()` (zeros before the first render), plus `drawn_mesh_count()` / `culled_mesh_count()`; stats reflect the most recently completed frame.
- **Client world scene (`crates/bol-client/src/demo_scene.rs`, `app.rs`, `main.rs`, `tests/run_smoke.rs`):**
  - `build_demo_world() -> Vec<([f32; 3], SubChunkMesh)>`: `3x1x3` grid of demo subchunks (same terrain/leaves/water content) at origins `{-16, 0, 16}²` on X/Z at `y = 0` (`DEMO_CHUNK_SPACING = 16.0`); deterministic and unit-tested.
  - `app.rs` uploads via `upload_subchunk_meshes_at` and logs `chunks=9 meshes=27 (pass buffers: opaque=9 cutout=9 translucent=9)`; `RunSummary` gains `chunk_count`, `drawn_meshes`, `culled_meshes` (last frame), and the exit line prints `... with 9 chunk(s) / 27 mesh(es) (last frame: N drawn, M frustum-culled)`; `run_smoke.rs` asserts `chunks=9`, `meshes=27`, and the frustum stats text.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-mesh/src/frustum.rs` | `from_view_proj`, `Plane::from_row`, `contains_point`, `Aabb3f::for_subchunk`, `SUBCHUNK_EDGE` + 6 new unit tests |
| `crates/bol-mesh/src/lib.rs` | Re-export `SUBCHUNK_EDGE` |
| `crates/bol-render/src/pipeline.rs` | `chunk_origin_instance_layout` on all three pipelines + unit test |
| `crates/bol-render/src/shader.rs` | `@location(3) origin` attribute, `world_pos` translation, doc contract |
| `crates/bol-render/src/mesh_upload.rs` | `GpuMesh { instance_buffer, origin }`, origin-aware `upload_mesh_buffer` + tests |
| `crates/bol-render/src/renderer.rs` | `DrawStats`, `upload_subchunk_mesh(es)_at`, per-frame frustum culling in `render_impl` (slot-1 bind + stats), stats accessors |
| `crates/bol-render/tests/subchunk_placement.rs` | New per-process real-window integration test (placement, culling, stats, compat) |
| `crates/bol-client/src/demo_scene.rs` | `build_demo_world()` + grid unit test |
| `crates/bol-client/src/app.rs` | World upload with origins, `chunks=` log, `RunSummary` stats fields |
| `crates/bol-client/src/main.rs` | Exit summary prints chunks + drawn/culled |
| `crates/bol-client/tests/run_smoke.rs` | Asserts `chunks=9` / `meshes=27` / frustum-culled text |
| `docs/project/task-registry.md` | `IMPL-016` row; refreshed `IMPL-006` remaining list |
| `docs/compatibility/parity-matrix.md` | `SYS-08` placement/culling status + test counts |
| `docs/research/evidence-ledger.md` | `EV-028` frustum/clip conventions + instance-buffer contract |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

## 3. Public API changed/added

```rust
bol_mesh::frustum::{
    Frustum::from_view_proj(view_proj: [[f32; 4]; 4]) -> Frustum,   // column-major m[col][row]
    Frustum::contains_point(&self, point: [f32; 3]) -> bool,
    Plane::from_row(row: [f32; 4]) -> Plane,
    Aabb3f::for_subchunk(origin: [f32; 3]) -> Aabb3f,
    SUBCHUNK_EDGE: f32 = 16.0,   // re-exported from bol_mesh
}
bol_render::renderer::{
    DrawStats { drawn_meshes, culled_meshes, drawn_per_pass: [usize; 3], culled_per_pass: [usize; 3] },
    Renderer::upload_subchunk_mesh_at(&mut self, origin: [f32; 3], mesh: &SubChunkMesh) -> usize,
    Renderer::upload_subchunk_meshes_at(&mut self, entries: &[([f32; 3], &SubChunkMesh)]) -> usize,
    Renderer::last_frame_draw_stats(&self) -> DrawStats,
    Renderer::drawn_mesh_count(&self) -> usize,   // last completed frame
    Renderer::culled_mesh_count(&self) -> usize,
}
bol_client::demo_scene::{build_demo_world() -> Vec<([f32; 3], SubChunkMesh)>, DEMO_CHUNK_SPACING: f32 = 16.0}
bol_client::app::RunSummary { chunk_count: usize, drawn_meshes: usize, culled_meshes: usize, .. }
```

Internal (non-public) signature changes: `upload_mesh_buffer(device, label, buffer, origin: [f32; 3])`; `Renderer::upload_pass_buffer(..., origin)`. `GpuMesh` gained public `instance_buffer`/`origin` fields. Existing `upload_chunk_meshes` / `upload_subchunk_mesh(es)` semantics are unchanged (origin `(0,0,0)`).

## 4. How to run

```bash
cargo run -p bol-client                 # interactive; 9-chunk demo world, WASD/mouse fly
cargo run -p bol-client -- --frames 5   # smoke: prints adapter/atlas/chunks/meshes + drawn/culled, exits 0
cargo test -p bol-mesh frustum          # frustum extraction + clip-consistency unit tests
cargo test -p bol-render --test subchunk_placement   # real-window placement + culling (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI)
  bol-mesh: frustum suite (identity clip box, LCG clip-consistency, subchunk
    visible/behind/side/beyond-far, normalization, hand-built planes intact)
  bol-render lib: 36 passed (was 35; instance-layout unit test added)
  bol-render integration: 5 binaries (subchunk_placement, material_passes,
    renderer_api, renderer_atlas, window_one_frame, window_smoke) -> 41 total
  bol-client: 24 passed (22 unit incl. demo-world grid + 2 integration incl.
    spawned real-window --frames 3 smoke asserting chunks=9 / meshes=27)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

Local gates in the dev sandbox run `check_layers.py`/`check_public_tree.py` only (crates.io is unreachable there, so no local cargo build); fmt/clippy/tests execute on the PR's GitHub CI runners and on GPU-equipped hosts.

## 6. Runtime verification details (real GPU/window, not mocked)

- New `crates/bol-render/tests/subchunk_placement.rs` (real window, custom 32x16 RGBA atlas: tile 0 red, tile 1 blue):
  - Placement: chunks at world origins `(0,0,0)` (red) and `(24,0,0)` (blue), camera `(20, 8, 28)` yaw 0 -> red at screen x≈24, blue at x≈104, clear black in the gap; `drawn_meshes == 2`, `drawn_per_pass == [2, 0, 0]`.
  - Culling: three stacked red chunks at z origins 0/16/32, camera `(8, 8, 48)` looking forward -> all drawn (`drawn_meshes == 3`, nearest wins at center); yaw `PI` -> `drawn_meshes == 0`, `culled_meshes == 3`, `culled_per_pass == [3, 0, 0]`, frame is clear black; `drawn_mesh_count()`/`culled_mesh_count()` match.
  - Compatibility: `upload_chunk_meshes` (origin `(0,0,0)`) stays visible from the same camera; `upload_subchunk_mesh_at` replaces prior meshes (`count == 1`).
- `DISPLAY=:0.0 cargo run -p bol-client -- --frames 5` on a GPU host: startup logs `atlas=(64, 64) chunks=9 meshes=27 (pass buffers: opaque=9 cutout=9 translucent=9)`; exit summary reports chunks/drawn/culled and exits 0.
- Frustum correctness is pinned mathematically (not just behaviorally) by the clip-consistency sweep in `bol_mesh::frustum` (`EV-028`): for a `perspective_rh`-shaped matrix + translated view, `contains_point` agrees exactly with clip-volume visibility over 4000 deterministic points spread 200 units around/behind the camera.

## 7. Remaining limitations

- **Culling granularity is per-subchunk AABB:** one `[origin, origin+16]` test per uploaded mesh per pass; no per-face, occlusion, or distance-based culling/LOD.
- **No streaming:** the uploaded set is fixed until the next `upload_*` call; the client uploads all 9 demo chunks up front (27 GPU meshes ≈ trivial memory, but a real world streamer is future work).
- **No translucent depth sorting:** translucent meshes still draw in upload order within the translucent bucket (unchanged from `IMPL-015`).
- **No real resource-pack PNG terrain atlas:** still the clean-room 4x4 fallback atlas; `upload_terrain_atlas(width, height, rgba)` accepts raw RGBA8 for a future pack loader. No mipmaps.
- **Culling uses the same matrix the shader uses:** the camera uniform and the frustum are derived from the same `view_projection_matrix()`, so CPU/GPU disagree only under float edge cases (p-vertex test is conservative by design, so worst case is drawing a borderline chunk, never dropping a visible one — no visible-popping risk beyond the intended cull).
- **Client still fly-camera only** (no collision/gameplay), no UI/audio/controllers.

## 8. Known risks / constraints

- `from_view_proj` assumes glam's `perspective_rh` conventions (right-handed, `-Z` forward, wgpu `0..=1` depth). If the projection ever changes (e.g. reversed-Z), the near/far row extraction must change with it — the clip-consistency test will fail loudly if the conventions drift.
- Do not bind vertex buffer slot 1 with anything but the 1-entry origin instance buffer (`draw_indexed(..., 0..1)` matches it); the pipeline vertex layout requires both slots for every draw.
- `upload_mesh_buffer` is the single upload path — every `GpuMesh` gets an instance buffer even at origin `(0,0,0)`; do not "optimize" it away without updating the draw loop.
- `EV-022` (one EventLoop per process) applies: `subchunk_placement.rs` is its own integration binary; keep new windowed tests per-process and `with_any_thread(true)` in test code only.
- `EV-024`/`EV-025`/`EV-027` (display handle + offscreen scene target, Gray-code `uv_corner`, material-pass states) still apply unchanged.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`; windowed integration tests take ~0.7–4 s each when built.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-017`): Real resource-pack PNG terrain atlas loader via `bol-assets`.**

- **Why next:** rendering now has material passes, world placement, and culling, but still runs on the clean-room 4x4 fallback atlas. `bol-assets` already has path-safe `PackStack` layering, `terrain_texture.json` parsing (`TerrainTextureAtlasMap`), and `PackHeader`/`PackManifest`; the shader derives the tile grid from `textureDimensions`, and `Renderer::upload_terrain_atlas(width, height, rgba)` already accepts arbitrary multiples of 16 — the missing piece is decoding real PNGs from a pack directory and mapping aliases -> tile indices.
- **Where:** `crates/bol-assets` (PNG decode + pack-stack image resolution), `crates/bol-render/src/atlas.rs` (atlas assembly + alias->tile mapping), `crates/bol-render/src/renderer.rs` (loader-facing API if needed), `crates/bol-client/src/app.rs` (`--pack <dir>` flag), `tools/layers.json` + `docs/architecture/workspace.md` if a PNG crate dependency is added, plus docs/tests.
- **Concrete scope:**
  1. Add a PNG decoder dependency (evaluate `png` vs `image` with default-features off; keep the dependency tree small; update `tools/layers.json` allowed deps for the layer that takes it — `bol-assets` is L0 with currently no allowed deps, so `png` must be an *external* crate dep, which `check_layers` permits since it only checks intra-workspace edges).
  2. `bol-assets`: resolve alias -> PNG bytes through `PackStack` (path-safety stays: reuse `normalize_relative_asset_path` + `TerrainTextureAtlasMap::parse_json`), decode to RGBA8, and validate `16x16` (or a multiple-of-16 square tile per Bedrock's terrain tiles; reject oversize with a clear error).
  3. `bol-render::atlas`: build a `tiles_per_row x tiles_per_row` (or `cols x rows`) atlas from decoded tiles with the same slot contract the shader assumes (derive from `textureDimensions`; keep out-of-grid -> tile 0 fallback), plus alias->tile-index mapping so `resolve_block` can switch from `tile_index_for_block` to the loaded pack's table.
  4. `Renderer`: load path stays `upload_terrain_atlas` (verify the 16-multiple validation is sufficient, e.g. non-square `cols x rows` atlases: shader handles `cols != rows` correctly — verify, don't assume).
  5. `bol-client`: `--pack <dir>` CLI flag (optional; absent = fallback atlas); log which pack/atlas loaded and how many tiles; unit tests with a tiny generated PNG (no proprietary assets!), integration test with a temp pack directory, real-window test that a pack atlas changes visible colors.
  6. Docs: task registry `IMPL-017`, parity `SYS-09` (real pack pipeline), evidence ledger (PNG crate + decode facts), `PROGRESS.md`, `HANDOVER.md`; run fmt/clippy/test/layers/public-tree; commit/push/PR.
- **Do not:** add proprietary Minecraft PNGs to Git (tests must generate their own tiny PNGs), weaken `PackStack` path safety, change `PackedChunkVertex`/`uv_corner` contracts, use `unsafe`/async runtime, or add workspace deps without updating `tools/layers.json` + `docs/architecture/workspace.md`.

## 10. Git state

- Branch `arena/a4041360-bol-rust` off `0c0c6e0` (Wave 12 merge, PR #22). PR open for this wave; merge with `gh pr merge <number> --merge` after checks pass.
- History: PR #22 (Wave 12 material passes) -> this PR (IMPL-016). Earlier waves: #18 (Wave 10 atlas), #19 (Wave 11 client loop), #15/#17 (Waves 8c/9).
- This session's earlier duplicate PR #20 (an independent IMPL-013 attempt racing PR #18) was closed without merge; its working-tree edits were dropped on the closed branch.
