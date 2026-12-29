# HANDOVER — Wave 9: Reusable `Renderer` API + Real Hardware GL (`IMPL-012`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave9-bol-render-renderer-api` (commits `da9bf5b`, `97f3eb9`, plus this wave's offscreen/blit commit and docs commit; PR #17)
**Scope:** Rendering foundation follow-up only (`bol-render` + CI layer registry + docs). No protocol/session/world changes, no `bol-client` binary yet.

## 1. What was implemented

- **Public reusable `Renderer`** in `crates/bol-render/src/renderer.rs`:
  `new(window: Arc<Window>, display_handle: OwnedDisplayHandle)`, `update_camera`, `upload_chunk_meshes`, `mesh_count`, `render`, `render_and_capture`, `resize`, plus `camera`, `width`, `height`, `format`, `window`, `adapter_summary`, `adapter_name`. The `window.rs` smoke harness (`render_one_frame`, `render_one_frame_with_options`, `render_frames_with_options`) remains public and is now implemented on top of `Renderer`.
- **Hardware GL selection actually works now (real defect fixed):**
  - `wgpu` 31 requires winit's `OwnedDisplayHandle` in `InstanceDescriptor::new_with_display_handle` for GL/EGL presentation. Without it, the hardware GL adapter reported the surface unsupported (`is_surface_supported() == false`) and `Renderer` silently ran on CPU `llvmpipe` Vulkan.
  - `Renderer::new` now takes the display handle and enumerates compatible adapters, selecting via the existing ADR-0004 hardware-over-software policy. Runtime-verified selected adapter on this host: `(radeonsi, kabini, ACO, ...)` with backend `Gl` (instead of `llvmpipe` Vulkan).
- **Offscreen scene target + presentation blit (GL constraint fixed):**
  - GL swapchain surfaces support only `RENDER_ATTACHMENT`; configuring `COPY_SRC` fails validation (`TextureUses(COPY_SRC | COLOR_TARGET)` not in supported usages `TextureUses(COLOR_TARGET)`).
  - Added `texture::create_color_target` (scene color target with `RENDER_ATTACHMENT | COPY_SRC | TEXTURE_BINDING`), a `shader::BLIT_SHADER_SOURCE`, and `pipeline::BlitPipeline` fullscreen-triangle pass.
  - `Renderer::render_impl` now renders the chunk scene into `scene_texture`, blits it to the surface, and (for capture) copies from `scene_texture` instead of the surface. Surface usage is `RENDER_ATTACHMENT` only.
  - Scene format prefers the surface format (color-space-consistent round trip) if it supports the required usages, else falls back through `Rgba8UnormSrgb`/`Bgra8UnormSrgb`/`Rgba8Unorm`/`Bgra8Unorm`; `CapturedFrame::format` reports the scene format.
- **Readback row-alignment bug fixed:** `copy_texture_to_buffer` rows are padded to `wgpu::COPY_BYTES_PER_ROW_ALIGNMENT` (256 B) and stripped back into tightly-packed RGBA8 rows, fixing captures at widths where `width * 4` is not 256-aligned (e.g. 80 px).
- **Windowed test isolation:** winit 0.30 allows only one `EventLoop` per process (`RecreationAttempt`), so the old 3 in-module window tests were mostly silently skipping. Moved them to per-process integration binaries:
  `tests/renderer_api.rs`, `tests/window_smoke.rs`, `tests/window_one_frame.rs`.
- **CI fix:** `tools/layers.json` now registers `bol-render` (L4) -> `bol-mesh` (L3); `check_layers.py` was red on `main` before this.
- **Docs synced:** task registry (`IMPL-012`, `IMPL-006` remaining list), `UNK-012`, evidence ledger (`EV-022`/`EV-023`/`EV-024`), parity matrix (`SYS-08`), `docs/architecture/workspace.md`, `PROGRESS.md`, this handover.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/renderer.rs` | New public `Renderer`, `RendererError`, `CapturedFrame`, `CLEAR_COLOR`, offscreen scene + blit path, aligned readback |
| `crates/bol-render/src/window.rs` | Smoke harness reimplemented over `Renderer`; passes `event_loop.owned_display_handle()` |
| `crates/bol-render/src/lib.rs` | Exports `pub mod renderer;` |
| `crates/bol-render/src/shader.rs` | Added `BLIT_SHADER_SOURCE` + compile test |
| `crates/bol-render/src/pipeline.rs` | Added shared texture bind group layout helper, `BlitPipeline` |
| `crates/bol-render/src/texture.rs` | Added `create_color_target` |
| `crates/bol-render/tests/renderer_api.rs` | Direct `Renderer` API integration test (one event loop/process) |
| `crates/bol-render/tests/window_smoke.rs` | Multi-frame smoke harness test |
| `crates/bol-render/tests/window_one_frame.rs` | Single-frame smoke test |
| `tools/layers.json` | `bol-render` layer 4, allowed `["bol-core", "bol-mesh"]` |
| `docs/...`, `HANDOVER.md`, `PROGRESS.md` | Registry/evidence/unknowns/parity/workspace/status sync |

## 3. Public API summary

```rust
bol_render::renderer::{Renderer, RendererError, CapturedFrame, CLEAR_COLOR}
Renderer::new(window: Arc<Window>, display_handle: winit::event_loop::OwnedDisplayHandle)
    -> Result<Renderer, RendererError>
Renderer::{update_camera, upload_chunk_meshes, render, render_and_capture, resize}
Renderer::{window, width, height, format, camera, mesh_count, adapter_summary, adapter_name}

bol_render::pipeline::{ChunkPipeline, BlitPipeline, PipelineError}
bol_render::shader::{CHUNK_SHADER_SOURCE, BLIT_SHADER_SOURCE, compile_wgsl, ...}
bol_render::texture::{GpuTexture, upload_rgba8, create_color_target, create_depth_texture, ...}
bol_render::window::{render_one_frame, render_one_frame_with_options,
                     render_frames_with_options, CapturedFrame, WindowRenderError}
```

## 4. How `bol-client` should initialize and use `bol-render`

```rust
// Inside ApplicationHandler::resumed(event_loop), on the real main thread:
let window = Arc::new(event_loop.create_window(attrs)?);
let mut renderer = Renderer::new(window.clone(), event_loop.owned_display_handle())?;
renderer.update_camera(&camera);
renderer.upload_chunk_meshes(&meshes);
// On RedrawRequested:
renderer.render()?;
// On WindowEvent::Resized(size): renderer.resize(size.width, size.height);
```

The display handle must come from the active event loop. Keep `any_thread` test-only; a real `bol-client` must create its event loop/window on the main thread.

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
cargo test -p bol-render --all-targets                                         -> 34 passed; 0 failed
CARGO_BUILD_JOBS=2 cargo test --workspace                                      -> PASS
python3 tools/check_layers.py                                                  -> OK
python3 tools/check_public_tree.py                                             -> OK
```

`bol-render` breakdown: 31 lib unit tests + 3 real-window integration tests (no skipped tests on this host with `DISPLAY=:0.0`).

## 6. Runtime verification (real display + hardware GPU)

- `tests/renderer_api.rs` opens a real 80x60 window (width exercises 256-B row padding), constructs `Renderer`, verifies adapter `backend: Gl` / `device_type: Other` and non-empty `adapter_name` (`radeonsi`), then drives: lit quad capture, camera yaw away shows background, plain `render()`, resize to 96x48 (plus zero-resize ignored) and capture, empty mesh upload clears geometry, empty `MeshBuffer`s skipped and multiple meshes uploaded/drawn.
- `tests/window_smoke.rs` drives the smoke harness across two frames with a resize between them (64x64 -> 96x48).
- `tests/window_one_frame.rs` covers single-frame `render_one_frame`.
- `shader::tests::valid_blit_shader_compiles_without_error` validates the blit WGSL on a real device.

## 7. Remaining limitations

- **No real terrain atlas.** The renderer still binds a 1x1 white placeholder texture; the terrain shader ignores `uv_corner`/`texture_layer_id`, so meshes render untextured white. `bol-assets` already has procedural fallback tiles and a terrain atlas map parser.
- **No `bol-client` crate/binary or persistent main-thread loop yet**; `Renderer` is ready for it.
- **No camera input** (mouse look/WASD) and no gameplay state.
- **No frustum culling integration** (multi-mesh upload/draw works; `bol-mesh::frustum` is unused by `bol-render`).
- **No mipmaps** (`mip_level_count: 1`).
- Blit is a simple 1:1 fullscreen sample; no scaling/HDR pipeline.
- `CapturedFrame::format` is the scene target format (on host GL typically the surface format family, e.g. `Bgra8UnormSrgb`/`Rgba8UnormSrgb`); pixel tests currently sum RGB brightness and are channel-order agnostic.

## 8. Known risks / unresolved constraints

- `EV-024`: hardware GL requires `OwnedDisplayHandle` in `InstanceDescriptor`; GL swapchain surfaces are render-attachment-only -> offscreen target + blit is mandatory for capture.
- `EV-022`: winit 0.30 permits one `EventLoop` per process; any new windowed test must live in its own integration-test binary (max one loop test per binary) or share one loop.
- `EV-023`: wgpu readback rows must be padded to `COPY_BYTES_PER_ROW_ALIGNMENT` (256 B).
- `UNK-012` marked resolved for `wgpu 31` + `winit 0.30` pairing; re-verify on upgrade.
- Host hardware GL is `radeonsi` (OpenGL 4.5); Vulkan remains CPU `llvmpipe` (`RSK-003` / `EV-020`).

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-013`): Wire real terrain atlas textures from `bol-assets` into `bol-render` and sample them in the chunk shader.**

- **Where:** `crates/bol-render/src/texture.rs` / `renderer.rs` / `shader.rs` / `pipeline.rs`; add `bol-assets` as a workspace dependency of `bol-render` in `crates/bol-render/Cargo.toml` and register it in `tools/layers.json` (`bol-assets` is L0, so allowed for L4 `bol-render`; run `python3 tools/check_layers.py`).
- **Why this next:** it is the smallest self-contained step that removes the largest visible rendering gap (white placeholder blocks) using the already-implemented `bol-assets` fallback tiles (`generate_fallback_tile`, `missing_texture_tile`, `FALLBACK_TILE_SIZE = 16`) and `TerrainTextureAtlasMap`. It does not require protocol/session decisions and unlocks visually meaningful client testing.
- **Concrete scope:**
  1. Build a clean-room atlas texture (e.g. a grid of 16x16 fallback tiles from `bol-assets`, or a small tile array) and expose a way to upload it on `Renderer` (e.g. `upload_terrain_atlas(width, height, rgba)` or an atlas builder in `bol-render`), replacing the 1x1 white placeholder for the terrain bind group while keeping the placeholder fallback for tests/empty state.
  2. Decode the vertex `uv_corner` (2 bits) and `texture_layer_id` fields in `CHUNK_SHADER_SOURCE` (see `bol_mesh::vertex::PackedChunkVertex` bit layout) to compute atlas UVs; verify with real GPU tests that a non-white tile (e.g. distinct color per tile) renders distinguishable pixels at quad center vs background, and that `texture_layer_id`/`uv_corner` select the right tile/quadrant.
  3. Keep all existing `bol-render` tests passing (34+), add shader/pipeline/upload tests, update task registry (`IMPL-013`), evidence/unknown/parity docs, `PROGRESS.md`, `HANDOVER.md`.
- **Do not:** add Minecraft proprietary assets to Git; use only `bol-assets` clean-room procedural fallback tiles. Do not use `unsafe`.

## 10. Git state

- Branch `feat/wave9-bol-render-renderer-api`; PR #17 merged into `main` (verify with `gh pr view 17` before continuing).
- Commits: docs commit (this handover) -> offscreen/blit commit -> `97f3eb9` (CI layer fix) -> `da9bf5b` (Renderer API) -> parent `4c7170d` (Wave 8 handover merge on `main`).
- After merge: `main == origin/main`; no open PRs from this wave.
