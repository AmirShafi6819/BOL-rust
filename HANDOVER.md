# HANDOVER — Wave 11: `bol-client` Main-Thread Run Loop + Camera Input (`IMPL-014`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave11-client-loop` (code commit `7c05bb1` + this docs commit; PR #19)
**Scope:** new `bol-client` L5 crate (persistent winit 0.30 run loop, `CameraController`, real `bol-world` demo subchunk, CLI/smoke test) + workspace/layer registration + tests + docs. No changes to `bol-render`'s shader/atlas/pipeline and no protocol/world/session behavior changes.

## 1. What was implemented

- **New crate `crates/bol-client` (workspace member; `tools/layers.json` layer `5`):**
  - Allowed workspace deps: `bol-render`, `bol-mesh`, `bol-world`, `bol-assets`, `bol-core`. Actual `Cargo.toml` deps: `bol-render`, `bol-mesh`, `bol-world`, `glam = "0.30"`, `winit = "0.30"` (all already in the workspace lockfile/dependency graph).
- **Persistent main-thread run loop (`crates/bol-client/src/app.rs`):**
  - `run(AppConfig)` builds a winit `EventLoop::new()` on the calling/main thread (no `with_any_thread`, no async runtime, no `unsafe`) and drives a `ClientApp: ApplicationHandler`.
  - `resumed`: creates the window (`960x600`, visible), calls `Renderer::new(window.clone(), event_loop.owned_display_handle())` once, sets the initial camera (`position (8, 13.5, 24)`, `yaw 0`, `pitch -0.38`), uploads the demo subchunk meshes, logs adapter name/summary/atlas dims/mesh count, requests the first redraw.
  - `RedrawRequested`: measures frame `dt` capped at `MAX_FRAME_DELTA_SECONDS = 0.1`, applies held movement keys via `CameraController::apply_movement`, uploads camera via `Renderer::update_camera`, calls `Renderer::render()`, counts frames, and requests the next redraw (continuous loop). Fatal render errors abort and are returned from `run`.
  - `Resized` -> `Renderer::resize(w, h)`; `CloseRequested` -> exit; Escape press -> exit; `Focused(true)` -> grab/hide cursor; `Focused(false)` -> release cursor, show cursor, clear held keys; `KeyboardInput` -> `CameraController::set_key`; raw `DeviceEvent::MouseMotion` (only when focused + cursor grabbed) -> `CameraController::apply_mouse_delta`.
  - X11 cursor-grab handling: tries `Locked`, falls back to `Confined`; `Locked` is unsupported on X11 and `Confined` requested from `Focused(true)` can transiently fail before the window is mapped, so the loop retries on early frames and logs one warning if still unavailable after 3 frames.
  - `--frames N` (`AppConfig::max_frames`) exits cleanly after `N` rendered frames (smoke/CI verification mode) and returns `RunSummary { frames_rendered, mesh_count, adapter_name, adapter_summary }`.
  - `AppConfig::parse_args` parses `--frames N` (rejects missing/zero/non-numeric values and unknown args); `USAGE` constant.
- **Camera controller (`crates/bol-client/src/camera_controller.rs`):**
  - Headless-testable, no window I/O.
  - `CameraController::new()` defaults: `move_speed = 6.0` blocks/s, `mouse_sensitivity = 0.0025` rad/count; `with_tuning` rejects non-positive/non-finite values.
  - Keys: `W`/`S`/`A`/`D` and arrow keys move horizontally relative to `camera.yaw` only (yaw `0` faces `-Z`; positive yaw turns toward `+X`); `Space` moves up (`+Y`), `ShiftLeft`/`ShiftRight` down. Opposite keys cancel; combined direction is normalized so diagonals are not faster; `dt <= 0`/NaN ignored and `dt` capped at `0.25 s`.
  - Mouse: `apply_mouse_delta(&mut camera, dx, dy)`: `yaw += dx * sensitivity`, `pitch -= dy * sensitivity`, pitch clamped to `±PITCH_LIMIT = ±(FRAC_PI_2 - 0.01)`; non-finite deltas ignored.
  - `clear_keys()` on focus loss to prevent stuck keys.
- **Demo scene (`crates/bol-client/src/demo_scene.rs`):**
  - Builds a real `bol_world::subchunk::PalettedStorage` (`is_runtime: true`, `bits_per_block: 3`, 7 palette entries `Runtime(0..=6)`, 4096 YZX indices): bedrock `y=0`, stone `y=1..=3`, dirt `y=4`, grass `y=5` with a `4x4` sand patch at `x,z >= 12`, and a `2x2x5` oak-plank pillar at `x/z 6..=7, y 6..=10`.
  - `resolve_block` maps runtime IDs to opaque `BlockRenderInfo` with `texture_layer = bol_render::atlas::tile_index_for_block(...)` for bedrock/stone/dirt/grass_block/oak_planks/sand; air/unknown/persistent -> `BlockRenderInfo::AIR`.
  - `build_demo_meshes()` calls `bol_mesh::mesher::mesh_subchunk(&storage, SubChunkNeighbors::default(), resolve_block)` and returns non-empty buckets (currently 1 opaque buffer).
- **CLI (`crates/bol-client/src/main.rs`):**
  - `bol-client [--frames N]`, `-h`/`--help` prints usage and exits 0; parse/run errors print to stderr and exit non-zero; success prints a one-line frame/adapter/mesh summary.
- **Tests (`crates/bol-client`):**
  - 14 `camera_controller` unit tests (forward/back/strafe/yaw-relative, arrows, vertical, diagonal normalization, opposing/released keys, unmapped keys, dt guards/cap, mouse look direction, pitch clamp both ways, non-finite deltas, tuning validation).
  - 4 `demo_scene` unit tests (palette/layout/counts, well-formed mesh + all six atlas layers present + no missing tile, determinism, resolver behavior).
  - 3 `app` unit tests (`AppConfig::parse_args`).
  - 2 integration tests in `crates/bol-client/tests/run_smoke.rs`: spawns the built `bol-client` binary with `--frames 3` as a child process and asserts success + adapter log + `meshes=1` + `rendered 3 frame(s)` (skips cleanly when no `DISPLAY`/`WAYLAND_DISPLAY` on headless CI); plus `--help`/bad-arg CLI checks that need no window.
- **Docs:** updated `docs/architecture/workspace.md` (L5 registration, registry narrative), `docs/project/task-registry.md` (`IMPL-014` row, refreshed `IMPL-006` remaining), `docs/compatibility/parity-matrix.md` (`SYS-08`, `SYS-15`), `docs/research/evidence-ledger.md` (`EV-026`), `docs/research/open-unknowns.md` (`UNK-012` test counts), `PROGRESS.md`, this handover.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-client/Cargo.toml` | New: L5 client crate + binary target |
| `crates/bol-client/src/lib.rs` | New: module docs/exports (`app`, `camera_controller`, `demo_scene`) |
| `crates/bol-client/src/app.rs` | New: `AppConfig`, `ClientError`, `RunSummary`, `run`, `ClientApp` winit loop, tests |
| `crates/bol-client/src/camera_controller.rs` | New: `CameraController` + 14 unit tests |
| `crates/bol-client/src/demo_scene.rs` | New: real `PalettedStorage` demo subchunk + meshing + tests |
| `crates/bol-client/src/main.rs` | New: CLI entry point |
| `crates/bol-client/tests/run_smoke.rs` | New: spawned real-window smoke + CLI integration tests |
| `Cargo.toml` | Add `crates/bol-client` workspace member |
| `Cargo.lock` | Lockfile entry for new crate |
| `tools/layers.json` | Register `bol-client` layer 5 with allowed deps |
| `docs/architecture/workspace.md` | L5 table row + updated narrative |
| `docs/project/task-registry.md` | `IMPL-014` row; `IMPL-006` remaining list |
| `docs/compatibility/parity-matrix.md` | `SYS-08` and `SYS-15` updates |
| `docs/research/evidence-ledger.md` | `EV-026` X11 cursor-grab/retry evidence |
| `docs/research/open-unknowns.md` | `UNK-012` test-count notes |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

## 3. Public API added

```rust
bol_client::app::{
    DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT, WINDOW_TITLE,
    INITIAL_CAMERA_POSITION, INITIAL_CAMERA_PITCH, INITIAL_CAMERA_YAW,
    MAX_FRAME_DELTA_SECONDS, USAGE,
    AppConfig { max_frames: Option<u32> } with Default + parse_args(...),
    ClientError::{EventLoop, Window, Renderer, NeverResumed},
    RunSummary { frames_rendered, mesh_count, adapter_name, adapter_summary },
    run(AppConfig) -> Result<RunSummary, ClientError>,
}
bol_client::camera_controller::{
    DEFAULT_MOVE_SPEED, DEFAULT_MOUSE_SENSITIVITY, PITCH_LIMIT,
    MAX_MOVEMENT_STEP_SECONDS,
    CameraController::{new, with_tuning, move_speed, mouse_sensitivity,
        set_key, clear_keys, apply_mouse_delta, apply_movement},
}
bol_client::demo_scene::{
    build_demo_storage() -> PalettedStorage,
    resolve_block(&PaletteEntry) -> BlockRenderInfo,
    build_demo_meshes() -> Vec<MeshBuffer>,
}
```

No public API in `bol-render`, `bol-mesh`, `bol-world`, or `bol-assets` changed in this wave.

## 4. How to run

```bash
cargo run -p bol-client                 # interactive window; WASD/arrows move, Space/Shift up/down, mouse look, Esc exits
cargo run -p bol-client -- --frames 5   # render 5 frames, print summary, exit 0 (smoke)
cargo run -p bol-client -- --help
```

Requires a display server (`DISPLAY`/`WAYLAND_DISPLAY`); on this host it selects hardware GL `(radeonsi, kabini, ACO)` per ADR-0004.

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
cargo test -p bol-client --all-targets                                         -> 23 passed; 0 failed
  (21 lib unit + 2 integration; real-window child-process test ran on this host)
CARGO_BUILD_JOBS=2 cargo test --workspace                                      -> PASS
python3 tools/check_layers.py                                                  -> OK (15 workspace crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

## 6. Runtime verification details (real GPU/window, not mocked)

- `DISPLAY=:0.0 cargo run -p bol-client -- --frames 5` (on this host):
  - Logged `adapter=" (radeonsi, kabini, ACO, DRM 2.51, ...)" summary=AdapterSummary { backend: Gl, device_type: Other } atlas=(64, 64) meshes=1 (1 demo subchunk buffer(s))`.
  - Rendered 5 frames, printed `rendered 5 frame(s) ... with 1 mesh(es)`, exit code `0`.
  - First smoke run (before retry) logged `bol-client: cursor grab unavailable; mouse look disabled`; after adding per-frame retry the 5-frame run emitted no warning (grab succeeded on a later frame; see `EV-026`).
- `cargo test -p bol-client --all-targets`: `tests/run_smoke.rs` spawned `bol-client --frames 3` as a separate process on the real display and passed; help/bad-arg integration checks passed without a window.
- Demo mesh unit tests confirm non-empty opaque geometry, valid packed local coordinates `0..=16`, quad-aligned vertices/indices, and all six expected atlas tile IDs (`bedrock/stone/dirt/grass_block/oak_planks/sand`) with no missing tile.

## 7. Remaining limitations

- **Single subchunk at world origin only:** `Renderer` and the mesher use local `0..=16` coordinates; there is no per-chunk placement/translation or multi-chunk streaming in the client yet.
- **Single opaque rendering path:** `Renderer::upload_chunk_meshes` accepts flat `MeshBuffer`s drawn by one opaque pipeline (`BlendState::REPLACE`, depth write on, back-face culling). `bol-mesh` already emits cutout/translucent buckets and `bol-assets` water tile has alpha `0xCC`, but the renderer has no cutout alpha-discard or translucent blending pass yet (next task `IMPL-015`).
- **No resource-pack PNG texture atlas:** still the clean-room 4x4 `bol-assets` fallback atlas; `upload_terrain_atlas` accepts raw RGBA8 for a future pack loader.
- **No frustum culling integration:** all uploaded meshes are drawn each frame (`bol-mesh::frustum::Frustum::intersects_aabb` exists and is unit-tested, but has no `from_view_proj` constructor and is unused by `bol-render`).
- **No mipmaps** (nearest sampling + texel-center quantization only).
- **No gameplay/world/session integration:** no physics/collision, no block interaction, no `bol-session` connection, no `bol-game` state, no UI/HUD/audio; camera can fly freely through geometry.
- **No controllers/clipboard/X11-vs-Wayland input abstraction beyond winit** (raw mouse motion not delivered on Wayland's confined path the same way as X11; `CursorGrabMode::Locked` is available on Wayland).
- **X11 `Confined` grab may still be unavailable** if another client grabs the pointer; the client warns and continues with keyboard-only movement.

## 8. Known risks / constraints

- `EV-022`: winit 0.30 allows one `EventLoop` per process; `run()` must be called from the real main thread in production (`tests/` use a child process, never in-process duplicate loops).
- `EV-024`: `Renderer::new` needs `OwnedDisplayHandle`; hardware GL needs offscreen scene target for capture.
- `EV-025`: `uv_corner` mapping is face-corner Gray-code order `BL, BR, TR, TL`; do not "fix" shader decode.
- `EV-026`: on X11 `Locked` is unsupported and `Confined` can transiently fail before window map; keep the early-frame retry. Raw mouse motion only applies while focused AND grabbed.
- Model frame delta is capped (`0.1 s` app, `0.25 s` controller) so stalls don't teleport the camera.
- Host is 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`, avoid parallel window tests spawning multiple heavy windows at once on low-memory machines.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-015`): Opaque/cutout/translucent material passes + per-bucket `SubChunkMesh` upload.**

- **Where:** `crates/bol-render/src/{pipeline.rs,shader.rs,renderer.rs}`, `crates/bol-assets/src/fallback.rs`, `crates/bol-render/src/atlas.rs`, `crates/bol-client/src/demo_scene.rs` (+ `app.rs` if upload call changes), plus a new per-process real-window integration test in `crates/bol-render/tests/` and docs.
- **Why this next:** `bol-mesh::mesher::mesh_subchunk` already splits geometry into `opaque`/`cutout`/`translucent` buckets and sets `FLAG_CUTOUT`/`FLAG_TRANSLUCENT`, and `bol-assets` already generates a water fallback tile with alpha `0xCC`, but `Renderer::upload_chunk_meshes(&[MeshBuffer])` draws every buffer with the single opaque pipeline (`BlendState::REPLACE`, depth write enabled, no alpha discard), so leaves/water would render as solid opaque quads. This is the next visible rendering-maturity gap exposed by the client demo.
- **Concrete scope:**
  1. `bol-render` pipeline: add material-pass pipeline states — opaque unchanged; cutout same as opaque plus fragment alpha discard (`sampled.a < 0.5` discarded; use a separate WGSL fragment entry point or a pipeline override constant, whichever validates cleanly on wgpu 31/naga — verify, don't assume); translucent uses `BlendState::ALPHA_BLENDING`, `depth_write_enabled: false`, depth compare `Less`, drawn after opaque+cutout so blending sees resolved opaque color. Keep back-face culling and depth-tested opaque behavior unchanged.
  2. `Renderer`: add `upload_subchunk_mesh(&mut self, mesh: &SubChunkMesh) -> usize` / `upload_subchunk_meshes(&mut self, meshes: &[SubChunkMesh]) -> usize` (or equivalent) storing buffers with their pass and drawing `opaque -> cutout -> translucent` with the matching pipelines/bind groups; keep `upload_chunk_meshes(&[MeshBuffer])` as opaque-only compatibility for existing tests/API; expose per-pass mesh counts or stats accessor. Document draw-order and depth-write contract.
  3. Fallback atlas + `bol-assets`: add clean-room procedural cutout tile(s), e.g. `minecraft:oak_leaves` with transparent pixels (alpha 0) and opaque leaf pixels, in the unused atlas slots (10..=15 currently hold the missing tile); update `FALLBACK_TILE_BLOCKS`, per-block `TILE_*` constants, `tile_index_for_block`, and atlas unit tests. Keep `TILE_SIZE = 16` contract with the WGSL shader.
  4. `bol-client::demo_scene`: add cutout leaves (`BlockRenderLayer::Cutout`) and translucent water (`BlockRenderLayer::Translucent`, `tile_index_for_block("minecraft:water")`) blocks to the demo subchunk, resolve their layers/tints, and upload via the new subchunk/bucket API. Keep `--frames N` smoke working on this host.
  5. Tests: real-window integration test(s) in a new per-process integration binary proving (a) cutout tile texels with alpha 0 let the clear color/background through while opaque texels draw, (b) translucent quad blends over an opaque quad (observed color between both) and does not occlude geometry behind it, (c) opaque draw still depth-tests/culls as before; unit tests for atlas slot mapping/tile indices and pass classification. Update existing smoke/demo tests if mesh counts change.
  6. Docs: task registry `IMPL-015` + refresh `IMPL-006` remaining list; parity `SYS-08` (and `SYS-09` if fallback tiles change); evidence ledger for whatever wgpu state/override behavior is verified; `PROGRESS.md`; `HANDOVER.md`; run fmt/clippy/test/layers/public-tree; commit/push/PR/merge.
- **Do not:** add proprietary assets, change the `uv_corner` mapping, use `unsafe`/an async runtime, put `with_any_thread` in production code, or add new workspace crate dependencies without updating `tools/layers.json` + `docs/architecture/workspace.md`.

## 10. Git state

- Branch `feat/wave11-client-loop`; PR #19 (`feat(bol-client): persistent main-thread run loop and camera input`) open against `main`; docs commit with this handover pushed after the code commit. Verify with `gh pr view 19`, wait for checks, merge with `gh pr merge 19 --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting the next wave.
- Other agents may work in the same repo concurrently: always check `git status`/`git log` before committing, stage only your own paths, and never run destructive git commands. If `main` advanced concurrently, rebase/merge as needed before opening/merging the PR.
- Commits on this branch: `7c05bb1` (`feat(bol-client): persistent main-thread run loop and camera input`) + docs commit on top; parent `a2db9e0` (Wave 10 merge on `main`).

---

# Wave 11b addendum — client verification + benchmark follow-up (`IMPL-014`)

**Date:** 2026-12-30 (same day, after PR #19 merged)
**Branch:** `feat/wave11b-bol-client-capture-benchmark`
**Scope:** additive `bol-client`-only follow-up to the merged wave-11 client loop. No `bol-render`/`bol-mesh`/`bol-world`/demo-scene changes; deliberately does **not** touch the material-pass work queued as `IMPL-015` below.

## Why

The merged wave-11 smoke test asserted only stdout text (`rendered 3 frame(s)`, `adapter=`, `meshes=1`) — a run that rendered nothing but black frames would still pass. The client also had no frame-time measurement, and the window size was hardcoded, forcing smoke runs at 960x600.

## What was added (in the merged PR's API shape)

- `AppConfig { max_frames, width, height, capture_last_frame }` with `--width W`, `--height H`, `--capture` flags (defaults unchanged: 960x600, unbounded, no capture).
- `RunSummary::elapsed: Option<Duration>` and `RunSummary::last_frame: Option<CapturedFrame>`; the run loop captures only the configured final frame (`render_and_capture`) so steady-state frames keep the cheap present-only path.
- Binary output additions: `frame time: {s}s total ({fps} fps over N frame(s))` and `captured frame {w}x{h}: center_brightness={c} corner_brightness={k}`.
- Tests: `client_binary_capture_proves_visible_geometry_in_the_final_frame` (pixel-level: center > corner, so all-black frames fail), `client_binary_rejects_bad_window_flags_headlessly`, and three new `parse_args` unit tests.

## Verification

All gates pass (fmt, workspace clippy `-D warnings`, `cargo test --workspace` — 35 test binaries, `check_layers.py`, `check_public_tree.py`). On Xvfb + a real `wgpu` GL device (llvmpipe): all four `run_smoke` tests genuinely render; the capture diagnostic reports `center_brightness=499 > corner_brightness=0`; `bol-client --frames 60 --width 320 --height 200 --capture` exits 0 at `581.6 fps`.

## Note for the `IMPL-015` agent

`RunSummary` is no longer `Clone` (it may own a captured frame's pixel buffer) — derive `Clone` on a wrapper or capture separately if you need to clone summaries. The `--capture` path composes with whatever upload API change you make; only `render_frame`'s final-frame branch touches rendering calls.
