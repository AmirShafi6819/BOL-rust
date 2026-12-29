# HANDOVER — Wave 18: Tile-Safe Atlas Mipmaps + Explicit Shader LOD (`IMPL-021`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave18-atlas-mipmaps` (from `main@725c8d1`; PR TBD)
**Scope:** `bol-render` now generates a tile-safe five-level mipmap pyramid for every terrain atlas, uploads all levels with nearest filtering, exposes the mip count, and selects mip LOD explicitly in the WGSL fragment shader from continuous face-UV derivatives. All other crates and public pack/archive behavior are untouched. No dependency changes.

## 1. What was implemented

- **Tile-safe mip chain generator (`crates/bol-render/src/atlas.rs`):**
  - Added `TILE_MIP_LEVELS: u32 = TILE_SIZE.trailing_zeros() + 1` (`= 5` for `16x16` tiles: `16x16 -> 8x8 -> 4x4 -> 2x2 -> 1x1` texels per tile).
  - Added `AtlasMipError::{ZeroSized, NotTileAligned { width, height }, SizeMismatch { got, expected }}` (Display + Error) and `generate_tile_mip_chain(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<(u32, u32, Vec<u8>)>, AtlasMipError>`.
  - Validates non-zero dimensions, multiples of `TILE_SIZE = 16`, and exact `width * height * 4` buffer length. Level `0` is `(width, height, rgba.to_vec())`; every next level halves both dimensions and computes each texel from the **same tile** of the previous level as the rounded 2x2 box average `(a + b + c + d + 2) / 4` per RGBA channel in `u32` (so averaging never crosses tile boundaries and cannot overflow/wrap). Works for any multiple-of-16 dimensions: `64x64 -> 32x32 -> 16x16 -> 8x8 -> 4x4` (4x4 grid) and `32x64 -> 16x32 -> 8x16 -> 4x8 -> 2x4` (2x4 grid).
  - 3 new unit tests: dimensions/count/level lengths for `64x64` and `32x64`; exact per-tile averaging incl. `+2` rounding (`[7,8,9,10]`, `[254,0,0,1]`) and adjacent pure red tile 1 / pure blue tile 4 staying pure at every mip with tile 0 never picking up neighbor color; zero/unaligned/wrong-length rejection.
- **Mipmapped GPU uploader (`crates/bol-render/src/texture.rs`):**
  - `GpuTexture` gained `pub mip_level_count: u32` (`1` for `upload_rgba8`, `create_color_target`, `create_depth_texture`).
  - `TextureUploadError` gained `EmptyMipChain`, `MipLevelMismatch { level, expected_width, expected_height, width, height }`, and `TooManyMipLevels { levels, max }`, with Display messages.
  - New private `validate_mip_chain(levels)` checks non-empty, base level length, per-level halving dimensions (`(prev / 2).max(1)`), max mip count `32 - max(w,h).leading_zeros()`, and every level's buffer length.
  - New `pub fn upload_rgba8_mipmapped(device, queue, label, levels: &[(u32, u32, Vec<u8>)]) -> Result<GpuTexture, TextureUploadError>`: validates the chain, creates one `Rgba8Unorm` `TEXTURE_BINDING | COPY_DST` texture with `mip_level_count = levels.len()`, writes each level at `mip_level = k` with tight `bytes_per_row = width*4` / `rows_per_image = height`, and builds a nearest sampler (`mag_filter`, `min_filter`, `mipmap_filter` all `Nearest`, `ClampToEdge`). Existing single-level `upload_rgba8` is unchanged.
  - 2 new unit tests: chain shape/length/count validation (incl. a valid 3-level chain) and a GPU 5-level mipmapped round trip on the available adapter (skips with printed reason when no adapter).
- **Renderer integration (`crates/bol-render/src/renderer.rs`):**
  - New private `upload_terrain_atlas_texture(device, queue, label, width, height, rgba)` validates dimensions, generates the tile mip chain, maps `AtlasMipError::SizeMismatch` to `RendererError::Texture(TextureUploadError::SizeMismatch { got, expected })` and zero/unaligned errors to `RendererError::InvalidAtlasDimensions { width, height }`, then uploads via `upload_rgba8_mipmapped`.
  - Both the default fallback atlas in `Renderer::new` and `Renderer::upload_terrain_atlas` use this helper, so every terrain atlas has 5 mip levels. Existing validation (`InvalidAtlasDimensions`) and "previous atlas remains bound on error" behavior are preserved; scene target, blit sampler, and depth buffer remain single-level.
  - Added `Renderer::terrain_atlas_mip_levels(&self) -> u32` (returns `self.terrain_texture.mip_level_count`).
- **Explicit mip LOD in the chunk shader (`crates/bol-render/src/shader.rs`):**
  - `sample_terrain` could not rely on implicit derivatives because `atlas_uv` snaps via `floor(...)` to texel centers, making derivatives ~zero. It now computes `dx = dpdx(in.tile_uv) * 16.0`, `dy = dpdy(in.tile_uv) * 16.0`, `footprint = max(length(dx), length(dy))`, `selected = u32(ceil(log2(max(footprint, 1.0))))`, `level = min(selected, textureNumLevels(atlas_texture) - 1)`.
  - Recomputes the level's dimensions (`max(base_dims >> level, 1)`), tile edge (`max(ATLAS_TILE_SIZE >> level, 1)`), `cols`/`rows`, row-major tile selection (out-of-range `tile_index` still falls back to tile `0`), and texel-center snapping (`floor(clamp(tile_uv, 0, 0.999) * tile_edge)`) inside the level's tile grid, then samples with `textureSampleLevel(atlas_texture, atlas_sampler, atlas_uv, f32(level))`.
  - `fs_main` (opaque/translucent) and `fs_cutout` (discard if sampled alpha `< 0.5`) both use the shared helper; cutout alpha now comes from the sampled mip's averaged alpha. Shader module docs describe the tile-safe mip + explicit-LOD contract.
  - Magnified faces (`footprint <= 1` texel/pixel) select level 0 and stay crisp; minified distant faces sample pre-averaged tile mips with nearest filtering and no cross-tile bleed.
- **New real-window test (`crates/bol-render/tests/atlas_mipmaps.rs`, 9th integration binary):**
  - Single `EventLoop` (test-only `with_any_thread(true)`; skips with message when no `DISPLAY`/`WAYLAND_DISPLAY`).
  - Asserts fallback atlas in `Renderer::new` reports `terrain_atlas_mip_levels() == 5` and dimensions `(64, 64)`.
  - Uploads a `64x64` atlas whose tile `0` is a `16x16` 1-pixel black/white checkerboard through `upload_terrain_atlas`, asserts 5 mips, renders a near magnified quad (camera distance 16, ~46 px for 16 texels) and asserts the center 24x24 pixel region contains both near-black and near-white pixels (crisp level-0 texels).
  - Moves the camera to distance 244 (~3 px quad, >5 texels/pixel) and asserts the center pixel is opaque uniform mid-gray (`max - min <= 6`), neither near-black nor near-white, proving a coarser averaged mip was sampled rather than level-0 checker texels.
- **Tests:** `bol-render` lib `36 -> 41` (5 new unit tests); integration binaries `8 -> 9`; total `bol-render --all-targets` = `50/50`. The existing 8 integration binaries pass unchanged. `bol-client` 27, `bol-assets` 27, `bol-mesh` 8 unchanged.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-render/src/atlas.rs` | `TILE_MIP_LEVELS`, `AtlasMipError`, `generate_tile_mip_chain`, module docs, 3 unit tests |
| `crates/bol-render/src/texture.rs` | `GpuTexture.mip_level_count`, new `TextureUploadError` variants, `validate_mip_chain`, `upload_rgba8_mipmapped`, 2 unit tests |
| `crates/bol-render/src/renderer.rs` | `upload_terrain_atlas_texture` helper, mipmapped fallback + uploaded atlases, `terrain_atlas_mip_levels`, docs |
| `crates/bol-render/src/shader.rs` | `sample_terrain` explicit LOD + `textureSampleLevel`, mip contract docs |
| `crates/bol-render/tests/atlas_mipmaps.rs` | New real-window checkerboard minify/magnify test binary |
| `docs/project/task-registry.md` | `IMPL-021` row; `IMPL-006` remaining refresh; merged branch statuses for `IMPL-018`..`020` |
| `docs/compatibility/parity-matrix.md` | `SYS-08` counts/mip description/limitations; `SYS-09` mip/mipmaps wording |
| `docs/research/evidence-ledger.md` | `EV-033` |
| `docs/research/open-unknowns.md` | `UNK-012` verification counts (`bol-render` 50/50 after `IMPL-021`) |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No changes to `bol-assets`, `bol-client`, `bol-mesh`, `bol-world`, dependencies, `Cargo.lock`, `tools/layers.json`, or architecture docs.

## 3. Public API changed/added

```rust
// bol-render::atlas
pub const TILE_MIP_LEVELS: u32; // 5
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtlasMipError {
    ZeroSized,
    NotTileAligned { width: u32, height: u32 },
    SizeMismatch { got: usize, expected: usize },
}
impl Display for AtlasMipError; impl std::error::Error for AtlasMipError;
pub fn generate_tile_mip_chain(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<(u32, u32, Vec<u8>)>, AtlasMipError>;

// bol-render::texture
pub struct GpuTexture {
    // existing fields ...
    pub mip_level_count: u32, // new
}
pub enum TextureUploadError {
    // existing SizeMismatch { got, expected }, ZeroSized ...
    EmptyMipChain,
    MipLevelMismatch {
        level: u32,
        expected_width: u32,
        expected_height: u32,
        width: u32,
        height: u32,
    },
    TooManyMipLevels { levels: usize, max: u32 },
}
pub fn upload_rgba8_mipmapped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    levels: &[(u32, u32, Vec<u8>)],
) -> Result<GpuTexture, TextureUploadError>;

// bol-render::renderer
impl Renderer {
    pub fn terrain_atlas_mip_levels(&self) -> u32;
    // upload_terrain_atlas signature unchanged; now uploads 5 tile-safe mips
}
```

Additive changes only: `GpuTexture` gained a public field (struct literals outside the crate would need updating; only constructed inside `texture.rs` in-tree), `TextureUploadError` gained variants (non-exhaustive matching outside the crate would need updating; no in-tree exhaustive matches outside `texture.rs`), `AtlasMipError` is new.

## 4. How to run

```bash
cargo test -p bol-render --lib                                    # 41 unit tests (3 atlas mip + 2 texture)
DISPLAY=:0.0 cargo test -p bol-render --test atlas_mipmaps        # new real-window minify/magnify test
DISPLAY=:0.0 cargo test -p bol-render --all-targets               # 50/50 (41 lib + 9 integration)
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5             # hardware GL client smoke
DISPLAY=:0.0 cargo test --workspace
```

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-render: 41 lib + 9 integration = 50 (was 36 lib + 8 = 44)
  bol-client: 24 lib + 3 integration = 27
  bol-assets: 27 lib
  bol-mesh: 8 lib
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                         -> exit 0
  radeonsi hardware GL, atlas=(64, 64), meshes=27, frame 1 drew 18/27 (9 culled)
```

Note: after the initial full run, two clippy `identity_op` lints in `texture.rs` test literals (`1 * 2 * 4`, `1 * 1 * 4`) were fixed to `8`/`4`; the full fmt/clippy/workspace-test/guard/hardware-smoke gate set was re-run clean after the fix.

## 6. Runtime verification details (real GPU/window, not mocked)

- `atlas_mipmaps` on hardware GL `radeonsi`: fallback atlas reports 5 mip levels; uploaded checkerboard atlas reports 5 mip levels; near quad renders both crisp black and crisp white level-0 texels; far quad (~244 units away, ~3 px wide, >5 base texels per pixel) center pixel is uniform mid-gray, which is only possible from the pre-averaged mip chain (nearest sampler at level 0 would be pure black or white).
- Existing real-window tests (`material_passes`, `pack_atlas`, `renderer_atlas`, `translucent_sort`, `frustum_culling`, `renderer_api`, `window_one_frame`, `window_smoke`) and client smokes all pass unchanged after the shader LOD rewrite.
- `bol-client --frames 5` on hardware GL still renders `3x1x3` demo grid (27 buckets, 18 drawn / 9 culled) with the mipmapped fallback atlas.

## 7. Remaining limitations

- **Filtering:** nearest mag/min/mipmap filtering only; no linear/trilinear/anisotropic filtering and no LOD bias control. Mip levels are always `5` (`TILE_MIP_LEVELS`), ending at `1x1` texel per tile, even for larger atlas grids (e.g. 8x8 tiles would stop at an 8x8 base-texel grid, not 1x1 per tile).
- **Cutout alpha:** `fs_cutout` discards below `0.5` using the sampled mip's box-averaged alpha; at distance, leaf edges can soften/erode compared with level-0 alpha.
- **Shader derivative assumption:** explicit LOD uses `dpdx`/`dpdy` of interpolated `tile_uv` in uniform control flow inside `sample_terrain`; derivatives across triangle/face seams use neighbor helper invocations as usual. If a future pipeline renders the atlas with a non-nearest sampler or adds mip bias, revisit the explicit LOD path.
- **Atlas layout/pack scope unchanged:** fixed 4x4 atlas / 10 block aliases, one tile per block, no per-face mapping, no `manifest.json` pack validation, no animated flipbooks, no world streaming/dynamic chunk loading, translucent sorting still per subchunk bucket.
- Verified only on hardware GL `radeonsi` on this host; Vulkan not exercised.

## 8. Known risks / constraints

- `generate_tile_mip_chain` must stay strictly per-tile; averaging across tile boundaries would bleed adjacent colors at lower mips (unit test checks pure red/blue adjacent tiles stay pure).
- `validate_mip_chain`/`upload_rgba8_mipmapped` accept general halving chains with `(prev/2).max(1)` dims; the terrain atlas generator always produces 5 levels for multiples of 16. Do not let `upload_terrain_atlas` regress to single-level uploads: both fallback and uploaded atlases must remain mipmapped.
- Keep `upload_rgba8` single-level semantics untouched for scene/color/depth and any other callers.
- Shader explicit LOD relies on `textureNumLevels(atlas_texture)` and level shifting `base_dims >> level`; if a future atlas upload has fewer than 5 levels or non-power-of-two tile dimensions, the tile-grid math (`level_dims / tile_edge`) assumes level dims and tile edge both halve together (true for the current generator). Keep them in lockstep or update both.
- The shader snaps UV at the selected level (`floor(clamp(tile_uv, 0, 0.999) * tile_edge)`), so at coarse mips each tile is represented by its averaged texels; out-of-range layer fallback still uses tile `0`.
- Keep `CARGO_BUILD_JOBS=2` (4 cores / ~4.8 GiB RAM host). Real-window tests spawn actual windows; each integration binary uses one `EventLoop` per process.
- Re-run fmt/clippy/full workspace after any test-literal cleanup; stage only this task's files; check `git status`/`git log`/`gh pr list` before pushing/merging because concurrent agents may push to `main`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-022`): Per-face block texture layers for `grass_block` (top/side/bottom) + pack aliases + face-aware mesher texture selection (`bol-assets` + `bol-render` + `bol-mesh` + `bol-client`).**

- **Why next:** every block currently uses one atlas tile on all six faces (the atlas even has unused slots `11..=15`), and `terrain_texture.json` `grass_side` textures are ignored; `grass_block` renders its green top tile on the sides and bottom too. Per-face layers are the first concrete slice of Bedrock block texturing/models and use the existing 4x4 atlas layout.
- **Atlas slot / fallback side (`bol-render::atlas`, `bol-assets::fallback`):**
  - Add `pub const TILE_GRASS_SIDE: u16 = 11;` (slot 11 is currently unused) and map a pseudo-entry `"minecraft:grass_block_side"` -> slot `11` in `FALLBACK_TILE_BLOCKS` and `bol_assets::generate_fallback_tile` (clean-room procedural side tile: dirt base `0x86,0x60,0x43` with a green top band, subtle grain/edge like the other fallback tiles; no proprietary art). Keep existing slots `1..=10` and `TILE_GRASS_BLOCK = 4` (top) / `TILE_DIRT = 3` (bottom) unchanged. `FALLBACK_TILE_BLOCKS` becomes 11 entries and slot 11 is filled at startup.
  - Check existing tests that assert tile counts / catalog sizes (`atlas.rs` tests, `pack_atlas.rs` fallback counts/log strings) and update assertions/docs accordingly.
- **Pack aliases (`bol-assets::pack_atlas`):**
  - Add a catalog entry `("minecraft:grass_block_side", TILE_GRASS_SIDE, &["grass_side", "grass_block_side"])` to `PACK_ATLAS_BLOCK_ALIASES` (now 11 catalog entries). `PackAtlas` continues to report pack/fallback entries per catalog id; fallback counts for an empty/no-pack stack go from 10 to 11 (update `bol-client` `run_smoke.rs` expected `"0 tile(s) from pack, 10 fallback tile(s)"` -> 11 where applicable, and app docs/log wording if needed).
  - Keep layered `PackStack` resolution semantics (top layer JSON, PNGs resolved through stack priority), traversal/symlink hard errors, and per-entry fallback reasons.
- **Face-aware mesher (`bol-mesh::mesher`):**
  - Extend `BlockRenderInfo` so texture layer depends on `Face`. Suggested clean design: replace/augment `pub texture_layer: u16` with `pub face_texture_layers: [u16; 6]` indexed by `Face as usize` (`Down=0, Up=1, North=2, South=3, West=4, East=5`), plus a helper `pub fn texture_layer_for_face(&self, face: Face) -> u16`; update `BlockRenderInfo::AIR` and every in-tree struct literal (mesher tests, `bol-client::demo_scene` tests/helpers). Keep `BlockRenderInfo` construction straightforward for uniform blocks (all six entries same, can provide `BlockRenderInfo::uniform(...)` helper if useful).
  - In `mesh_subchunk`, emit `info.texture_layer_for_face(face)` for each face's vertices, and make the same-material translucent face-culling comparison use the face-resolved layer (e.g. `info.texture_layer_for_face(face)` vs neighbor's corresponding opposite face layer or keep a representative layer; document choice). Do not change opaque culling, AO, vertex packing, or material pass behavior.
  - Add/update unit tests: uniform block still uses one layer on all faces; a grass-like `BlockRenderInfo` emits top faces with tile 4, side faces with tile 11, bottom faces with tile 3 (inspect `PackedChunkVertex::texture_layer()` on the 6 quads); existing culling/AO/diagonal-flip tests pass.
- **Client demo (`bol-client::demo_scene`):**
  - `resolve_block` for `BLOCK_GRASS` returns `minecraft:grass_block` with per-face layers: `Up` -> `TILE_GRASS_BLOCK` (4), `Down` -> `TILE_DIRT` (3), `North/South/West/East` -> `TILE_GRASS_SIDE` (11); all other blocks keep uniform layers. Keep `tint_rgb: [255,255,255]`, `tinted: false` (biome grass tint is a later wave; fallback tiles are already colored).
  - Update `demo_scene` tests that expect a single `texture_layer` per block (e.g. layers set assertions) and add an assertion that the demo grass block produces per-face layers 4/3/11 as expected. Update crate docs if they claim one tile per block.
- **Tests / verification:**
  - `bol-assets`: new side alias/fallback tests (pack PNG for `grass_side` lands in slot 11 and reports in `pack_blocks`; missing `grass_side` falls back with a reason; layered stack override for side works); update counts (27 -> ~30).
  - `bol-render`: unit tests for `TILE_GRASS_SIDE` mapping and fallback atlas slot 11; optionally extend real-window `pack_atlas.rs` or add a small scenario verifying grass side vs top colors render on different faces (keep one `EventLoop` per binary).
  - `bol-mesh`: face-layer mesher test(s).
  - `bol-client`: demo test + `run_smoke` expected 11 fallback tile counts; ensure `--pack-file`/layered tests still pass.
  - Full gates: `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`; `python3 tools/check_layers.py`; `python3 tools/check_public_tree.py`; hardware GL `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5`.
  - Docs sync: `IMPL-022` task row + `IMPL-006` remaining; parity `SYS-08`/`SYS-09` (per-face mapping, counts); evidence next `EV-034`; `UNK-012` counts; new `HANDOVER.md`; `PROGRESS.md`.
- **Do not:** change atlas grid from 4x4, move/rename existing slots `1..=10`, change pack/archive formats or CLI priority, alter `bol-render` mip/LOD behavior or material passes/blend states, add dependencies, or include any proprietary textures. `TILE_GRASS_SIDE` must not collide with reserved slot 0 or existing block slots.

## 10. Git state

- Branch `feat/wave18-atlas-mipmaps` created from `main@725c8d1` (Wave 17 `IMPL-020` merged via PR #31; `main == origin/main` at branch start).
- Working tree contains the uncommitted `IMPL-021` code + `HANDOVER.md`/`PROGRESS.md`/docs edits: `crates/bol-render/src/{atlas.rs,renderer.rs,shader.rs,texture.rs}`, `crates/bol-render/tests/atlas_mipmaps.rs` (new), `docs/project/task-registry.md`, `docs/compatibility/parity-matrix.md`, `docs/research/evidence-ledger.md`, `docs/research/open-unknowns.md`, `PROGRESS.md`, `HANDOVER.md`.
- Next steps: re-run full gates after the clippy literal fix, stage only these files, commit on `feat/wave18-atlas-mipmaps`, push, open PR against `main`, watch `gh pr checks <N> --watch --interval 15`, merge with `gh pr merge <N> --merge --delete-branch`, sync `main` (`git checkout main && git pull --ff-only origin main`), verify `main == origin/main` before starting `IMPL-022` on a fresh branch. Watch for concurrent agent pushes/PRs before merging; never run destructive git commands.
