# HANDOVER — Wave 23: Per-Quad Back-to-Front Translucent Sorting (`IMPL-026`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave23-translucent-triangle-sort` (from `main@4d8d2a6`; PR #44, unmerged; CI green)
**Scope:** `bol-render` now sorts translucent geometry not only across subchunk buckets (`IMPL-018`) but also **within each translucent subchunk mesh**: each quad's six indices are ordered farthest-first by squared camera distance to its world-space centroid, with a deterministic original-quad tie-break, and uploaded to a per-mesh dynamic `Uint32` index buffer before draw. Opaque and cutout static buffers, `MaterialPass::ALL` draw order, alpha blend/discard/depth semantics, and `Renderer::translucent_draw_order()` bucket semantics are unchanged. Malformed translucent index lists are rejected at upload with a typed error while preserving the previously uploaded scene. No new dependencies and no `unsafe`.

## 1. What was implemented

- **Pure translucent sorter (`crates/bol-render/src/translucent.rs`, new public module):**
  - `pub const QUAD_INDEX_COUNT: usize = 6`.
  - `pub enum TranslucentSortError { IndexCountNotMultipleOfSix { count: usize }, IndexOutOfBounds { index: u32, vertex_count: usize } }` implementing `Display` + `std::error::Error`.
  - `validate_translucent_indices(vertex_count, indices)` rejects index lists whose length is not a multiple of `6` and any index `>= vertex_count` (including non-empty indices with zero vertices).
  - `sort_translucent_indices(vertices, indices, origin, view_position) -> Result<Vec<u32>, TranslucentSortError>`:
    - validates first, then splits the index list into six-index quad groups;
    - computes each quad's local centroid as the mean of its **unique** referenced vertex positions, then adds the subchunk `origin` to get world coordinates;
    - sorts quads farthest-first by squared distance from `view_position` using `f32::total_cmp`, tie-breaking on ascending original quad index (deterministic for equal distances / coincident centroids);
    - copies each quad's six indices **verbatim** and in order, preserving the mesher's AO diagonal flip and triangle winding so back-face culling stays intact.
  - 4 unit tests: camera-side order flip for two overlapping quads, deterministic ties (equal distance + coincident centroids), non-multiple-of-six / out-of-bounds / empty-vertices validation, and error messages.
- **Translucent GPU storage (`crates/bol-render/src/mesh_upload.rs`):**
  - New `TranslucentGpuMesh` stores static vertex buffer, `INDEX | COPY_DST` `Uint32` index buffer, `index_count`, and CPU copies of `vertices` + `indices` for per-frame sorting.
  - New `upload_translucent_mesh_buffer(device, label, buffer) -> Result<Option<TranslucentGpuMesh>, TranslucentSortError>`: returns `Ok(None)` only when `buffer.indices` is empty (nothing to draw); otherwise validates six-index quads / in-bounds vertices before creating any GPU buffer. Existing `upload_mesh_buffer` for opaque/cutout is untouched.
- **Renderer integration (`crates/bol-render/src/renderer.rs`):**
  - `PlacedGeometry::{Static(GpuMesh), Translucent(TranslucentGpuMesh)}` replaces the bare `GpuMesh` inside each `PlacedMesh`.
  - New `RendererError::InvalidTranslucentMesh(TranslucentSortError)`.
  - `upload_subchunk_mesh`, `upload_subchunk_mesh_at`, `upload_subchunk_meshes`, and `upload_subchunk_meshes_placed` now return `Result<usize, RendererError>`; they validate **all** translucent buckets before clearing/mutating renderer state, so an invalid upload leaves the previous scene bound and renderable. `upload_chunk_meshes` remains the opaque-only compatibility API with unchanged signature.
  - `render_impl` still computes the outer translucent bucket order (subchunk AABB center distance, deterministic upload-index tie-break) and `translucent_draw_order()` still reports bucket indices; for each visible translucent bucket it calls `sort_translucent_indices` with the camera position and bucket `origin`, then writes the sorted indices into that mesh's dynamic index buffer via `Queue::write_buffer` before command submission. Only visible translucent buckets are sorted/written; opaque/cutout buffers are never rewritten.
- **Client error handling (`crates/bol-client/src/app.rs`):**
  - Startup scene upload now matches on `Result` and reports failure through `ClientError::Renderer` (window exits cleanly) instead of ignoring the result.
- **Tests:**
  - `crates/bol-render/tests/translucent_sort.rs`: existing separate-bucket scenarios (`translucent_draw_order()` flips `[1,0]` <-> `[0,1]`, culled blue omitted) remain; added **Scenarios 3-4** with two overlapping half-alpha quads (green x 0..8, red x 4..12) concatenated into **one** subchunk bucket at origin `[-8, 0, 0]`. Because the bucket is the same, only inner per-quad ordering can flip the composite: from camera `(-6, 8, 24)` the overlap pixel is green-dominant; from `(6, 8, 24)` with no re-upload it is red-dominant (`translucent_draw_order() == [0]` in both).
  - `crates/bol-render/tests/material_passes.rs`: asserts a 5-index translucent bucket returns `InvalidTranslucentMesh(IndexCountNotMultipleOfSix { count: 5 })` and an out-of-bounds index returns `InvalidTranslucentMesh(IndexOutOfBounds { index: 4, vertex_count: 4 })`, and that the previously uploaded opaque scene stays bound (`mesh_count == 1`) and renders red.
  - All in-tree upload callers updated to handle `Result` (`material_passes`, `translucent_sort`, `frustum_culling`, `atlas_mipmaps`, `pack_atlas`, `bol-client::app`).
- **Test counts:** `bol-render` **54** (45 lib unit + 9 per-process integration; lib 41 -> 45), `bol-client` **28** (25 unit + 3 integration, unchanged), `bol-assets` 29, `bol-mesh` 11, full workspace green.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/translucent.rs` | New public module: `QUAD_INDEX_COUNT`, `TranslucentSortError`, validation, centroid quad sorter, 4 unit tests |
| `crates/bol-render/src/mesh_upload.rs` | `TranslucentGpuMesh`, `upload_translucent_mesh_buffer` (validation before allocation, CPU copies, `COPY_DST` index buffer) |
| `crates/bol-render/src/renderer.rs` | `PlacedGeometry`, `RendererError::InvalidTranslucentMesh`, validated fallible upload APIs, per-frame sorted index writes for visible translucent buckets |
| `crates/bol-render/src/lib.rs` | Exports `pub mod translucent` |
| `crates/bol-render/tests/translucent_sort.rs` | Same-subchunk-bucket two-quad camera-side pixel-flip scenarios + helper builders + updated docs |
| `crates/bol-render/tests/material_passes.rs` | Malformed translucent upload rejection + previous-scene-preservation assertions, upload Result handling |
| `crates/bol-render/tests/atlas_mipmaps.rs` | Upload Result handling |
| `crates/bol-render/tests/pack_atlas.rs` | Upload Result handling |
| `crates/bol-render/tests/frustum_culling.rs` | Upload Result handling |
| `crates/bol-client/src/app.rs` | Propagates placed-scene upload errors to `ClientError::Renderer` |
| `docs/project/task-registry.md` | New `IMPL-026` row (`READY_FOR_REVIEW`); `IMPL-006` remaining summary refreshed |
| `docs/compatibility/parity-matrix.md` | `SYS-08` counts (`bol-render` 54) + translucent sorting description/limitations |
| `docs/research/evidence-ledger.md` | `EV-039` (same-subchunk per-quad sort + dynamic index buffer + rejection evidence; avoids open-branch `EV-035`..`EV-038` collisions) |
| `docs/research/open-unknowns.md` | `UNK-012` test counts and same-subchunk flip / rejection notes |
| `HANDOVER.md`, `PROGRESS.md` | This handover + running progress log |

No changes to `Cargo.toml`/`Cargo.lock`, `tools/layers.json`, `bol-mesh`, `bol-assets`, `bol-world`, or shader/pipeline files.

## 3. Public API changed/added

```rust
// bol-render::translucent (new module)
pub const QUAD_INDEX_COUNT: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslucentSortError {
    IndexCountNotMultipleOfSix { count: usize },
    IndexOutOfBounds { index: u32, vertex_count: usize },
}

pub fn sort_translucent_indices(
    vertices: &[PackedChunkVertex],
    indices: &[u32],
    origin: [f32; 3],
    view_position: Vec3,
) -> Result<Vec<u32>, TranslucentSortError>;

// bol-render::mesh_upload
pub struct TranslucentGpuMesh {
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer, // INDEX | COPY_DST
    pub index_count: u32,
    pub vertices: Vec<PackedChunkVertex>,
    pub indices: Vec<u32>,
}
pub fn upload_translucent_mesh_buffer(
    device: &wgpu::Device,
    label: &str,
    buffer: &MeshBuffer,
) -> Result<Option<TranslucentGpuMesh>, TranslucentSortError>;

// bol-render::renderer
impl RendererError {
    InvalidTranslucentMesh(TranslucentSortError),
}
impl Renderer {
    pub fn upload_subchunk_mesh(&mut self, mesh: &SubChunkMesh)
        -> Result<usize, RendererError>;
    pub fn upload_subchunk_mesh_at(&mut self, origin: [f32; 3], mesh: &SubChunkMesh)
        -> Result<usize, RendererError>;
    pub fn upload_subchunk_meshes(&mut self, meshes: &[SubChunkMesh])
        -> Result<usize, RendererError>;
    pub fn upload_subchunk_meshes_placed(&mut self, entries: &[PlacedSubChunk])
        -> Result<usize, RendererError>;
}
```

Breaking (in-tree only): the four subchunk upload methods previously returned `usize` and now return `Result<usize, RendererError>`; callers must handle invalid translucent geometry. `upload_chunk_meshes` is unchanged.

## 4. How to run

```bash
cargo test -p bol-render --lib                                     # 45 tests incl. 4 sort helper tests
DISPLAY=:0.0 cargo test -p bol-render --test translucent_sort      # separate-bucket + same-bucket pixel flip proof
DISPLAY=:0.0 cargo test -p bol-render --test material_passes       # material passes + malformed translucent rejection
DISPLAY=:0.0 cargo test -p bol-render --all-targets                # 54/54
DISPLAY=:0.0 cargo test --workspace
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5              # hardware GL client smoke
python3 tools/check_layers.py
python3 tools/check_public_tree.py
```

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-render: 45 lib + 9 integration = 54
  bol-client: 25 lib + 3 integration = 28
  bol-assets: 29 lib
  bol-mesh: 11 lib
  bol-world: 5 lib; all other workspace crates green, 0 failures
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5      -> exit 0
  adapter: Mesa radeonsi GL (backend Gl); atlas=(64, 64); meshes=27
  (9 placed subchunks: opaque=9 cutout=9 translucent=9); frame 1 drew 18/27 (9 culled)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- `tests/translucent_sort.rs` runs on hardware GL `radeonsi` via `DISPLAY=:0.0` and asserts real captured pixels:
  - Scenarios 1-2: separate buckets green/red overlap -> `translucent_draw_order()` flips `[1,0]` to `[0,1]`, pixels flip green-dominant (~`[64,128,0]`) to red-dominant (~`[128,64,0]`); third off-screen blue bucket is culled and omitted from draw order.
  - Scenarios 3-4: both overlapping quads in one `SubChunkMesh.translucent` bucket (`origin = [-8,0,0]`); bucket order is trivially `[0]` for both frames, yet the overlap pixel flips green-dominant -> red-dominant after moving camera from `(-6,8,24)` to `(6,8,24)` with no re-upload. This proves the sorted dynamic index buffer reaches the GPU in draw order.
- `tests/material_passes.rs` runs on hardware GL and checks malformed translucent uploads return the typed error twice (count and bounds) while `mesh_count()` stays `1` and a captured center pixel is still opaque red from the previously bound scene.
- `bol-client --frames 5` exercises real mesher output (`mesh_subchunk` translucent water quads) through the validated upload path and per-frame dynamic index writes on hardware GL without wgpu validation errors.

## 7. Remaining limitations

- **Quad grouping contract:** the sorter assumes translucent geometry is emitted as six-index quads (the `bol-mesh::mesher` invariant, including AO diagonal flips). Non-quad/arbitrary triangle translucent geometry is rejected with `IndexCountNotMultipleOfSix` rather than mis-sorted. Triangle-level sorting for arbitrary meshes is not implemented.
- **Centroid approximation:** ordering is by squared distance to each quad's world-space centroid, which is the specified approximation; intersecting, non-coplanar, or very large quads can still produce imperfect ordering. Exact per-pixel/slab sorting is out of scope.
- **Per-frame CPU/GPU work:** every visible translucent bucket recomputes world centroids, sorts on CPU (allocating vectors), and rewrites its whole index buffer each frame even if the camera did not move; no dirty/cached-order fast path yet.
- **Branch scope:** this branch starts from `main@4d8d2a6`; earlier delivered but unmerged PRs (`IMPL-023` manifest validation, `IMPL-024` cutout mipmaps, `IMPL-025` horizontal chunk streaming, Data3D/tint/capture/gameplay fixes) are not included or depended on here. The client demo remains the fixed `3x1x3` placed grid on this branch.
- **Other known rendering gaps unchanged:** no linear/trilinear/anisotropic filtering, fixed `4x4` atlas / 12 catalog entries, no HUD/UI pass, no entity/block models, no biome tint on this branch.
- **Platform:** verified only on hardware GL `radeonsi`; Vulkan not exercised on this host.

## 8. Known risks / constraints

- **Six-index quad invariant:** `bol-mesh::mesher` emits two triangles (six indices) per face. If a future mesher emits non-quad primitives or merges/splits triangles, update `bol-render::translucent` and its validation together; do not silently skip trailing indices.
- **World-space centroid needs `origin`:** `sort_translucent_indices` must be called with the placed subchunk's `origin`; sorting local positions gives wrong order for world-placed buckets. Both unit and real-window tests cover non-zero origins.
- **Validation before mutation:** `upload_subchunk_*` must keep validating every translucent bucket before `clear_meshes()` so a rejected upload preserves the previous scene (covered in `material_passes`). Do not move validation after state clearing.
- **Dynamic buffer usage:** translucent index buffers must retain `BufferUsages::INDEX | BufferUsages::COPY_DST`; `Queue::write_buffer` must occur before `queue.submit` (currently inside the scene pass build, which is valid because submission happens after encoder finish). Opaque/cutout index buffers stay `INDEX`-only/static.
- **Determinism:** keep the total_cmp distance sort and original-quad-index tie-break; compromises here cause flickering or order-dependent renders across frames/drivers.
- **Evidence ID collisions:** `EV-039` was used to avoid colliding with `EV-035`..`EV-038` already present on unmerged PR branches; reconcile doc IDs when those branches are reviewed/landed.
- **Process constraints:** no `unsafe`, no new dependencies, one winit `EventLoop` per process for windowed integration binaries, `CARGO_BUILD_JOBS=2`, `DISPLAY=:0.0` hardware GL. Stage only task files; do not touch `main` or merge PRs.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-027`): `bol-world` Data3D codec + full chunk-column assembly + `ChunkRecordStore` bridge, with corrected signed subchunk Y keying.**

- **Why next:** The next world/rendering pipeline dependency still missing on `main` is loading a real chunk column from storage and assembling subchunks for meshing. Existing unmerged work is close but not mergeable as-is: PR #37 branch `feat/pr25-world-data3d-leveldat` fixed the Data3D wire format against pinned PMMP 5.44.3, while `feat/wave12b-world-data3d-chunk-assembly-v4` has the chunk column assembly + `ChunkRecordStore` bridge but keys subchunk records by slot `0..24` instead of signed world section Y (`-4..=19`). Port/complete this as a clean system on a fresh branch from `main`, without merging or depending on unmerged PR branches.
- **Required functionality / acceptance criteria:**
  - `bol-world::data3d`: decode/encode matches pinned PMMP 5.44.3 (`header = getByte() >> 1`, sentinel `127` accepting raw `0xFE`/`0xFF`, reject leading inherit, write `bpb << 1`, `bpb == 0` writes `0x00` with no palette length, 24 sections for chunk version >= 40); golden byte vectors and malformed-input tests.
  - `bol-world::chunk` column assembly: parse chunk record version/VERSION tag, heightmap + Data3D biome payload split, subchunk prefixes keyed by **signed world section Y `-4..=19`** (not slot index `0..24`), persisted palette/storage decode for 3D biomes/subchunks, round-trip encode, error reporting for truncated/corrupt/missing sections, and deterministic empty-column behavior.
  - `bol-world::storage` bridge (`ChunkRecordStore` / WorldStore integration): read/write/delete chunk records through the existing sans-I/O `WorldStore<F: Files>` key codec (`encode_chunk_key` with signed subchunk Y), flush/close persistence test, re-export from `bol-world::lib`.
  - Tests: decode/encode golden bytes incl. negative section Y (`0xFC` etc), boundary sections `-4`/`19`, full column assembly with mixed paletted/empty sections and 3D biome data, corrupt-data rejection, real on-disk `MemFiles`/`StdFiles` round-trip, plus a real `bol-mesh` meshing smoke from an assembled storage column (opaque faces) if integration with existing layers allows without new dependencies.
  - Full gates: `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`; `python3 tools/check_layers.py`; `python3 tools/check_public_tree.py`; hardware GL `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5` smoke. Sync `IMPL-005`/`IMPL-027` task registry, parity `SYS-05`/`SYS-06`, evidence ledger next free ID, open-unknowns `UNK-005`/`UNK-006`, `UNK-012`, `HANDOVER.md`, `PROGRESS.md`.
- **Do not:** merge or depend on unmerged PR branches (#36-#43), modify `main` directly, change Data3D to slot-indexed Y, use `unsafe`, or add dependencies.

## 10. Git state

- Branch `feat/wave23-translucent-triangle-sort` created from `main@4d8d2a6` (`main == origin/main` at branch start); implementation commit `c3d12bb` pushed, PR #44 opened against `main` (unmerged), CI green (`build` + both `check` jobs). Docs PR-number update is a follow-up commit on the same branch.
- Do not touch `main` or other agents' branches; check `git status`/`gh pr list` before pushing, watch CI, and leave the PR unmerged per project workflow.
