# HANDOVER — Wave 10: Clean-Room Terrain Atlas + Shader UV/Layer Sampling (`IMPL-013`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave10-terrain-atlas` (code commit `5443143` + this docs commit; PR #18)
**Scope:** `bol-render` terrain texturing only (+ `bol-assets` integration, layer registry, tests, docs). No protocol/session/world/client-loop changes.

## 1. What was implemented

- **Clean-room fallback atlas (`crates/bol-render/src/atlas.rs`):**
  - `4 x 4` row-major grid of `16x16` tiles (`64x64` RGBA8) built from `bol-assets` procedural fallback tiles (`generate_fallback_tile`, `missing_texture_tile`).
  - Tile `0` = missing-texture magenta/black checkerboard (`MISSING_TILE_INDEX`); tiles `1..=9` = `stone`, `cobblestone`, `dirt`, `grass_block`, `oak_planks`, `pale_oak_planks`, `water`, `sand`, `bedrock`; unused slots `10..=15` = missing-texture tile.
  - `tile_index_for_block(block_id)` maps identifiers to tile indices, unknown -> `MISSING_TILE_INDEX`.
  - `TILE_SIZE = 16`, `ATLAS_COLUMNS/ROWS = 4`, `ATLAS_WIDTH/HEIGHT = 64`, per-block `TILE_*` constants, `FALLBACK_TILE_BLOCKS`.
- **Chunk shader atlas sampling (`crates/bol-render/src/shader.rs`):**
  - Decodes `texture_layer_id` (`word1 & 0xFFFF`) and `uv_corner` (`(word0 >> 20) & 0x03`) in the vertex stage.
  - `uv_corner` mapping fixed to match `bol-mesh` `face_corners` order: `0=BL (0,0)`, `1=BR (1,0)`, `2=TR (1,1)`, `3=TL (0,1)` (Gray-code boundary order, NOT binary bits; caught a real shearing bug by the corner-texel test).
  - Fragment stage derives grid size from `textureDimensions(atlas_texture)`, maps layer -> `(col,row)`, clamps out-of-grid layers to tile `0`, quantizes interpolated UV to the selected tile's texel centers (`floor(clamp(uv,0,0.999) * 16) + 0.5`), so nearest sampling cannot bleed into neighboring tiles.
  - Existing AO/tint/block+sky light math unchanged.
- **Renderer API (`crates/bol-render/src/renderer.rs`):**
  - `Renderer::new` now uploads/binds the `64x64` fallback atlas instead of the 1x1 white placeholder.
  - New `Renderer::upload_terrain_atlas(width, height, rgba) -> Result<(), RendererError>`: validates non-zero width/height multiples of `16` and buffer length `width*height*4`; on error the previous atlas stays bound.
  - New `Renderer::terrain_atlas_dimensions() -> (u32, u32)`.
  - New `RendererError::InvalidAtlasDimensions { width, height }`; `RendererError::Texture` message generalized to terrain texture upload.
- **Dependency/layer registration:** `bol-render` now depends on `bol-assets` (L0); added to `tools/layers.json` (`bol-render` allowed deps `bol-core`, `bol-mesh`, `bol-assets`) and `docs/architecture/workspace.md`.
- **Tests:** smoke quads now use proper `uv_corner` order + `TILE_STONE`; added `crates/bol-render/tests/renderer_atlas.rs` real-window integration test.
- **Docs:** task registry `IMPL-013` (+ updated `IMPL-006` remaining list), evidence ledger `EV-025`, open unknowns test count, parity matrix `SYS-08`, `PROGRESS.md`, this handover.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/atlas.rs` | New: fallback atlas builder, tile catalog/lookup, constants, unit tests |
| `crates/bol-render/src/shader.rs` | Atlas sampling WGSL using `uv_corner` (face_corners order) + `texture_layer_id` + texel-center quantization |
| `crates/bol-render/src/renderer.rs` | Bind fallback atlas by default; `upload_terrain_atlas`, `terrain_atlas_dimensions`, `InvalidAtlasDimensions` |
| `crates/bol-render/src/lib.rs` | Export `pub mod atlas;` |
| `crates/bol-render/src/window.rs` | Smoke quad uses corners `0..=3` + `TILE_STONE` |
| `crates/bol-render/tests/renderer_api.rs` | Same smoke-quad update |
| `crates/bol-render/tests/renderer_atlas.rs` | New real-window atlas integration test |
| `crates/bol-render/Cargo.toml` | Added `bol-assets` path dependency |
| `tools/layers.json` | `bol-render` allowed deps include `bol-assets` |
| `docs/...`, `HANDOVER.md`, `PROGRESS.md` | Registry/evidence/unknowns/parity/workspace/status sync |

## 3. Public API added/changed

```rust
bol_render::atlas::{
    TILE_SIZE, ATLAS_COLUMNS, ATLAS_ROWS, ATLAS_WIDTH, ATLAS_HEIGHT,
    MISSING_TILE_INDEX, TILE_STONE, TILE_COBBLESTONE, TILE_DIRT,
    TILE_GRASS_BLOCK, TILE_OAK_PLANKS, TILE_PALE_OAK_PLANKS, TILE_WATER,
    TILE_SAND, TILE_BEDROCK, FALLBACK_TILE_BLOCKS,
    tile_index_for_block(&str) -> u16,
    fallback_atlas_rgba() -> Vec<u8>,
}
Renderer::upload_terrain_atlas(width: u32, height: u32, rgba: &[u8])
    -> Result<(), RendererError>
Renderer::terrain_atlas_dimensions() -> (u32, u32)
RendererError::InvalidAtlasDimensions { width: u32, height: u32 }
```

## 4. How callers map blocks to textures

Set each block's `bol_mesh::mesher::BlockRenderInfo.texture_layer` to `bol_render::atlas::tile_index_for_block(block_id)` (unknown IDs automatically map to the missing-texture tile 0), then upload meshes as before via `Renderer::upload_chunk_meshes`. To use a different clean-room grid (e.g. loaded from a user-provided resource pack later), call `Renderer::upload_terrain_atlas(width, height, rgba)` with any non-zero multiple-of-16 dimensions; the shader derives `columns = width/16`, `rows = height/16`.

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
cargo test -p bol-render --all-targets                                         -> 38 passed; 0 failed
CARGO_BUILD_JOBS=2 cargo test --workspace                                      -> PASS
python3 tools/check_layers.py                                                  -> OK (14 crates)
python3 tools/check_public_tree.py                                             -> OK
```

`38` = `34` lib unit tests + `4` per-process real-window integration tests (`renderer_api`, `renderer_atlas`, `window_one_frame`, `window_smoke`). No skipped tests on this host (`DISPLAY=:0.0`, hardware GL `radeonsi`).

## 6. Runtime verification details (real GPU, not mocked)

- `renderer_atlas.rs` drives `Renderer` on a real 96x96 window and hardware GL:
  1. Default `64x64` fallback atlas: `TILE_STONE` renders mid-gray (channel balance), missing tile 0 (constant corner 0) renders magenta center.
  2. Invalid atlas uploads (`30x16` non-multiple-of-16, wrong buffer length) return `InvalidAtlasDimensions`/`Texture`, keep `terrain_atlas_dimensions() == (64,64)`, and the next captured frame matches the prior missing-tile frame exactly (old atlas retained).
  3. Custom `32x16` 2-tile atlas (solid red tile 0 / solid blue tile 1): renderings with `texture_layer_id` 0 and 1 sample red and blue respectively.
  4. Out-of-grid layer 99 falls back to tile 0 (red).
  5. Custom `16x16` tile with distinct corner texels (`(0,0)` red, `(15,0)` green, `(15,15)` blue, `(0,15)` white): constant `uv_corner` 0..=3 samples the matching corner color, proving both shader decode order and texel-center quantization.
- Existing `renderer_api.rs` / `window_smoke.rs` / `window_one_frame.rs` tests still pass with proper-corner stone-textured quads on hardware GL.

## 7. Remaining limitations

- **No real Bedrock resource-pack PNG atlas decoding.** `bol-assets` currently parses metadata (`terrain_texture.json`, etc.) and generates clean-room procedural tiles; there is no PNG decoder or pack texture pipeline yet. `upload_terrain_atlas` accepts raw RGBA8 for a future pack loader.
- **No cutout/translucent material pipelines**: all uploaded meshes draw through the single chunky pipeline (flags decode is still future work); tint/lighting/AO are handled.
- **No `bol-client` crate/binary or persistent main-thread run loop yet**; `Renderer` is ready.
- **No camera input** (mouse look / WASD), no gameplay/session integration.
- **No frustum culling integration** (multi-mesh upload/draw works; `bol-mesh::frustum` unused by `bol-render`).
- **No mipmaps**; nearest filtering only, deterministic texel-center quantization.
- Only one hardcoded `ATLAS_TILE_SIZE = 16` contract between `bol-render::atlas::TILE_SIZE` and WGSL; changing tile size requires updating both.

## 8. Known risks / constraints

- `EV-024`: hardware GL requires `OwnedDisplayHandle` in `InstanceDescriptor`; GL swapchain surfaces are render-attachment-only, so offscreen target + blit is mandatory for capture.
- `EV-022`: winit 0.30 allows one `EventLoop` per process; new windowed tests must be their own integration-test binary (max one loop test per binary) or share one loop.
- `EV-023`: wgpu readback rows must be padded to `COPY_BYTES_PER_ROW_ALIGNMENT` (256 B).
- `EV-025`: `uv_corner` is Gray-code face-corner order `BL, BR, TR, TL`; do not decode as binary `(u,v)` bits.
- `UNK-012` remains resolved for `wgpu 31` + `winit 0.30`; re-verify on upgrades.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-014`): Add the `bol-client` crate with a persistent main-thread winit run loop and camera input built on `Renderer`.**

- **Where:** new `crates/bol-client/` (`Cargo.toml`, `src/main.rs`, `src/lib.rs` or `src/app.rs`, `src/camera_controller.rs`), add to workspace `members`/`tools/layers.json` as layer 5 with allowed deps `bol-render`, `bol-mesh`, `bol-assets`, `bol-core`, `bol-world` (register exact list and update `docs/architecture/workspace.md`).
- **Why this next:** `bol-render` now has the complete reusable `Renderer` + real fallback atlas sampling; the largest remaining blocker to seeing an actual playable client is a persistent main-thread `ApplicationHandler` run loop that owns the window/renderer and drives frames from real input. It also validates the `Renderer` API end-to-end outside test binaries.
- **Concrete scope:**
  1. `main()` creates the `EventLoop`/window on the real main thread (never `with_any_thread` in production; that stays test-only), creates `Renderer::new(window, event_loop.owned_display_handle())` in `resumed`, logs `adapter_name`/`adapter_summary`, and requests redraws.
  2. Handle `WindowEvent::Resized` -> `renderer.resize(w,h)`, `WindowEvent::RedrawRequested` -> update camera uniform + `renderer.render()`, `WindowEvent::CloseRequested` -> exit. Keep the loop synchronous (no async runtime).
  3. Add a small headless-testable `CameraController` module: WASD/arrow movement relative to yaw, mouse look sensitivity with pitch clamp, unit tests for movement/look/pitch clamp; wire winit keyboard/pointer events into it.
  4. Render a real textured demo scene using `bol-mesh::mesher::mesh_subchunk` on a small `bol-world` subchunk (or an uploaded clean-room quad/mesh if world wiring is too large in one step) with `texture_layer = atlas::tile_index_for_block("minecraft:stone")` and verify locally with a real window on this host; make sure `cargo test --workspace` stays green in headless CI (windowed path skips or is only in a binary, controller logic unit-tested).
  5. Update task registry (`IMPL-014`), parity (`SYS-08`/client row if appropriate), `PROGRESS.md`, `HANDOVER.md`; run fmt/clippy/test/layer/public-tree gates; commit/push/PR/merge.
- **Do not:** add proprietary assets, use `any_thread` in production code, add an async runtime, or add `unsafe`.

## 10. Git state

- Branch `feat/wave10-terrain-atlas`; PR #18 open against `main` at this writing (merged after checks pass — verify `gh pr view 18`).
- Commits: docs commit (this handover) -> `5443143` (atlas + shader + Renderer API + tests) -> parent `b85ad5a` (Wave 9 merge on `main`).
- After merge: `main == origin/main`; no open PRs from this wave.
