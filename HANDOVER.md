# HANDOVER — Wave 22: Dynamic Horizontal Subchunk-Window Streaming (`IMPL-025`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave22-chunk-streaming` (from `main@4d8d2a6`; PR #43, unmerged)
**Scope:** `bol-client` no longer renders a static `3x1x3` demo grid. A new `bol-client::streaming` module owns a horizontal subchunk window around the camera's floor-divided subchunk center, loads chunks through a caller-supplied loader, neighbor-meshes only loaded window cells, skips work while the center is unchanged, and re-uploads the whole placed mesh set through the existing `Renderer::upload_subchunk_meshes_placed` when the camera crosses a `16`-block boundary. `bol-client` uses radius `1` seeded at the initial camera position so the initial `3x1x3` scene and logs are unchanged. No dependency or `bol-render`/`bol-world`/`bol-mesh` production-code changes.

## 1. What was implemented

- **New streaming module (`crates/bol-client/src/streaming.rs`):**
  - `pub const DEFAULT_STREAM_RADIUS: i32 = 1;`
  - `pub struct ChunkPos { pub x: i32, pub z: i32 }` with:
    - `ChunkPos::from_world_position(Vec3) -> Self` using floor division (`-0.01 / 16` -> `-1`, `15.99` -> `0`, `16.0` -> `1`).
    - `ChunkPos::origin(self) -> [f32; 3]` returning `[x as f32 * 16, 0.0, z as f32 * 16]` (single horizontal `y=0` render layer).
  - `pub struct StreamUpdate { center, generation, loaded, added, removed, mesh_bucket_count }` — `generation` starts at `1` on the first update and increments per rebuild; `added`/`removed` diff the **actually loaded** coordinate sets (sparse loaders returning `None` are counted accurately); `mesh_bucket_count` counts non-empty opaque/cutout/translucent buffers.
  - `pub struct ChunkStreamer` with:
    - `new(horizontal_radius: i32)` (negative clamped to `0`), `horizontal_radius()`, `center() -> Option<ChunkPos>`, `generation() -> u64`, `scene() -> &[PlacedSubChunk]`.
    - `update(&mut self, position: Vec3, load: impl FnMut(ChunkPos) -> Option<PalettedStorage>) -> Option<StreamUpdate>`:
      - First update always establishes the center.
      - Same center subchunk as previous update -> returns `None` immediately **without calling `load`** or re-meshing.
      - Center change -> iterates the `(2r+1)^2` grid row-major (`dz` outer, `dx` inner), saturating coordinate offsets, calls `load` per cell, stores returned storages in deterministic order, diffs loaded coords against the previous loaded set for `added`/`removed`.
      - Meshes every loaded cell via `bol_mesh::mesh_subchunk` with `SubChunkNeighbors` referencing only other **loaded** cells in the new window (`west`/`east`/`north`/`south`; `up`/`down` empty). Chunks outside the new window are never used as neighbors, so window-edge blocks regain exterior faces; adjacent loaded chunks still cull shared opaque boundary faces. Uses `demo_scene::resolve_block`.
      - Replaces the stored scene atomically and returns the summary.
- **Client integration (`crates/bol-client/src/app.rs`, `lib.rs`):**
  - `ClientApp` holds `streamer: Option<ChunkStreamer>`.
  - Startup creates `ChunkStreamer::new(DEFAULT_STREAM_RADIUS)`, calls `update(camera.position, |_| Some(demo_scene::build_demo_storage()))` (initial camera `(8, 13.5, 24)` -> center `(0, 1)`, `9` chunks, `27` buckets — identical to the previous `3x1x3` scene), uploads `streamer.scene()` through `upload_subchunk_meshes_placed`, and keeps the existing startup log line (`meshes=27 (9 placed subchunks 3x1x3: ...)`).
  - Each frame after `controller.apply_movement`: calls `streamer.update(camera.position, |_| Some(demo_scene::build_demo_storage()))`; if it returns `Some(update)`, re-uploads `streamer.scene()` (replacing the renderer's placed mesh set), updates `mesh_count`/`subchunk_count`, and logs:
    `bol-client: stream window -> chunk (x, z): N subchunk(s), M mesh bucket(s) (opaque=... cutout=... translucent=...; +A loaded, -R unloaded, generation G)`.
  - `lib.rs` module docs list `streaming`; `demo_scene::build_demo_scene` remains for tests/compatibility.
- **Real-window streamed replacement proof (`crates/bol-render/tests/frustum_culling.rs`, extended):**
  - After the existing placement/culling/black-clear assertions, replaces the two-uploaded-chunk scene with a single shifted red chunk at origin `[8, 0, -8]` via `upload_subchunk_meshes_placed`, asserting returned upload count `1` and `renderer.mesh_count() == 1` (replace-not-append).
  - Moves the camera to `(16, 8, 24)` looking at the new chunk and captures a real frame: `drawn_mesh_count() == 1`, `culled_mesh_count() == 0`, **zero green pixels** from the old window's chunk, red pixels present, and center pixel red. Passes on hardware GL `radeonsi`.
- **Tests / counts:**
  - `bol-client`: `29` lib unit tests (`25 -> 29`, 4 new streaming tests) + `3` integration = `32` total.
    - New tests: floor division/origin/radius clamp; initial demo-window equality (`scene == build_demo_scene()`), same-center update returns `None` with zero loader calls, `+X` shift (`+3/-3`, origin set updated), negative-coordinate shift (`0, -1` window spans z `-32..=0`); loaded-neighbor-only boundary culling (two touching blocks -> 5 quads each, then removing the west chunk restores 6 quads on the east block); radius `0` (1 chunk/3 buckets) and radius `2` (25 chunks, `-32..=32` x span, empty storages -> 0 buckets).
  - `bol-render`: `50` tests (`41` lib + `9` integration) — counts unchanged, `frustum_culling` extended with the streamed-replacement scenario.
  - Full workspace (`bol-assets` 29, `bol-mesh` 11, etc.) all pass, 0 failures.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-client/src/streaming.rs` | New `ChunkPos`, `StreamUpdate`, `ChunkStreamer`, `DEFAULT_STREAM_RADIUS` + 4 unit tests |
| `crates/bol-client/src/lib.rs` | Registers and documents `pub mod streaming`; crate docs updated |
| `crates/bol-client/src/app.rs` | Creates/updates streamer, uploads initial streamed scene, rebuilds/replaces on chunk-boundary crossing, logs window shifts |
| `crates/bol-render/tests/frustum_culling.rs` | Extends real-window test with streamed scene replacement (`uploaded=1`, old green pixels gone, new red chunk renders) |
| `docs/project/task-registry.md` | New `IMPL-025` row; `IMPL-006` remaining/implemented summary refreshed |
| `docs/compatibility/parity-matrix.md` | `SYS-08` counts (`bol-client` 32 = 29+3) + streaming description/limitations |
| `docs/research/evidence-ledger.md` | `EV-037` (streaming window/replacement evidence) |
| `docs/research/open-unknowns.md` | `UNK-012` test counts and streamed replacement note |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No changes to `Cargo.toml`, `Cargo.lock`, `tools/layers.json`, `bol-world`, `bol-mesh`, `bol-assets`, or `bol-render/src`.

## 3. Public API changed/added

```rust
// bol-client::streaming (new module)
pub const DEFAULT_STREAM_RADIUS: i32 = 1;

pub struct ChunkPos { pub x: i32, pub z: i32 }
impl ChunkPos {
    pub fn from_world_position(position: Vec3) -> Self;
    pub fn origin(self) -> [f32; 3];
}

pub struct StreamUpdate {
    pub center: ChunkPos,
    pub generation: u64,
    pub loaded: usize,
    pub added: usize,
    pub removed: usize,
    pub mesh_bucket_count: usize,
}

pub struct ChunkStreamer { /* private */ }
impl ChunkStreamer {
    pub fn new(horizontal_radius: i32) -> Self;
    pub fn horizontal_radius(&self) -> i32;
    pub fn center(&self) -> Option<ChunkPos>;
    pub fn generation(&self) -> u64;
    pub fn scene(&self) -> &[PlacedSubChunk];
    pub fn update<F>(&mut self, position: Vec3, load: F) -> Option<StreamUpdate>
    where F: FnMut(ChunkPos) -> Option<PalettedStorage>;
}
```

No breaking changes to existing public APIs. The streamer depends only on crates `bol-client` already declared (`bol_mesh`, `bol_render`, `bol_world`, `glam`).

## 4. How to run

```bash
cargo test -p bol-client --lib                                   # 29 tests
DISPLAY=:0.0 cargo test -p bol-client                            # 29 lib + 3 integration
DISPLAY=:0.0 cargo test -p bol-render --test frustum_culling    # real-window streaming replacement + culling
DISPLAY=:0.0 cargo test -p bol-render --all-targets              # 50/50
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5            # hardware GL client smoke
DISPLAY=:0.0 cargo test --workspace
```

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-render: 41 lib + 9 integration = 50 (frustum_culling extended)
  bol-client: 29 lib + 3 integration = 32
  bol-assets: 29 lib
  bol-mesh: 11 lib
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 cargo run -p bol-client -- --frames 5 (timeout 90)               -> exit 0
  radeonsi hardware GL, atlas=(64, 64), meshes=27, frame 1 drew 18/27 (9 culled)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- Extended `frustum_culling` test executes on hardware GL `radeonsi` (backend `Gl`) via `DISPLAY=:0.0`; full workspace run also executed the spawned `bol-client --frames 3` real-window smoke and every other windowed integration binary in its own process.
- The streamed replacement assertion checks GPU pixels, not just counters: after replacing the uploaded scene, the previous green chunk produces `0` green pixels, the shifted red chunk renders `> 20` red pixels, and the center ray hits the red chunk.
- `bol-client` startup log on hardware GL is byte-for-byte behavior-compatible with the previous demo grid: `meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)` and `frame 1 frustum culling: drew 18 of 27 mesh bucket(s) (9 culled)`.

## 7. Remaining limitations

- **Single layer:** streaming is horizontal only (`y = 0`, one subchunk tall); no vertical chunk sections, world height, or LOD.
- **Synchronous full-window rebuild:** a center-chunk change reloads and re-meshes every cell in the `(2r+1)^2` window on the main thread; unchanged chunks within an overlapping window are not reused from a cache, and there is no async/background loading or dirty-chunk tracking. Same-center frames are fully skipped.
- **Demo loader:** the client loader is still `|_| Some(demo_scene::build_demo_storage())`; no `bol-world::WorldStore` (LevelDB) or network chunk source is wired into streaming yet, and no persistence/unloaded-chunk storage.
- **Radius fixed at `1`:** `DEFAULT_STREAM_RADIUS` is not exposed as a CLI flag yet; `ChunkStreamer::new` supports other radii.
- **Unmerged parallel waves:** this branch starts from `main@4d8d2a6`; earlier delivered PRs (manifest, Data3D, gameplay packets, capture flags, tint, cutout mipmaps) remain unmerged and are not depended on here. `docs/research/evidence-ledger.md` uses `EV-037` to avoid collisions with `EV-035`/`EV-036` on those branches; reconcile evidence/task IDs if those branch docs land later.
- **Other known rendering gaps unchanged:** no linear/anisotropic filtering, translucent sorting per subchunk bucket only (not per triangle), fixed `4x4` atlas/12 catalog entries, no HUD/UI pass, no entity/block models.

## 8. Known risks / constraints

- **Coordinate floor division is a contract:** `ChunkPos::from_world_position` must keep using `f32::floor` (not `as i32` truncation) so negative coordinates map to the correct negative chunk; one unit test pins negative values.
- **Loaded-neighbor-only meshing:** `ChunkStreamer::update` must only look up neighbors inside the newly loaded window; reusing the previous scene's chunks as meshers would cull boundary faces against invisible chunks. The loaded-neighbor test pins both culling when both chunks are present and face restoration when the neighbor leaves the window.
- **`upload_subchunk_meshes_placed` replaces the whole placed set** (existing renderer behavior); calling it with the streamer's scene on every shift is intentional. Do not switch to an append-style API without adding explicit per-mesh removal.
- **Same-center fast path must not call `load`:** it is relied on to avoid per-frame work while walking inside one chunk; the unit test asserts `loader_calls == 0`.
- **No `unsafe`, no new dependencies, branch-only work, `CARGO_BUILD_JOBS=2`, one winit `EventLoop` per process.** Stage only this task's files; check `git status`/`gh pr list` before pushing because concurrent agents may push to `main`.
- Windowed tests execute on hardware GL `radeonsi` (`DISPLAY=:0.0`); Vulkan not exercised.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-026`): Per-triangle back-to-front translucent sorting within a subchunk mesh (`bol-render`, with a real-window proof).**

- **Why next:** `IMPL-018` sorts translucent draw buckets farthest-first per subchunk AABB center, which still mis-orders overlapping translucent faces inside one subchunk mesh. This is the main remaining in-renderer correctness gap on the docs' limitation list and is independent of the unmerged pack/tint branches.
- **Approach sketch:**
  - Keep `MaterialPass::ALL` draw order and `Renderer::translucent_draw_order()` (bucket order) unchanged as the outer ordering; add an inner triangle ordering for each translucent placed mesh.
  - Extract a pure, unit-testable sort helper (e.g. `sort_translucent_indices(vertices, indices, view_pos) -> Vec<u32>`) that groups each quad's 6 indices and orders quads back-to-front by squared distance from the camera to the quad center/centroid (deterministic tie-break by original quad index), preserving each quad's existing diagonal/flip winding so back-face culling stays intact.
  - In `Renderer`, upload/maintain the sorted index buffer for translucent meshes per frame (or per-mesh dynamic index buffer written before draw when camera moves); do not disturb opaque/cutout static buffers or their batch path. Update `upload_subchunk_mesh*`/`upload_chunk_meshes` so translucent indices are still validated and stored on CPU for re-sorting.
  - Add unit tests for the pure helper (two overlapping quads order flips with camera side, deterministic ties, non-multiple-of-6 index validation behavior) and a real-window `tests/translucent_sort.rs` extension with two overlapping translucent quads **in the same subchunk** whose per-bucket distance is identical: verify the pixel composite flips correctly when the camera moves around them, proving per-triangle ordering (existing bucket test uses two separate buckets and must keep passing).
  - Keep `unsafe_code = "forbid"`, no new dependencies, and all existing gates (`fmt`, workspace clippy `-D warnings`, `DISPLAY=:0.0 cargo test --workspace`, `check_layers.py`, `check_public_tree.py`, hardware GL client smoke). Update task registry `IMPL-026` + `IMPL-006`/parity `SYS-08`, `EV-038`, `UNK-012` counts, `HANDOVER.md`, `PROGRESS.md`; push branch, open PR unmerged, run CI.
- **Do not:** reorder opaque/cutout passes, change alpha discard/blend/depth semantics, merge unmerged PR branches, or depend on APIs from PRs #36-#42 while they remain unmerged.

## 10. Git state

- Branch `feat/wave22-chunk-streaming` created from `main@4d8d2a6` (`main == origin/main` at branch start); uncommitted task work includes `crates/bol-client/src/{streaming.rs,lib.rs,app.rs}`, `crates/bol-render/tests/frustum_culling.rs`, the five docs files above, `HANDOVER.md`, and `PROGRESS.md`.
- Next steps: stage only these files, commit on `feat/wave22-chunk-streaming`, push, open PR against `main`, watch `gh pr checks <N> --watch --interval 15`; leave unmerged per user requirement. Do not touch `main` or other agents' branches.
