# HANDOVER — Wave 14: Resource-Pack PNG Atlas Loader (`IMPL-017`)

**Date:** 2026-12-29
**Branch / PR:** `arena/a4041360-bol-rust` (this PR)
**Scope:** adds a pure-Rust PNG decoder and pack terrain-atlas composition to `bol-assets` (only external dep: `flate2`, already in the graph), pack tile requests + docs in `bol-render::atlas`, and a `--pack-dir <DIR>` client flag in `bol-client`. No changes to `PackedChunkVertex`, `uv_corner` mapping, atlas slot contract (4x4, slot 0 = missing checkerboard), the frustum/placement systems, or any pipeline state.

## 1. What was implemented

- **PNG codec (`crates/bol-assets/src/png.rs`, pure Rust, no `unsafe`, never panics on malformed input):**
  - `decode_png(&[u8]) -> Result<PngImage>`: validates the 8-byte signature, every chunk's length bounds, and the CRC-32 of every chunk; requires `IHDR` first and unique, `PLTE`/`tRNS` before `IDAT`, consecutive `IDAT` chunks, final `IEND`; supports bit depth `8`, color types `0` (gray), `2` (RGB), `3` (indexed + optional `tRNS` alpha), `4` (gray+alpha), `6` (RGBA), non-interlaced, row filters `0..=4` (Sub/Up/Average/Paeth); inflates the concatenated `IDAT` with `flate2::read::ZlibDecoder` and verifies the exact decompressed size (`height * (1 + bpp * width)`) before unfiltering; converts to tightly packed row-major RGBA8.
  - Caps: `MAX_PNG_INPUT_BYTES = 16 MiB`, `MAX_PNG_DIMENSION = 2048`, internal 64 MiB decompressed cap. Errors are descriptive `AssetError::Png` / `AssetError::Io`.
  - `encode_rgba_png(width, height, rgba) -> Result<Vec<u8>>`: minimal color-type-6 PNG writer (filter 0, `flate2::write::ZlibEncoder` with explicit `finish()`) used by tests to synthesize packs — no proprietary assets are ever bundled.
  - 10 unit tests: round-trip, all supported color types, every filter type, CRC vectors (`"123456789" -> 0xCBF43926`), and rejections for bad signature/truncation/CRC mismatch/bit depth 16/interlace/oversize dimensions/invalid filter/palette-index-out-of-range/indexed-without-PLTE.
- **Pack atlas composition (`crates/bol-assets/src/atlas.rs`):**
  - `build_terrain_atlas_from_map(&BTreeMap<String, Vec<u8>>, &[TerrainTileRequest])` (in-memory) and `build_terrain_atlas_from_dir(&Path, &[TerrainTileRequest])` (disk) build the same `4x4` (`64x64`) RGBA8 atlas layout `bol-render` uses: reads `textures/terrain_texture.json` through the existing `TerrainTextureAtlasMap` parser, tries each block's alias candidates in order (first alias with a readable `16x16` PNG wins; per-alias variant path lists respected), decodes the PNG, and blits it into the block's tile slot.
  - Per-tile fallback: missing alias, missing file, wrong-size PNG, or decode error degrades to `generate_fallback_tile(block_id)` with the reason recorded in `PackTerrainAtlas.warnings` and `TileSource::Fallback`; unused slots and slot `0` stay the missing-texture checkerboard (`TileSource::Missing`). Structural failures abort: missing/invalid `terrain_texture.json` (`AssetError::Io`/`Json`), unreadable pack dir, duplicate/reserved/out-of-range tile slots (`InvalidManifest`).
  - **Path safety:** relative paths from the JSON are re-validated with `normalize_relative_asset_path` (rejects `..`/absolute) AND canonicalized file paths must stay inside the canonicalized pack root — a symlink escaping the pack directory is a hard `AssetError::UnsafePath`, not a silent skip.
  - `PackTerrainAtlas { width, height, rgba, tiles, warnings }` + `tiles_from_pack()` / `fallback_tiles()` provenance; `TerrainTileRequest::new(block_id, tile_index, aliases)`.
  - 7 unit tests incl. temp-dir build and symlink-escape rejection (real `std::os::unix::fs::symlink` to a file outside the root).
- **Pack tile requests (`crates/bol-render/src/atlas.rs`):**
  - `terrain_tile_requests() -> Vec<TerrainTileRequest>` pairs every `FALLBACK_TILE_BLOCKS` entry (slot indices unchanged) with documented clean-room alias candidates: `planks_oak`/`planks_pale_oak` (Bedrock-style plank aliases), `grass_block_carried` -> `grass_block_top` -> `grass_block_side` (untinted preference), `leaves_oak` -> `leaves`; wrong guesses degrade to fallback tiles, never errors. Unit test pins request/block/slot agreement with the catalog.
- **Client (`crates/bol-client/src/{app.rs}`, `tests/run_smoke.rs`):**
  - `AppConfig.pack_dir: Option<PathBuf>` + `--pack-dir <DIR>` parsing (missing/empty value rejected; `USAGE` updated; `AppConfig` no longer `Copy`). Two new parse tests.
  - `resumed()`: with the flag, builds the atlas via `bol_assets::atlas::build_terrain_atlas_from_dir(dir, &bol_render::atlas::terrain_tile_requests())`, uploads it with `Renderer::upload_terrain_atlas(64, 64, ...)`, prints per-tile fallback warnings to stderr and a `pack atlas from <dir>: tiles-from-pack=N fallback=M` line. Structural pack failures abort the run as the new `ClientError::Assets(AssetError)`; without the flag nothing changes (clean-room fallback atlas).
  - New smoke test: `bol-client --pack-dir /nonexistent...` fails with `pack assets failed` on stderr (windowed envs).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/Cargo.toml` | `flate2 = { version = "1.2", default-features = false, features = ["rust_backend"] }` (same as `bol-protocol`) |
| `crates/bol-assets/src/png.rs` | New PNG decoder + encoder + 10 tests |
| `crates/bol-assets/src/atlas.rs` | New pack atlas builder + provenance + 7 tests |
| `crates/bol-assets/src/lib.rs` | `pub mod atlas/png`, exports, `AssetError::{Png, Io}` variants |
| `crates/bol-render/src/atlas.rs` | `TERRAIN_TEXTURE_ALIASES` + `terrain_tile_requests()` + catalog test |
| `crates/bol-render/tests/pack_atlas.rs` | New per-process real-window test (pack tile color renders; fallback re-upload changes it) |
| `crates/bol-client/Cargo.toml` | `bol-assets` path dependency |
| `crates/bol-client/src/app.rs` | `pack_dir` config + parsing + `ClientError::Assets` + pack upload path + log; `Copy` dropped from `AppConfig` |
| `crates/bol-client/tests/run_smoke.rs` | `--pack-dir` rejection smoke test |
| `Cargo.lock` | `bol-assets` gains `flate2`; `bol-client` gains `bol-assets` (no version changes) |
| `docs/project/task-registry.md` | `IMPL-017` row; `IMPL-006` remaining refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-09` pack PNG loader status + test counts |
| `docs/research/evidence-ledger.md` | `EV-029` verified PNG/pack/path-safety facts |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Status/next-task sync |

## 3. Public API changed/added

```rust
bol_assets::png::{
    PngImage { width: u32, height: u32, rgba: Vec<u8> },
    decode_png(bytes: &[u8]) -> Result<PngImage>,
    encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>>,
    MAX_PNG_INPUT_BYTES: usize = 16 MiB, MAX_PNG_DIMENSION: u32 = 2048,
}
bol_assets::atlas::{
    TerrainTileRequest::{block_id, tile_index, aliases}, TerrainTileRequest::new(&str, u16, &[&str]),
    TileSource::{Missing, Fallback { reason }, Pack { path }},
    PackTerrainAtlas { width, height, rgba, tiles, warnings },
    PackTerrainAtlas::tiles_from_pack(&self) -> usize, PackTerrainAtlas::fallback_tiles(&self) -> usize,
    build_terrain_atlas_from_map(&BTreeMap<String, Vec<u8>>, &[TerrainTileRequest]) -> Result<PackTerrainAtlas>,
    build_terrain_atlas_from_dir(&Path, &[TerrainTileRequest]) -> Result<PackTerrainAtlas>,
    PACK_ATLAS_TILES_PER_ROW / PACK_ATLAS_SIZE / PACK_ATLAS_TILE_COUNT,
}
bol_assets::AssetError::{Png(String), Io(String)}   // new variants (existing ones unchanged)
bol_render::atlas::terrain_tile_requests() -> Vec<TerrainTileRequest>
bol_client::app::{
    AppConfig { pack_dir: Option<PathBuf>, .. },     // AppConfig is no longer Copy
    ClientError::Assets(bol_assets::AssetError),     // new variant
}
```

No existing public signature changed except `AppConfig` losing `Copy` (fields/`Clone`/`PartialEq`/`Default` unchanged).

## 4. How to run

```bash
cargo run -p bol-client                          # interactive, clean-room fallback atlas
cargo run -p bol-client -- --pack-dir /path/to/pack    # terrain tiles from a resource pack
cargo test -p bol-assets                         # PNG codec + pack atlas suites (22 tests)
cargo test -p bol-render --test pack_atlas       # real-window pack tile render (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI)
  bol-assets: 22 passed (5 pre-existing + 10 png codec + 7 pack atlas)
  bol-render lib: 37 passed (was 36; terrain_tile_requests catalog test)
  bol-render integration: 7 per-process binaries (pack_atlas, frustum_culling,
    material_passes, renderer_atlas, renderer_api, window_one_frame, window_smoke)
    -> 44 total for bol-render
  bol-client: 27 passed (24 unit incl. 2 new --pack-dir parse tests + 3 integration
    incl. the spawned --frames 3 smoke and the --pack-dir rejection test)
python3 tools/check_layers.py                                                  -> OK (15 crates verified;
  external `flate2` is not a workspace edge, `bol-assets` stays layer 0)
python3 tools/check_public_tree.py                                             -> OK
```

Dev-sandbox gates are `check_layers.py`/`check_public_tree.py` + a rustc parse pass on every touched file (crates.io is unreachable there); fmt/clippy/workspace tests execute on the PR's GitHub CI runners and on GPU hosts for the windowed tests.

## 6. Runtime verification details (real GPU/window, not mocked)

- New `crates/bol-render/tests/pack_atlas.rs` (real window, one `EventLoop` per process, `with_any_thread` in test code only):
  - Builds the pack atlas from an in-memory map (`terrain_texture.json` aliasing `minecraft:stone` -> `textures/blocks/pack_stone.png`, a solid `[0,128,255]` PNG from `encode_rgba_png`); asserts `tiles_from_pack() == 1`, `fallback_tiles() == 9`, no warnings, 64x64 dimensions.
  - Uploads the pack atlas, places a stone-tiled quad, captures the frame: the center pixel is the pack color.
  - Re-uploads `fallback_atlas_rgba()`: the same quad visibly changes away from the pack color (proves the pack path replaced the atlas and the baseline stays intact).
- `DISPLAY=:0.0 cargo run -p bol-client -- --frames 3` unchanged without the flag; `--pack-dir /nonexistent/...` aborts with `pack assets failed: asset I/O error: pack directory ... is unreadable` and exit 1 (no frames rendered).
- Decoder correctness is pinned by CRC known-vectors and hand-built PNGs exercising each color type and filter, so a regression shows as a test failure rather than a silent mis-decode.

## 7. Remaining limitations

- **`16x16` tiles only:** pack tiles that are not exactly `16x16` fall back to the clean-room tile (Bedrock HD packs / `64x64` tiles are future scope; the shader's `ATLAS_TILE_SIZE = 16u` contract is unchanged).
- **Atlas stays `4x4`:** only the 10 catalog block slots resolve; other aliases in `terrain_texture.json` are ignored. Slot 15 remains the missing tile.
- **No flipbook/animated textures, no mipmaps, no texture filtering changes:** nearest sampling + texel-center quantization unchanged (`flipbook_textures.json` is parsed by `bol-assets` but unused).
- **Non-indexed `tRNS` transparency ignored** (gray/RGB `tRNS` forms): those tiles come through fully opaque.
- **No world streaming, no translucent sorting, no neighbor-aware cross-subchunk meshing** (unchanged from `IMPL-016`).
- **Client still fly-camera only** (no collision/gameplay), no UI/audio/controllers.

## 8. Known risks / constraints

- `AppConfig` is no longer `Copy` (holds `PathBuf`); code copying a config by value must clone instead. `Clone`/`PartialEq`/`Eq`/`Default` remain derived.
- The pack alias table (`TERRAIN_TEXTURE_ALIASES`) is a documented clean-room guess; Bedrock's real aliases may differ (`planks_oak` vs `oak_planks`, etc.). Wrong guesses are safe (per-tile fallback + warning), never render failures.
- `build_terrain_atlas_from_dir` canonicalizes the pack root up front; pack roots on network mounts or behind FUSE may be slow but are not treated specially.
- One `EventLoop` per process (`EV-022`) still governs windowed tests — keep new ones in their own integration binaries with `with_any_thread(true)` in test code only.
- `EV-024`/`EV-025`/`EV-027`/`EV-028` remain applicable (offscreen capture target, `uv_corner` Gray-code mapping, material-pass states, frustum conventions).
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`; windowed integration tests take ~0.7–4 s each when built.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-018`): Translucent back-to-front sorting + neighbor-aware multi-subchunk meshing in the client demo.**

- **Why next:** rendering now has material passes, world placement, frustum culling, and pack textures; the two largest remaining visual-fidelity gaps are (a) translucent geometry blending in upload order instead of view depth and (b) the demo grid meshing all nine subchunks independently, so shared faces between adjacent chunks are both drawn (overdraw + z-fighting-free but wasteful) and edge AO/faces lack neighbor context.
- **Where:** `crates/bol-mesh/src/mesher.rs` (neighbor-aware meshing across `PalettedStorage`s — extend `SubChunkNeighbors` so a client-side composited world can supply adjacent-subchunk face data), `crates/bol-render/src/renderer.rs` (per-frame translucent bucket sort by view-space depth — stable sort of `PlacedMesh` indices by camera distance descending; keep `MaterialPass::ALL` order), `crates/bol-client/src/demo_scene.rs` + `app.rs` (composite the `3x1x3` grid into one `bol-world` region or share neighbor storages), plus docs/tests.
- **Concrete scope:**
  1. Sort the translucent bucket back-to-front per frame using each mesh's `origin` and the current camera position (centroid of `[origin, origin+16]`); stable, allocation-light (sort indices, not meshes); assert draw order changes with camera position in a unit test; real-window test that a far translucent quad blends over a near one regardless of upload order (mirror `material_passes.rs` scenario with two placed translucent chunks).
  2. Extend `bol-mesh` meshing so a placed scene can be meshed with true neighbors: either accept a `&dyn` per-face neighbor lookup or a `WorldView` of adjacent storages; regenerate the demo world so shared chunk-boundary faces are culled and AO matches; keep `mesh_subchunk`'s existing single-chunk behavior and tests intact.
  3. Update `run_smoke.rs` expectations only if mesh counts change (document why in the PR).
  4. Docs: registry `IMPL-018` + `IMPL-006` refresh; parity `SYS-08`/`SYS-10` as applicable; evidence `EV-030`; `UNK-012`; `PROGRESS.md`; `HANDOVER.md` next task (candidates: `64x64`/HD tile support with shader `ATLAS_TILE_SIZE` generalization, mipmapped atlas with per-tile padding, or the `bol-world` Data3D/level.dat integration if not landed by then).
- **Do not:** change blend states or `MaterialPass::ALL` order (sorting happens *within* the translucent bucket only), bundle proprietary assets, use `unsafe`/async, or add workspace deps without `tools/layers.json` + `docs/architecture/workspace.md`.

## 10. Git state

- Branch `arena/a4041360-bol-rust` (session branch; contains an explicit merge of origin/main at `e616dd0` aligning the superseded duplicate IMPL-016 work, then IMPL-017 commits). PR open for this wave; merge with `gh pr merge <number> --merge` after checks pass.
- History: PR #24 (Wave 13 frustum culling, concurrent) -> this PR (IMPL-017). Earlier waves: #22 (Wave 12 material passes), #19 (Wave 11 client loop), #18 (Wave 10 atlas), #15/#17 (Waves 8c/9).
- Session note: this session's earlier PR #26 (an independent IMPL-016 attempt racing PR #24) was closed without merge; its commit `f6a4fcb` remains reachable as a parent of the alignment merge but contributes no diff against main.
