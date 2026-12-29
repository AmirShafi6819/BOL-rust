# HANDOVER — IMPL-006 Renderer Foundation (`bol-render`)

**Date:** 2026-12-29
**Scope completed:** Renderer foundation only (per task scope boundaries — no login/auth, no RakNet/protocol changes, no `bol-world`/`bol-mesh` rewrites, no `bol-client` binary).

## 1. What was implemented

Starting from a merged-but-incomplete state (real window module uncommitted, broken against the pinned `wgpu 31` API), this work delivered a complete, tested, runtime-verified rendering foundation across three incremental PRs:

- **Wave 8a (PR #13):** Fixed the `wgpu 31` presentation API break (`SurfaceTexture::present()` does not exist in `wgpu 31`; moved to `Queue::present(SurfaceTexture)`), verified against the pinned `wgpu-31.0.1` source rather than guessed. Added full `CurrentSurfaceTexture` variant handling (`Success`/`Suboptimal`/`Timeout`/`Occluded`/`Outdated`/`Lost`/`Validation`).
- **Wave 8b (PR #14):** Added `Camera`/`CameraUniform` (glam-based view/projection matrices), validated RGBA8 texture upload + `Depth32Float` depth buffer, a WGSL chunk-terrain shader that unpacks `bol-mesh`'s `PackedChunkVertex` 3x`u32` bit layout with synchronous compile-error reporting, and safe (no `unsafe`) GPU buffer upload for `bol-mesh::mesher::MeshBuffer`.
- **Wave 8c (PR #15):** Built the real depth-tested `ChunkPipeline` (bind group layouts, 12-byte vertex buffer layout, back-face culling) and wired everything into the window's render pass: a real mesh, a real (placeholder) texture, a real camera uniform, and resize handling (surface reconfigure + depth buffer recreate + camera aspect update).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/Cargo.toml` | Added `winit`, `bol-mesh`, `glam`, `bytemuck` dependencies |
| `crates/bol-render/src/lib.rs` | Added `camera`, `mesh_upload`, `pipeline`, `shader`, `texture`, `test_support` modules |
| `crates/bol-render/src/window.rs` | New real-window module: event loop, surface, pipeline integration, resize, frame capture |
| `crates/bol-render/src/camera.rs` | New: `Camera`, `CameraUniform` |
| `crates/bol-render/src/texture.rs` | New: `upload_rgba8`, `create_depth_texture`, `GpuTexture` |
| `crates/bol-render/src/shader.rs` | New: `compile_wgsl`, `CHUNK_SHADER_SOURCE` |
| `crates/bol-render/src/mesh_upload.rs` | New: `upload_mesh_buffer`, `GpuMesh` |
| `crates/bol-render/src/pipeline.rs` | New: `ChunkPipeline`, `PipelineError`, `DEPTH_FORMAT` |
| `crates/bol-render/src/test_support.rs` | New (test-only): `request_test_device` |
| `docs/project/task-registry.md` | Updated `IMPL-006` row to `READY_FOR_INTEGRATION` with full verified-capability description |
| `docs/research/open-unknowns.md` | Marked `UNK-012` `RESOLVED` with the exact wgpu/winit versions and the API breaks found |
| `HANDOVER.md` | This file (new) |

Unchanged, not touched: `crates/bol-render/src/device.rs`, `crates/bol-render/src/offscreen.rs` (both pre-existing, still used as-is).

## 3. Architecture and public APIs added

```
bol_render::
├── camera::{Camera, CameraUniform}
├── device::request_device                       (pre-existing)
├── mesh_upload::{GpuMesh, upload_mesh_buffer}
├── offscreen::{render_triangle_to_bytes, RenderError}  (pre-existing)
├── pipeline::{ChunkPipeline, PipelineError, DEPTH_FORMAT}
├── shader::{compile_wgsl, ShaderCompileError, CHUNK_SHADER_SOURCE}
├── texture::{GpuTexture, upload_rgba8, create_depth_texture, TextureUploadError}
├── window::{render_one_frame, render_one_frame_with_options,
│            render_frames_with_options, CapturedFrame, WindowRenderError}
├── {Backend, DeviceType, AdapterSummary, select_best_adapter,
│    enumerate_adapters, backend_from_wgpu, device_type_from_wgpu}  (pre-existing)
```

`ChunkPipeline` owns the `wgpu::RenderPipeline` plus the two bind group layouts (`camera_bind_group_layout` at group 0, `texture_bind_group_layout` at group 1) and exposes `create_camera_bind_group`/`create_texture_bind_group` builder methods. The vertex buffer layout is exactly 12 bytes (`3x Uint32`), matching `bol_mesh::PackedChunkVertex` byte-for-byte -- this is the integration contract between `bol-mesh` and `bol-render` and must not drift if either crate's vertex format changes.

## 4. How `bol-client` should initialize and use `bol-render`

`render_one_frame`/`render_one_frame_with_options`/`render_frames_with_options` in `window.rs` are currently **test/smoke-test harnesses**: each opens its own window, renders N frames, and returns. They are not the production API shape for a real game client with a persistent run loop. For `bol-client`, the recommended integration (next task, see §9) is to extract `FrameApp`'s logic into a public, long-lived `Renderer` type with:

```rust
let mut renderer = Renderer::new(window)?;           // once, from main()
loop {
    renderer.update_camera(&camera);
    renderer.upload_chunk_meshes(&meshes);            // from bol-world/bol-mesh
    renderer.render()?;                                // every frame
    // handle WindowEvent::Resized -> renderer.resize(w, h)
}
```

Critically: **create the real event loop/window from `main()` on the actual main thread** (`render_one_frame`, not `render_one_frame_with_options(.., true)` -- the `any_thread` escape hatch is test-only and must never be used in the real client, per winit's own documented cross-platform hazard warning).

## 5. Build and test results (exact commands and outputs)

```
cargo fmt --all -- --check                                        -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings  -> PASS
cargo test -p bol-render --all-targets                            -> 32 passed; 0 failed
CARGO_BUILD_JOBS=2 cargo test --workspace --no-fail-fast          -> all crates passed; 0 failed
```

## 6. Actual runtime verification results (not mocked)

Run on this development host, which has a real display server and a real GL adapter (Mesa `radeonsi`; Vulkan on this host only exposes a CPU/llvmpipe fallback, unchanged from prior research):

- `window::tests::opens_a_real_window_and_reads_back_the_cleared_frame`: a real OS window opens, a real `wgpu` device/queue is created against it, a frame renders and is read back; background pixels confirmed near-black.
- `window::tests::renders_a_lit_textured_quad_distinguishable_from_the_background`: the real chunk shader + pipeline + uploaded mesh + uploaded texture draw a quad that is measurably brighter at frame center than the cleared background at a corner -- direct evidence the full vertex-unpack -> camera-transform -> lighting -> texture-sample pipeline executes correctly on real GPU hardware.
- `window::tests::resize_between_frames_reconfigures_surface_and_depth_buffer`: a second frame rendered after a programmatic resize reports the new width/height and a correctly-resized readback buffer, confirming `handle_resize` correctly reconfigures the surface and recreates the depth buffer.
- `shader::tests::valid_chunk_shader_compiles_without_error` / `malformed_wgsl_source_is_rejected_with_a_clear_error`: real device-side WGSL validation, both the success and failure paths.
- `pipeline::tests::chunk_pipeline_builds_successfully_on_available_adapter`: the full pipeline (shader + both bind group layouts + depth state) builds successfully against a real device.
- `texture::tests::upload_rgba8_round_trip_on_available_adapter`: a real 2x2 RGBA8 upload succeeds.

All of the above are skip-with-a-printed-reason (not silently-pass) on any environment with no GPU/display -- see `has_display_server()`/`test_support::request_test_device()`. On a headless CI runner with neither a display server nor any `wgpu` adapter at all, these tests will report "skipping" rather than failing or falsely claiming success.

## 7. Remaining technical limitations

- **No real terrain atlas.** The window path uses a 1x1 white placeholder texture; texture-atlas loading from actual Bedrock resource pack assets is not implemented (out of scope for this task; tracked nowhere yet -- should become its own `IMPL-00X` task).
- **No `bol-client` binary / persistent run loop.** Current API is smoke-test shaped (open window, render N frames, exit). Extracting a real `Renderer` type with a persistent loop is the next task (§9).
- **No camera input handling** (mouse look / WASD movement) -- `Camera` is a pure data type with no input binding.
- **No multi-chunk rendering or frustum culling integration**, though `bol-mesh::frustum::{Frustum, Aabb3f}` already exists and is unused by `bol-render` so far.
- **No mipmapping** on uploaded textures (`mip_level_count: 1` in `texture.rs`).
- **Only one quad is rendered** as the smoke-test geometry; real multi-mesh / multi-draw-call batching for a full chunk column is not implemented.

## 8. Known risks and unresolved unknowns

- `UNK-012` (wgpu/winit/rustc lockstep) is now marked **RESOLVED** in `docs/research/open-unknowns.md` for the `wgpu 31` + `winit 0.30` pairing used here; if either is upgraded later, re-verify (this task found and fixed two real API breaks between versions, so do not assume future upgrades are drop-in).
- `RSK-003` (Vulkan-only-exposes-llvmpipe on this host) remains relevant: `select_best_adapter`'s hardware-over-software policy is unit-tested and also now runtime-confirmed to correctly prefer the real GL adapter over the software Vulkan one on this host.
- Task registry / parity matrix discrepancy (flagged in the prior read-only audit) is **partially addressed**: `IMPL-006`'s task-registry row is now accurate and current. `docs/compatibility/parity-matrix.md` (`SYS` rows) was **not** updated this session and likely still understates `bol-render`'s actual maturity -- a follow-up doc-sync pass should touch it.

## 9. Exact next implementation task for the successor agent

**Task:** Extract `FrameApp`'s per-frame logic (camera update, mesh/texture binding, render pass) out of the test-only `window.rs` smoke-test harness into a public, reusable `Renderer` struct suitable for a persistent `bol-client` run loop.

- **Where:** new `crates/bol-render/src/renderer.rs`, keeping `window.rs`'s `FrameApp`/`render_one_frame*` as the test harness (it can be reimplemented in terms of the new `Renderer` to avoid duplicating logic).
- **Why this and not texture-atlas loading or `bol-client` itself:** this is the smallest change that removes the biggest blocker to real use -- today nothing outside a test can call into the renderer without re-deriving all of `FrameApp`'s setup. Once `Renderer::new`/`update_camera`/`upload_chunk_meshes`/`render`/`resize` exist as a real public API, both a `bol-client` binary and a texture-atlas loader become straightforward follow-on tasks that don't block each other.
- **Suggested test:** reuse the existing `render_frames_with_options`-style multi-frame test pattern, but driving the new `Renderer` directly (not through `ApplicationHandler`), to confirm the extracted API behaves identically to the current inline logic.

## 10. Git state

- **Branch:** `main`, fast-forwarded through all three PRs plus this docs commit.
- **Commits (newest first):** this handover/docs commit -> `84eeebb` (PR #15 merge) -> `ebd96e9` (wave 8c) -> `a531913` (PR #14 merge) -> `0e9241e` (wave 8b) -> `0d2f059` (PR #13 merge) -> `6c5435a` (wave 8a).
- **PRs:** [#13](https://github.com/AmirShafi6819/BOL-rust/pull/13) merged, [#14](https://github.com/AmirShafi6819/BOL-rust/pull/14) merged, [#15](https://github.com/AmirShafi6819/BOL-rust/pull/15) merged. All three are `MERGED` into `main`; no open PRs from this task.
- **Working tree:** clean except for this handover/doc commit, prepared next.
