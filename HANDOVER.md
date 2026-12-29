# HANDOVER — Wave 15: Per-Frame Translucent Back-to-Front Sorting (`IMPL-018`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave15-translucent-sort` (code+docs commit; PR TBD)
**Scope:** `Renderer` now sorts the translucent material bucket farthest-first from the camera every frame and exposes the drawn order for tests/debugging; verified on a real window with overlapping half-alpha quads and a camera move that flips the blend order without re-uploading. No protocol/world/mesh/asset changes.

## 1. What was implemented

- **Per-frame translucent sort (`crates/bol-render/src/renderer.rs`):**
  - Before the scene render pass each frame, `render_impl` builds an index permutation of `self.meshes[Translucent]` sorted by squared distance from `self.camera.position` to each bucket's world-space subchunk AABB center `origin + [8.0, 8.0, 8.0]` (`subchunk_distance_sq`), **farthest first**, with the original upload index as a deterministic tie-break (`db.total_cmp(&da).then_with(|| a.cmp(&b))`). All rendered buckets are `16^3` subchunks, so the AABB center is the fixed offset `+8` on each axis.
  - The pass loop draws the translucent bucket in that sorted order while still view-frustum culling each bucket individually (`Frustum::intersects_aabb(Aabb3f::for_subchunk(origin))`); `Opaque` and `Cutout` keep upload order. Pipeline/blend/depth states are untouched (`ALPHA_BLENDING`, depth test `Less`, depth write disabled).
  - New `Renderer::translucent_draw_order(&self) -> &[usize]`: indices into the uploaded translucent bucket that actually drew in the most recent frame, farthest-first; culled translucent meshes are omitted. Cleared in `clear_meshes()` (mesh upload) and replaced after every rendered frame.
  - `drawn_mesh_count()` / `culled_mesh_count()` / `mesh_count()` / `mesh_count_for_pass()` semantics unchanged.
  - Updated `upload_subchunk_meshes` / `upload_subchunk_meshes_placed` doc comments to note per-frame translucent sorting.
- **New real-window integration test (`crates/bol-render/tests/translucent_sort.rs`):**
  - Own integration-test binary (one `EventLoop` per process; test-only `with_any_thread(true)`; skips if no display server).
  - Custom 64x64 RGBA atlas with half-alpha red/green/blue tiles (`alpha = 128`).
  - Uploads three translucent `PlacedSubChunk`s via `upload_subchunk_meshes_placed`:
    - index 0: origin `[-8, 0, 0]`, green, quad world x `-4..4`, AABB center `(0, 8, 8)`;
    - index 1: origin `[-4, 0, 0]`, red, quad world x `0..8`, AABB center `(4, 8, 8)`;
    - index 2: origin `[0, 0, 160]`, blue, always behind the cameras and culled.
    All quads face `+Z` (front-facing from both camera positions) and overlap on world x `0..4`.
  - Scenario 1 camera `(-6, 8, 24)` aiming at `(2, 8, 8)` (yaw `atan2(8,16)`): green center `d²=292` nearer than red `d²=356` → asserts `translucent_draw_order() == [1, 0]`, drawn=2, culled=1, center pixel green-dominant (`~[64,128,0]`, checks `G > R + 30`, `G > 90`, `R > 20`, `B < 40`).
  - Scenario 2 same uploaded meshes (no re-upload), camera moved to `(14, 8, 24)` aiming at the same target (yaw `atan2(-12,16)`): red `d²=356` nearer than green `d²=452` → asserts order flips to `[0, 1]`, drawn=2, culled=1, center pixel red-dominant (`~[128,64,0]`).
  - First test attempt moved the camera to the `-Z` side looking `+Z`; that failed with a black pixel because the quads use `Face::South` and the opaque/translucent pipelines back-face cull geometry viewed from behind. The final test keeps both cameras on the `+Z` side and moves laterally instead (no face-winding changes).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/renderer.rs` | `translucent_draw_order` field + accessor, `subchunk_distance_sq` helper, pre-sort translucent bucket each frame, draw loop indexes sorted order, docs |
| `crates/bol-render/tests/translucent_sort.rs` | New per-process real-window blend-order/order-flip test |
| `docs/project/task-registry.md` | `IMPL-018` row; `IMPL-006` remaining updated |
| `docs/compatibility/parity-matrix.md` | `SYS-08` counts + translucent sort description/limitation |
| `docs/research/evidence-ledger.md` | `EV-030` |
| `docs/research/open-unknowns.md` | `UNK-012` test counts (44/44; 8 integration) |
| `PROGRESS.md`, `HANDOVER.md` | Status/log + this handover |

## 3. Public API changed/added

```rust
bol_render::renderer::Renderer::translucent_draw_order(&self) -> &[usize]
```

No other public APIs changed; no new dependencies; `Cargo.lock` unchanged.

## 4. How to run

```bash
cargo test -p bol-render --test translucent_sort          # real-window sort test (needs display)
DISPLAY=:0.0 cargo test --workspace                       # all workspace tests
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5     # hardware GL client smoke
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS
  bol-render lib: 36 passed; integration: 8 binaries passed
    (frustum_culling, material_passes, pack_atlas, renderer_api,
     renderer_atlas, translucent_sort, window_one_frame, window_smoke); 44 total
  bol-client: 25 passed (22 unit + 3 integration)
  bol-assets: 15 passed (unchanged)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                          -> exit 0
  atlas=(64, 64) meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)
  frame 1 frustum culling: drew 18 of 27 mesh bucket(s) (9 culled)
  rendered 5 frame(s) ... with 27 mesh bucket(s) across 9 subchunk(s)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- Hardware GL `radeonsi` selected.
- Translucent sort test passed on the real window: order `[1, 0]` → `[0, 1]` with camera movement on the same uploaded meshes, blended center pixels green-dominant then red-dominant, third off-screen bucket omitted from `translucent_draw_order()` and counted as culled.
- Existing `material_passes`, `frustum_culling`, `pack_atlas`, and client smoke tests all still pass unchanged.

## 7. Remaining limitations

- **Granularity:** sorting is per subchunk bucket using the AABB center `origin + (8,8,8)`. Within a single translucent `MeshBuffer` triangles are not sorted, and intersecting/overlapping translucent terrain at different depths inside the same bucket still resolves in upload/index order. The assumption that every bucket is a full `16³` subchunk is documented; a bucket with geometry concentrated away from its center sorts by the AABB center anyway.
- **Ties / degenerate distances:** equal squared distances fall back to upload index order; `f32::total_cmp` keeps the order total even for non-finite values.
- Opaque/cutout draw order remains upload order (resolved by depth testing; no front-to-back sort for early-z).
- **Not changed in this wave:** translucent pipelines still use `ALPHA_BLENDING` with depth write disabled, no per-triangle/order-independent transparency, no mipmaps/anisotropic filtering, no cross-subchunk neighbor-aware meshing in the client demo, no world streaming/LOD, directory-only resource packs with fixed 4x4 atlas layout/alias table.
- Verified only on hardware GL `radeonsi` on this host; Vulkan path not exercised.

## 8. Known risks / constraints

- Do not remove the per-bucket culling check for translucent meshes: culled translucent meshes must still increment `culled_mesh_count` and be omitted from `translucent_draw_order()` while still consuming their sorted slot.
- Keep `translucent_order` computed before the render pass starts to avoid borrow conflicts and to guarantee the same order is used for drawing and for `translucent_draw_order`.
- Keep `translucent_draw_order` cleared in `clear_meshes()` so upload logs/introspection never report stale indices after a mesh replacement.
- Test code must not use `with_any_thread(true)` in production `bol-client` code; it is only allowed in the dedicated windowed test harness binaries.
- `bol-render` integration tests each live in their own binary because winit 0.30 allows one `EventLoop` per process; adding another windowed test requires a new test file.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-019`): Neighbor-aware `3x1x3` demo grid meshing in `bol-client` (`demo_scene.rs`).**

- **Why next:** `build_demo_scene()` currently meshes one isolated subchunk with `SubChunkNeighbors::default()` and clones the mesh into all 9 cells, so every shared border between adjacent demo subchunks emits hidden coincident opaque faces (all 16×16 columns are solid up to y=5). `bol-mesh::mesher::mesh_subchunk` already supports cross-subchunk neighbors (`SubChunkNeighbors { down/up/north(-Z)/south(+Z)/west(-X)/east(+X): Option<&PalettedStorage> }`) and the demo is a fixed grid of identical `PalettedStorage`s, so mesh-count/visual-correctness gains are deterministic and testable. This also directly reduces the remaining gap "no cross-subchunk neighbor-aware meshing in the client demo".
- **Where:** `crates/bol-client/src/demo_scene.rs` (+ its tests), any affected `bol-client` docs/logs, docs (`task-registry` `IMPL-019`, parity `SYS-08`/mesh row, evidence `EV-031`, `UNK-012` counts if test numbers change, `PROGRESS.md`, `HANDOVER.md`).
- **Concrete scope:**
  1. Keep `build_demo_mesh()` returning the isolated mesh (`SubChunkNeighbors::default()`) for API stability/tests. Add a grid storage builder (e.g. `build_demo_grid_storages() -> [[PalettedStorage; 3]; 3]` or `Vec` indexed `[iz][ix]`, all clones of `build_demo_storage()`).
  2. In `build_demo_scene()`, iterate the same `dx/dz` grid/origins (`x = -16, 0, 16`, `z = 0, 16, 32`, `y = 0`), and for each cell call `mesh_subchunk(&storages[iz][ix], neighbors, resolve_block)` where `neighbors` sets `north = storages[iz - 1][ix]` if `iz > 0`, `south = storages[iz + 1][ix]` if `iz < 2`, `west = storages[iz][ix - 1]` if `ix > 0`, `east = storages[iz][ix + 1]` if `ix < 2`, `up/down = None`. Note `north` is `-Z` and `south` is `+Z`; verify against `SubChunkNeighbors` docs/tests so the neighbor mapping matches the grid's world offsets.
  3. Test assertions (deterministic given current demo storage): isolated mesh quad counts minus neighbor-aware counts: center cell (4 horizontal neighbors) should cull 4 sides × 16 columns × 6 opaque Y layers (y=0..=5) = 384 quads, edge cells (3 neighbors) cull 288, corner cells (2 neighbors) cull 192; translucent (water pond at x/z 2..5) and cutout (leaves x/z 5..8) don't touch the grid border, so their bucket quad counts stay equal to the isolated mesh. Assert total scene quad count `== 9 * isolated.quad_count() - (4*192 + 4*288 + 1*384)`, assert all 9 entries still non-empty and origins unchanged, and keep `demo_mesh_is_deterministic` / add a scene determinism test. Optionally assert the center cell's world-origin opacity boundary faces are absent by checking reduced counts per pass (`opaque` only).
  4. Keep client output/`tests/run_smoke.rs` passing unchanged (`meshes=27`, `opaque=9 cutout=9 translucent=9`, culling 18/27). Optionally log total demo scene quad count in startup line only if smoke assertions are updated accordingly; prefer no log churn.
  5. Run full gates (fmt, workspace clippy `-D warnings`, `DISPLAY=:0.0 cargo test --workspace`, `check_layers`, `check_public_tree`, hardware GL `bol-client --frames 5` smoke), sync docs, commit/push/PR/merge.
- **Do not:** change `bol-mesh` mesher semantics or `SubChunkMesh`/`PlacedSubChunk` APIs, change the 9 grid origins/order, or add cross-chunk greedy meshing in this wave (only feed real neighbors to the existing mesher).

## 10. Git state

- Branch `feat/wave15-translucent-sort` from `main@ff0be40`; commit code+docs, push, open PR against `main`, watch checks, merge with `gh pr merge <N> --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting `IMPL-019`.
- Other agents may work concurrently: always check `git status`/`git log`, stage only your own files, never run destructive git commands.

---

# Wave 12b addendum — `bol-world` Data3D biomes + full chunk assembly (`IMPL-020`)

**Date:** 2026-12-30 (parallel wave touching only `bol-world` + docs; zero code overlap with merged waves 12–15 and open PRs #21/#23/#29 — but see the PR #25 note below)
**Branch:** `feat/wave12b-world-data3d-chunk-assembly`

## Why

IMPL-005's second half ("`Data3D` biome decoder not yet started") was the documented unfinished system, and `bol-world` was untouched by the in-flight rendering/protocol waves when this work started. It was chosen deliberately to avoid conflicts while completing a real subsystem.

## What was implemented

- **`crates/bol-world/src/data3d.rs`** — full `Data3D` (`0x2B`) codec: 512-byte heightmap + **24** paletted 3D biome sections. `BiomeSection` supports the verified on-disk form: header `bpb << 1`, `u32 LE` no-overflow YZX words (same packing as block storage), `i32 LE` palette count omitted iff `bpb == 0` (single entry still present, zero words), `127` sentinel (clone previous section; both `0xFE`/`0xFF` header encodings decode). Strict decode (truncation, bad bpb, palette bounds, sentinel misuse, trailing bytes, wrong section count all named errors); encode never emits the sentinel. `Data3D::biome(x, world_y, z)` maps the full `-64..=319` column. 16 unit tests including byte-exact hand-built records.
- **`crates/bol-world/src/chunk.rs`** — `ChunkColumn` (version 40/41 gated, `Data3D`, 24 optional SubChunk slots) with world-space `block`/`biome`/`heightmap` queries; `load_chunk`/`store_chunk` generic over a new `ChunkRecordStore` trait (map-backed in tests, `WorldStore` under `leveldb-storage`); legacy `0x76` version and pre-1.18 `Data2D` surfaced as named errors; `decode_digp_actors` for `i64 LE` actor id lists. 13 unit tests.
- **`storage.rs`** — `impl ChunkRecordStore for WorldStore<F>` + a real on-disk full-column roundtrip test (store, flush, close, reopen, reload equal).

## Evidence (`EV-032`, resolves `UNK-005`, half of `UNK-006`)

All format facts verified against pinned sources (same method as `VER-004`): `pmmp/PocketMine-MP@5.23.3` (`composer.json` pins `bedrock-data ~2.15.0+bedrock-1.21.50`) `LevelDB.php` for section counts/palette/sentinel/serialization; `pmmp/ext-chunkutils2` `PalettedBlockArray.h` for the YZX axis order and word packing (biomes go through the same `fromData` as blocks — no transposition); `PM@5.44.3` `ChunkVersion.php` for version byte `41`. Heightmap index order remains the one uninterpreted piece (PM discards it on read); noted in `UNK-005` residue.

## Verification

`cargo test -p bol-world` 29/29 (default) and 36/36 (`--features leveldb-storage`, including the on-disk LevelDB roundtrip); workspace `fmt --check`, `clippy --workspace --all-targets -D warnings`, `cargo test --workspace`, `check_layers.py` (15 crates), `check_public_tree.py` — all PASS, re-verified on top of `main@af750ee` after the ID renumber.

## ID history + concurrent-work notes

- This wave was drafted as `IMPL-018`/`EV-030` and renumbered twice as concurrent waves landed: wave 15 (translucent sort, PR #28, merged) took `IMPL-018`/`EV-030`; wave 16 (neighbor-aware meshing, PR #29, open) took `IMPL-019`/`EV-031`. Final IDs: `IMPL-020`/`EV-032`. Next free IDs for successors at the time of writing: `IMPL-021`, `EV-033` (after PR #29 and this PR merge).
- Open PR #25 (`feat/wave13-world-data3d-leveldat`, forked from pre-wave-13 main) independently implements a smaller `data3d.rs` (single `0xFF` inherit-header constant, up-to-32 sections, section-local biome query) plus a `level_dat.rs` this wave does not include. If both are kept, merge this PR first (current with main, superset Data3D, adds chunk column assembly) and rebase PR #25 to contribute its `level_dat.rs` + cross-format integration tests, dropping its `data3d.rs` in favor of this one.

## Next tasks this unblocks

- Render a real saved world: `load_chunk` + per-subchunk `bol-mesh` meshing + `upload_subchunk_meshes_placed` (world placement already landed in `IMPL-016`); remaining work is wiring `load_chunk` output into the client scene plus a `level.dat`-driven spawn position.
- `level.dat` parsing (8-byte header + LE NBT, `EV-009`) as its own small task — PR #25 already has a `level_dat.rs` to harvest; `UNK-006` remainder (header version 10 vs 3, tag `0x41` semantics) still needs a live save.
