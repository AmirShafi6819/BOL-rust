# HANDOVER — Wave 14: Bounded PNG Decoder + Resource-Pack Terrain Atlas (`IMPL-017`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave14-pack-atlas` (code commit `c4ceb4b` + this docs commit; PR #27)
**Scope:** adds a bounded pure-Rust PNG decoder and resource-pack atlas builder to `bol-assets`, wires an optional `--pack-dir` user pack into `bol-client`, and proves a pack PNG tile renders on a real window. No protocol/world/mesh changes, no proprietary assets.

## 1. What was implemented

- **Bounded pure-Rust PNG decoder (`crates/bol-assets/src/png.rs`):**
  - `decode_png(&[u8]) -> Result<PngImage>` with `PngImage { width, height, rgba }` and `pixel(x, y) -> Option<[u8; 4]>`.
  - Validates PNG signature, chunk lengths/overflow, CRC32 per chunk, IHDR first + 13 bytes, `compression/filter == 0`, non-interlaced, bit depth exactly `8`, color types 0 (gray), 2 (RGB), 3 (indexed), 4 (gray+alpha), 6 (RGBA). Requires `IEND` (empty) and no trailing bytes; unknown critical chunks are errors, unknown ancillary chunks ignored.
  - Supports concatenated `IDAT`, `flate2::read::ZlibDecoder` inflate (rust_backend), all five row filters (None/Sub/Up/Average/Paeth), `PLTE` + `tRNS` for palette, `tRNS` key transparency for gray and RGB; rejects palette-index OOB, bad filters, bad tRNS lengths/values, compressed-size mismatch, short/long scanline data.
  - Caps: `MAX_PNG_BYTES = 8 MiB` input, `MAX_PNG_DIMENSION = 2048` per axis; every malformed/unsupported input returns `AssetError::Png(String)` (no panics, no `unsafe`).
  - `bol-assets/Cargo.toml` adds `flate2 = { version = "1.2", default-features = false, features = ["rust_backend"] }` (already in `Cargo.lock` via `bol-protocol`; no new external download beyond workspace cache). `AssetError` adds `Png(String)` and `Io(String)`.
- **Pack terrain atlas builder (`crates/bol-assets/src/pack_atlas.rs`):**
  - `build_pack_atlas_from_dir(pack_dir: &Path) -> Result<PackAtlas>`:
    - Canonicalizes the pack root and requires it to be a directory; reads required `textures/terrain_texture.json` (bounded to `MAX_ASSET_JSON_BYTES`) and parses it with existing `TerrainTextureAtlasMap`. Missing/unreadable JSON or malformed JSON is a hard error (`Io`/`Json`).
    - `PACK_ATLAS_BLOCK_ALIASES` maps the 10 catalog blocks to atlas slots 1..=10 exactly matching `bol-render::atlas` (`stone`, `cobblestone`, `dirt`, `grass_block` ← `grass_top`/`grass_block_top`/`grass`, `oak_planks` ← `oak_planks`/`planks_oak`/`planks`, `pale_oak_planks`, `water` ← `water`/`water_still`, `sand`, `bedrock`, `oak_leaves` ← `oak_leaves`/`leaves_oak`). First found alias's first texture path is used; `.png` is appended when absent.
    - Every resolved PNG path is normalized, canonicalized, and must stay under the canonical pack root (`UnsafePath` on `..` escapes or symlink escapes); reads are bounded to `MAX_PNG_BYTES`. Missing files/missing aliases/malformed PNGs fall back per block to the clean-room `generate_fallback_tile(block_id)` and are recorded in `PackAtlas::fallbacks: Vec<PackAtlasFallback { block_id, reason }>`.
    - Decoded pack images are resampled nearest-neighbor to `16x16`: full image for square textures (HD packs downsample), top square frame (`width x width` rows) for animated vertical strips (e.g. `16x256` water). Atlas is `64x64` RGBA8 (`4x4` tiles); slot 0 and unused slots 11..=15 keep the clean-room missing checkerboard; slot 15 remains unused.
    - `PackAtlas` exposes `width`, `height`, `rgba`, `pack_blocks`, `fallbacks`, `pack_tile_count()`, `fallback_tile_count()`, `pixel(x, y)`, `tile_pixel(tile_index, tx, ty)`; constants `PACK_ATLAS_TILE_SIZE = 16`, `PACK_ATLAS_COLUMNS/ROWS = 4`, `PACK_ATLAS_WIDTH/HEIGHT = 64`.
- **Client `--pack-dir` integration (`crates/bol-client/src/{app,lib}.rs`, `Cargo.toml`, `tests/run_smoke.rs`):**
  - `AppConfig` gains `pub pack_dir: Option<PathBuf>` (`AppConfig` no longer `Copy`, still `Clone`); `--pack-dir DIR` parsed with errors for missing/empty value; `USAGE` updated. `ClientError::Assets(String)` renders as `asset pack error: ...`.
  - In `resumed`, if `pack_dir` is set: `build_pack_atlas_from_dir` → on error fail run with `ClientError::Assets`; on success `Renderer::upload_terrain_atlas(atlas.width, atlas.height, &atlas.rgba)`, log `bol-client: pack atlas from "<dir>": N tile(s) from pack, M fallback tile(s)` plus one `pack atlas fallback <block_id>: <reason>` line per fallback, then continue normal 3x1x3 placed demo scene upload. Default (no flag) keeps the clean-room fallback atlas and all prior logs.
  - `tests/run_smoke.rs` adds `client_pack_dir_option_loads_pack_and_reports_errors` (valid empty pack logs `0 tile(s) from pack, 10 fallback tile(s)` and renders 2 frames; malformed `terrain_texture.json` exits nonzero with `asset pack error:`) and `--pack-dir` missing-value usage assertion.
- **New real-window integration test (`crates/bol-render/tests/pack_atlas.rs`):** synthesizes a clean-room 16x16 RGBA PNG in test code (stored-deflate zlib + CRC32, no external deps/proprietary assets), writes a temp resource pack mapping `stone` → `textures/blocks/stone`, builds the atlas, uploads it via `upload_terrain_atlas`, renders a `TILE_STONE` quad (center pixel cyan pack color) and a `TILE_SAND` quad (center pixel clean-room sand fallback, not cyan). Temp pack removed on drop.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/Cargo.toml`, `Cargo.lock` | Add `flate2` (rust_backend) to `bol-assets`; `bol-assets` dep added to `bol-client` lock entry |
| `crates/bol-assets/src/png.rs` | New bounded PNG decoder + 6 unit tests (total `bol-assets` 15) |
| `crates/bol-assets/src/pack_atlas.rs` | New pack-atlas builder + containment/fallback logic + 4 unit tests |
| `crates/bol-assets/src/lib.rs` | Export `png`/`pack_atlas` modules, `PngImage`/`decode_png`/`PackAtlas`/`build_pack_atlas_from_dir`, `AssetError::{Png, Io}` |
| `crates/bol-client/Cargo.toml` | Add `bol-assets` dependency (already in allowed layers) |
| `crates/bol-client/src/app.rs` | `--pack-dir`, `AppConfig.pack_dir`, `ClientError::Assets`, atlas load/upload/logs, parse tests |
| `crates/bol-client/src/lib.rs` | Crate docs mention `--pack-dir` pack atlas |
| `crates/bol-client/tests/run_smoke.rs` | `--pack-dir` valid/malformed/usage smoke tests |
| `crates/bol-render/tests/pack_atlas.rs` | New per-process real-window pack atlas render test |
| `docs/project/task-registry.md`, `docs/compatibility/parity-matrix.md`, `docs/research/evidence-ledger.md`, `docs/research/open-unknowns.md`, `docs/architecture/workspace.md`, `PROGRESS.md`, `HANDOVER.md` | Status/evidence/architecture sync (`IMPL-017`, `EV-029`) |

## 3. Public API changed/added

```rust
bol_assets::{
    AssetError::{Png(String), Io(String)},
    MAX_PNG_BYTES: usize = 8 MiB,
    MAX_PNG_DIMENSION: u32 = 2048,
    PngImage { pub width: u32, pub height: u32, pub rgba: Vec<u8> },
    PngImage::pixel(&self, x: u32, y: u32) -> Option<[u8; 4]>,
    decode_png(&[u8]) -> bol_assets::Result<PngImage>,
    PACK_ATLAS_WIDTH: u32 = 64,
    PACK_ATLAS_HEIGHT: u32 = 64,
    PACK_ATLAS_BLOCK_ALIASES: [(&str, u16, &[&str]); 10],
    PackAtlasFallback { pub block_id: String, pub reason: String },
    PackAtlas {
        pub width: u32, pub height: u32, pub rgba: Vec<u8>,
        pub pack_blocks: Vec<String>, pub fallbacks: Vec<PackAtlasFallback>,
    },
    PackAtlas::{pack_tile_count, fallback_tile_count, pixel, tile_pixel},
    build_pack_atlas_from_dir(&std::path::Path) -> bol_assets::Result<PackAtlas>,
}
bol_client::app::AppConfig { pub pack_dir: Option<std::path::PathBuf>, .. } // no longer Copy
bol_client::app::ClientError::Assets(String)
```

No `bol-render`, `bol-mesh`, `bol-world`, or protocol APIs changed.

## 4. How to run

```bash
cargo run -p bol-client                                  # clean-room fallback atlas (default)
cargo run -p bol-client -- --pack-dir /path/to/respack   # user-supplied Bedrock resource pack terrain tiles
cargo run -p bol-client -- --pack-dir /path/to/respack --frames 5
cargo test -p bol-assets                                 # PNG decoder + pack atlas tests (15)
cargo test -p bol-render --test pack_atlas               # real-window pack PNG render test (needs display)
```

Expected pack startup line for a pack that textures `stone`: `bol-client: pack atlas from "...": N tile(s) from pack, M fallback tile(s)` followed by fallback reason lines.

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS
  bol-assets: 15 passed (was 5; 6 PNG tests + 4 pack atlas tests)
  bol-render lib: 36 passed; integration: 7 binaries passed
    (frustum_culling, material_passes, pack_atlas, renderer_api,
     renderer_atlas, window_one_frame, window_smoke); 43 total
  bol-client: 25 passed (22 unit + 3 integration incl. spawned --frames 3
    smoke and --pack-dir valid/malformed smoke)
python3 tools/check_layers.py                                                  -> OK (15 crates verified)
python3 tools/check_public_tree.py                                             -> OK
```

## 6. Runtime verification details (real GPU/window, not mocked)

- `crates/bol-render/tests/pack_atlas.rs` (hardware GL `radeonsi`): synthetic pack with `stone` cyan rendered center pixel cyan (`is_cyan`), `TILE_SAND` rendered `[241, 236, 210, 255]` (warm clean-room sand, not cyan); `terrain_atlas_dimensions() == (64, 64)`.
- `bol-client --pack-dir` smoke on real window: empty valid pack logs `pack atlas from ...: 0 tile(s) from pack, 10 fallback tile(s)` and renders frames; malformed JSON exits nonzero with `asset pack error: asset JSON error: ...`.
- PNG decoder tests exercise real zlib-compressed PNG bytes generated in-test (all filters, palette, tRNS, malformed CRC/chunks/dimensions), not mocks.

## 7. Remaining limitations

- **Fixed atlas layout and alias table:** only the 10 catalog blocks in the fixed 4x4 slot layout are loaded; no arbitrary terrain_texture alias map, no flipbooks/animated playback (only top frame), no per-face block mapping (`grass_side`/`grass_bottom` not separate; `grass_block` uses `grass_top` or fallback), no tint palettes (`tint_color` ignored). No mipmaps/anisotropic filtering (nearest sampler).
- **Directory-only pack loading:** no `.mcpack`/zip archive extraction, no pack manifest validation/priority stack integration (`PackStack`/`PackManifest` still unused by client), no multi-pack layering; single canonical directory with a required `textures/terrain_texture.json`.
- **PNG subset:** non-interlaced 8-bit only; 16-bit, 1/2/4-bit, and Adam7 interlaced PNGs are rejected per tile (fallback tile used, reason recorded).
- **Fallback behavior:** per-block PNG decode/file errors fall back and only log reasons (not fatal); missing/malformed `terrain_texture.json` or root escape is fatal. `build_pack_atlas_from_dir` reads synchronously on the main thread at startup.
- **Translucent meshes are still not depth-sorted** (draw in upload order within the translucent bucket), and the `3x1x3` demo grid still meshes each subchunk with `SubChunkNeighbors::default()` (no cross-subchunk face culling).
- **No world streaming, LOD, or gameplay/collision:** unchanged from Waves 12–13; verified only on hardware GL `radeonsi` on this host.

## 8. Known risks / constraints

- `decode_png` must stay allocation-bounded and panic-free on malformed input: keep `MAX_PNG_BYTES`/`MAX_PNG_DIMENSION` checks before allocations, use checked arithmetic, and never index slices without bounds validation.
- `build_pack_atlas_from_dir` must always canonicalize + `starts_with(root)` every path derived from pack JSON (including symlink targets) before opening it; keep path escapes as hard `UnsafePath` errors rather than fallbacks.
- `PACK_ATLAS_BLOCK_ALIASES` slot indices are duplicated knowledge of `bol-render::atlas` (`TILE_STONE = 1` ... `TILE_OAK_LEAVES = 10`) because `bol-assets` (layer 0) must not depend on `bol-render` (layer 4). If a tile constant changes in `bol-render::atlas`, update `PACK_ATLAS_BLOCK_ALIASES` and its tests together.
- `bol-assets` now depends on external `flate2` (pure-Rust `rust_backend`, no C); do not switch to default `zlib` C backend (breaks layer portability/clean-room build assumptions).
- `bol-client` production code remains main-thread-only (`with_any_thread` only in test harnesses in per-process windowed test binaries). Keep `CARGO_BUILD_JOBS=2`; `pack_atlas` window test adds ~0.5–1 s when built.
- Temp pack dirs in tests use `std::env::temp_dir()` with PID + atomic counter and RAII cleanup; keep tests parallel-safe.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-018`): Per-frame translucent back-to-front sorting in `Renderer` + real-window blend-order test.**

- **Why next:** parity/handover repeatedly flags translucent meshes drawing in upload order (visually wrong overlapping water/glass); the renderer already has camera position, per-pass buckets, placed origins, and `MaterialPass::Translucent` isolated, so sorting translucent draws by camera distance is the smallest next rendering-correctness win and directly exercises the 3D placement work (`IMPL-015`/`IMPL-016`).
- **Where:** `crates/bol-render/src/renderer.rs`, new per-process real-window integration test `crates/bol-render/tests/translucent_sort.rs`, docs (`docs/project/task-registry.md`, parity `SYS-08`, evidence ledger next `EV-030`, `UNK-012` counts, `PROGRESS.md`, `HANDOVER.md`).
- **Concrete scope:**
  1. In `Renderer`, before drawing the `MaterialPass::Translucent` bucket each frame (`render` / `render_and_capture` share the draw path), compute each translucent `PlacedMesh`'s camera distance: use squared distance from `self.camera.position` to the world AABB center `origin + [8.0, 8.0, 8.0]` (all bucket meshes are 16³ subchunks; document this assumption). Sort indices by distance descending (farthest first) with deterministic tie-break (stable sort on original upload index using `f32::total_cmp`). Skip culled meshes as today but keep deterministic order among drawn ones.
  2. Expose introspection for tests/debug: `pub fn translucent_draw_order(&self) -> &[usize]` returning translucent bucket indices in the most recent frame's draw order (reset on mesh upload); optionally add `drawn_translucent_count()` if useful. Existing opaque/cutout draw order and all counts (`drawn_mesh_count`/`culled_mesh_count`) must stay unchanged.
  3. New `crates/bol-render/tests/translucent_sort.rs` (own binary due one EventLoop/process; use `with_any_thread(true)` test-only, skip headless): custom 64x64 RGBA atlas with half-alpha tiles; two overlapping translucent quads, deliberately uploaded near-first then far-second (`upload_subchunk_meshes_placed` origins so near quad world z=12, far quad world z=4, camera (8,8,24) looking `-Z`). Assert correct back-to-front blend (far red drawn first, near green on top → green channel > red channel; with alpha 0.5 expect G≈128, R≈64 over black) and `translucent_draw_order() == [1, 0]`; then move camera to the opposite side (e.g. (8,8,-20), yaw π) and assert order flips to `[0, 1]` and red channel > green channel on the same upload (proves per-frame camera-relative sorting). Also assert `material_passes` existing pixel expectations still hold (update nothing if translating untouched code path).
  4. Tests for rendering behavior + docs: parity `SYS-08` mention per-frame back-to-front translucent sort limited to per-subchunk AABB centers (not per-triangle within a bucket/mesh); note limitation remains for intersecting translucent faces inside one mesh. Evidence `EV-030` for verified wgpu alpha-blend order dependence on real GL radeonsi. `UNK-012` new counts (`bol-render` lib unchanged 36, integration 8 binaries / 44 tests; `bol-client` unchanged 25). Run all gates, commit/push/PR/merge.
- **Do not:** change `BlendState::ALPHA_BLENDING` / depth-write-disabled translucent state, touch `material_passes.rs` expected opaque/cutout values, add new deps, or try to sort per-triangle inside a mesh in this wave.

## 10. Git state

- Branch `feat/wave14-pack-atlas`; PR #27 (`feat(bol-assets): bounded PNG decoder and resource-pack terrain atlas loader`) open against `main`; code commit `c4ceb4b`, docs commit on top (this handover). Verify with `gh pr view 27`, wait for checks, merge with `gh pr merge 27 --merge --delete-branch`, then `git checkout main && git pull --ff-only origin main` and confirm `main == origin/main` before starting the next wave.
- Other agents may work in the same repo concurrently: always check `git status`/`git log` before committing, stage only your own paths, and never run destructive git commands. If `main` advanced concurrently, rebase/merge as needed before opening/merging the PR.
