# HANDOVER — Wave 17: Layered `PackStack` + In-Memory `.mcpack`/Zip Resource Packs (`IMPL-020`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave17-pack-stack` (from `main@7d988b5`; PR TBD)
**Scope:** `bol-assets` now has a bounded pure-Rust in-memory ZIP/`.mcpack` reader and real priority-ordered `PackStack` resolution over directory and archive layers; the pack-atlas builder accepts a `PackStack`; `bol-client` accepts repeatable `--pack-dir` and new repeatable `--pack-file` flags (first flag = highest priority). No renderer/mesh/protocol changes.

## 1. What was implemented

- **Bounded in-memory archive reader (`crates/bol-assets/src/archive.rs`, new):**
  - `PackArchive::parse(&[u8]) -> Result<PackArchive>` and `PackArchive::from_file(&Path)`; entries keyed by normalized relative asset path (`BTreeMap<PathBuf, Vec<u8>>`); exposes `len`, `is_empty`, `contains`, `get`, `iter`.
  - Pure Rust (uses existing `flate2` raw `DeflateDecoder`; no new dependency). Parses EOCD (including comment scan), central directory records, validates local headers (method/name match, signature, bounds), supports only STORE (method 0) and raw DEFLATE (method 8). Verifies CRC32 and exact declared uncompressed size; bounded inflate stops one byte past declared size to prevent decompression bombs beyond declared size.
  - Caps: `MAX_ARCHIVE_BYTES = 64 MiB` (input file/slice), `MAX_ARCHIVE_ENTRIES = 512`, `MAX_ARCHIVE_UNCOMPRESSED_BYTES = 64 MiB` total decompressed. Rejects multi-disk, ZIP64 markers (`0xFFFF`/`0xFFFFFFFF` fields), encrypted entries (flags bits 0/6/13), unsupported compression methods, duplicate normalized entry names, malformed/truncated headers, CRC/size mismatches, and unsafe entry names (`..` traversal, absolute, backslash, colon, control bytes — via `normalize_relative_asset_path`). Directory entries are path-validated then skipped.
  - Never extracts to disk; malformed input returns `AssetError::Archive(String)` (new variant, Display `asset archive error: ...`) or `AssetError::UnsafePath`; no panics (truncation tested at every prefix of a valid archive).
- **Real layered resolver (`crates/bol-assets/src/pack_stack.rs`):**
  - `PackLayer` source is now one of metadata-only (`from_entries`, compatibility: `resolve` works, `read` returns `Ok(None)`), directory (`from_dir`: canonicalizes root, recursively indexes regular entries/symlinks up to `MAX_PACK_LAYER_FILES = 4096`, and re-checks canonical `starts_with(root)` + regular-file status on every read so symlink escapes return `UnsafePath`), or in-memory archive (`from_archive`, `from_archive_bytes`, `from_archive_file`).
  - `PackLayer::{contains, entry_count, read, read_bounded}`; `PackStack::{layers, len, is_empty, resolve, read, read_bounded}`. Index `0` is highest priority. `PackStack::read` returns bytes from the first layer that provides the path with real content (metadata-only layers are skipped for reads); directory/memory layers enforce a 64 MiB default per-file cap and `read_bounded` allows callers to impose tighter caps.
  - `normalize_relative_asset_path` unchanged in behavior.
- **Layer-aware atlas builder (`crates/bol-assets/src/pack_atlas.rs`):**
  - New `build_pack_atlas_from_stack(stack: &PackStack) -> Result<PackAtlas>`: reads `textures/terrain_texture.json` (bounded `MAX_ASSET_JSON_BYTES`) from the highest-priority layer providing it, parses the same `TerrainTextureAtlasMap`, then resolves each alias's PNG through `stack.read_bounded(..., MAX_PNG_BYTES)` so an override pack's texture wins over a base pack even when the JSON came from base. All existing behavior preserved: fixed `PACK_ATLAS_BLOCK_ALIASES` slots 1..=10, nearest resample / top frame of animated strip, per-block fallback reasons, slot 0/11..15 missing checkerboard, traversal/symlink escapes are hard `UnsafePath` errors, missing/bad JSON errors.
  - `build_pack_atlas_from_dir` remains public and delegates to `PackLayer::from_dir` + `build_pack_atlas_from_stack`, keeping all `IMPL-017` tests passing.
- **Client layered CLI (`crates/bol-client/src/app.rs`, `lib.rs`):**
  - New `PackSource::{Dir(PathBuf), Archive(PathBuf)}` with `path()`/`kind()`; `AppConfig.pack_dir: Option<PathBuf>` replaced by `AppConfig.pack_sources: Vec<PackSource>`.
  - Repeatable `--pack-dir DIR` and new repeatable `--pack-file FILE` (`.mcpack`/`.zip`) accepted in command-line order; **first pack flag has highest priority** (documented in `USAGE` and module docs). Missing/empty values rejected with usage errors.
  - `resumed` builds one `PackLayer` per source, logs `bol-client: pack layer N: dir|archive "<path>" (K file(s))`, builds a `PackStack`, calls `build_pack_atlas_from_stack`, uploads the atlas, logs `pack atlas from "<path>": N tile(s) from pack, M fallback tile(s)` for one source (unchanged format) or `pack atlas from K layer(s) (highest priority "<path>"): ...` for multiple, then per-block fallback lines. Any layer/archive/JSON error aborts via `ClientError::Assets` (`asset pack error: ...`). No pack flags keeps the clean-room fallback atlas.
- **Tests:**
  - `bol-assets` 15 → 27 unit tests (12 new): `archive.rs` 6 tests (STORE+DEFLATE parse incl. directory entry; traversal/absolute/duplicate rejection; all-prefix truncation + bad central signature + CRC corruption; encrypted/unsupported-method/ZIP64 markers; entry count cap, declared >64 MiB cap, deflate expanding past declared size; oversized archive slice). `pack_stack.rs` 5 tests total (existing `resolve` test kept; directory priority/caps; symlink escape on read; archive layer priority over directory + malformed archive rejection; missing/not-dir errors). `pack_atlas.rs` 7 tests total (new layered override texture + override JSON priority; archive layer atlas build).
  - `crates/bol-render/tests/pack_atlas.rs` (existing real-window test binary) extended inside its single test: builds a layered `PackStack` of an override directory (magenta stone PNG, no JSON) over the base pack (cyan stone + `terrain_texture.json`), uploads the layered atlas, renders a stone quad, and asserts magenta renders on screen — proving priority resolution reaches the GPU.
  - `crates/bol-client/tests/run_smoke.rs` extended: repeatable `--pack-dir` top+lower layer run asserts per-layer logs in order, layered atlas log, and top-layer JSON fallback counts; `--pack-file` synthetic in-memory STORE `.mcpack` run asserts archive layer log + 0/10 fallback; malformed archive exits nonzero with `asset pack error:` and `archive`; help/bad-args checks `--pack-file` missing/empty and empty `--pack-dir`.
  - `bol-client` unit tests: 23 → 24 (added repeatable/mixed pack flag order test; existing pack parse tests updated); integration 3.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/src/archive.rs` | New bounded ZIP/`.mcpack` in-memory reader + 6 tests |
| `crates/bol-assets/src/pack_stack.rs` | Directory/memory layers, `read`/`read_bounded`, indexing/confinement, tests |
| `crates/bol-assets/src/pack_atlas.rs` | `build_pack_atlas_from_stack`, dir wrapper, docs, 2 tests, removed directory-only helpers |
| `crates/bol-assets/src/png.rs` | `crc32` visibility `pub(crate)` for archive CRC checks |
| `crates/bol-assets/src/lib.rs` | `archive` module + exports, `AssetError::Archive`, `MAX_PACK_LAYER_FILES` |
| `crates/bol-client/src/app.rs` | `PackSource`, `AppConfig.pack_sources`, `--pack-dir`/`--pack-file`, layered load/logs, tests |
| `crates/bol-client/src/lib.rs` | Crate docs mention layered directory/archive pack flags |
| `crates/bol-client/tests/run_smoke.rs` | Layered dir/archive/malformed-archive smoke checks + usage checks + synthetic STORE zip helper |
| `crates/bol-render/tests/pack_atlas.rs` | Layered override-pack real-window render assertion |
| `docs/project/task-registry.md` | `IMPL-020` row; `IMPL-006` remaining refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-08` client count + layered pack wording; `SYS-09` full update |
| `docs/research/evidence-ledger.md` | `EV-032` |
| `docs/research/open-unknowns.md` | `UNK-012` test counts (bol-assets 27, bol-client 27) |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No dependency, `Cargo.lock`, `tools/layers.json`, or workspace architecture changes.

## 3. Public API changed/added

```rust
// bol-assets
pub mod archive;
pub use archive::{MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_UNCOMPRESSED_BYTES, PackArchive};
pub use pack_atlas::build_pack_atlas_from_stack;
pub use pack_stack::MAX_PACK_LAYER_FILES;
pub enum AssetError { /* existing */ Archive(String) }
impl PackArchive {
    pub fn parse(bytes: &[u8]) -> Result<Self>;
    pub fn from_file(path: &Path) -> Result<Self>;
    pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
    pub fn contains(&self, normalized: &Path) -> bool;
    pub fn get(&self, normalized: &Path) -> Option<&[u8]>;
    pub fn iter(&self) -> impl Iterator<Item = (&Path, &[u8])>;
}
impl PackLayer {
    pub fn from_dir(name: impl Into<String>, pack_dir: &Path) -> Result<Self>;
    pub fn from_archive(name: impl Into<String>, archive: PackArchive) -> Self;
    pub fn from_archive_bytes(name: impl Into<String>, bytes: &[u8]) -> Result<Self>;
    pub fn from_archive_file(name: impl Into<String>, path: &Path) -> Result<Self>;
    pub fn entry_count(&self) -> usize;
    pub fn read(&self, raw_path: &str) -> Result<Option<Vec<u8>>>;
    pub fn read_bounded(&self, raw_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>>;
}
impl PackStack {
    pub fn layers(&self) -> &[PackLayer];
    pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
    pub fn read(&self, raw_path: &str) -> Result<Option<Vec<u8>>>;
    pub fn read_bounded(&self, raw_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>>;
}
pub const MAX_PACK_FILE_BYTES: usize; // in pack_stack module (64 MiB)

// bol-client
pub enum PackSource { Dir(PathBuf), Archive(PathBuf) }
impl PackSource { pub fn path(&self) -> &Path; pub fn kind(&self) -> &'static str; }
pub struct AppConfig { pub max_frames: Option<u32>, pub pack_sources: Vec<PackSource> }
```

Breaking-ish: `AppConfig.pack_dir` removed in favor of `pack_sources`; `AppConfig::default/parse_args` behavior for no flags unchanged.

## 4. How to run

```bash
cargo test -p bol-assets                                      # 27 unit tests
DISPLAY=:0.0 cargo test -p bol-render --test pack_atlas       # layered + single pure-directory pack render
DISPLAY=:0.0 cargo test -p bol-client --test run_smoke        # cli smoke incl. layering + archive
DISPLAY=:0.0 cargo run -q -p bol-client -- --pack-dir OVERRIDE --pack-dir BASE --frames 5
DISPLAY=:0.0 cargo run -q -p bol-client -- --pack-file pack.mcpack --frames 5
DISPLAY=:0.0 cargo test --workspace
```

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-assets: 27 unit (15 -> 27)
  bol-client: 24 unit + 3 integration = 27
  bol-render: 36 lib + 8 integration = 44 (pack_atlas now also renders layered override)
  bol-mesh: 8 (unchanged)
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                         -> exit 0
  radeonsi hardware GL, atlas=(64,64), meshes=27, frame 1 drew 18/27 (9 culled)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- Real-window layered render (`bol-render/tests/pack_atlas.rs`): single pack cyan stone renders; clean-room sand fallback renders; then layered stack [override dir with magenta stone only, base dir with cyan stone + JSON] builds a layered atlas with `TILE_STONE = magenta` and the magenta override renders on the actual GL framebuffer.
- Real-window client smoke: default `--frames 3` unchanged (27 buckets, culling log); single empty pack unchanged (`pack atlas from "<dir>": 0 tile(s) from pack, 10 fallback tile(s)`); repeatable `--pack-dir` logs both layers and `pack atlas from 2 layer(s)`; `--pack-file` synthetic STORE archive logs archive layer and loads its terrain JSON; malformed pack/archive aborts with `asset pack error:`.

## 7. Remaining limitations

- **Archive scope:** in-memory eager extraction only (no streaming/random reads, no disk extraction), max 64 MiB input and 64 MiB decompressed total, max 512 entries, STORE/DEFLATE only, no ZIP64, no encryption, no data-descriptor edge support beyond central-directory sizes/local header validation (central sizes are authoritative; bit-3 data descriptors work because local header sizes are not used for data length, but local header name/flags/method must match).
- **Pack selection:** priority is purely CLI flag order; `manifest.json` is not parsed/validated during client loading, and there is no Bedrock server pack stack negotiation with the client asset stack yet. `terrain_texture.json` is taken wholesale from the top layer that provides it (no per-alias JSON merging across layers; textures themselves do resolve per file through the stack).
- **Fixed layout:** fixed 4x4 atlas layout with 10 block aliases, one tile per block (no per-face `grass_side`/`grass_bottom` mapping or tint palettes yet), no mipmaps/anisotropic filtering, no animated flipbook playback.
- **Directory layer:** indexes a snapshot at startup (new files added later aren't seen; deleted files read as missing); does not follow symlinked directories (treated as non-regular file entries).
- **Performance:** directory layers store all file bytes in memory when read (per-file capped), archive layers hold all entries in memory; fine for resource-pack scale but not a streaming VFS.
- Verified only on hardware GL `radeonsi` on this host; Vulkan not exercised.

## 8. Known risks / constraints

- Keep `build_pack_atlas_from_dir` behavior/tests intact (it now delegates to `PackStack`); directory symlink escape must remain a hard `UnsafePath` error, not a fallback.
- `PackLayer::from_entries` is metadata-only; `PackStack::read` skips it (returns lower-layer bytes or `None`) while `PackStack::resolve` still reports it — do not silently make `resolve` and `read` disagree in tests expecting metadata priority.
- Archive parsing must never index/allocate based on untrusted declared sizes without caps; the inflate path is capped to `declared_len + 1` and total declared sizes are validated before extraction. Keep CRC/size checks.
- `normalize_relative_asset_path` rejects backslashes/colons/percent/control bytes; ZIP entry names must be UTF-8 and are normalized; directory entries are validated then skipped.
- CLI priority contract: **first pack flag = highest priority**. If a future agent changes this, update `USAGE`, docs, app tests, and handover.
- Keep `CARGO_BUILD_JOBS=2` (4 cores / ~4.8 GiB host). Real-window tests spawn actual windows; `run_smoke` spawns child processes and can be sensitive to display contention (prefer running full workspace tests once; if a flaky failure occurs, rerun `run_smoke` alone to confirm before changing code).

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-021`): Tile-safe mipmap chain for the terrain atlas + shader LOD selection (`bol-render`).**

- **Why next:** the terrain atlas is still a single mip level sampled with nearest filtering and a texel-snapped shader; distant terrain aliases/shimmer. A tile-safe mip chain closes the long-standing "no mipmaps" gap. Naive box filtering across the whole `64x64` atlas would bleed adjacent tile colors at lower mips, so mips must be generated **per tile independently**.
- **Important shader constraint discovered during `IMPL-020` inspection:** `crates/bol-render/src/shader.rs` currently snaps UV to a texel center before sampling:
  ```wgsl
  let clamped_uv = clamp(in.tile_uv, vec2<f32>(0.0), vec2<f32>(0.999));
  let texel = floor(clamped_uv * f32(ATLAS_TILE_SIZE));
  let atlas_uv = (origin + texel + 0.5) / atlas_dims;
  let sampled = textureSample(atlas_texture, atlas_sampler, atlas_uv);
  ```
  Because `atlas_uv` is a piecewise-constant floor function, its implicit derivatives are ~zero on almost every pixel, so implicit `textureSample` mip LOD selection would not work reliably. Update the fragment shader to select LOD explicitly from the continuous `in.tile_uv` footprint (`dpdx`/`dpdy` of `tile_uv * tile_size`, or `fwidth`), then sample the chosen integer mip level with texel-center snapping at that level (compute level dims `atlas_dims >> level`, tile size `16 >> level`, tile origin in level texels, texel center in level-normalized coords, `textureSampleLevel(..., f32(level))`). Whether `uniform`/`camera` uniforms need anything extra is up to you; `dpdx`/`dpdy` on interpolated frag inputs are available in WGSL fragment stage. Keep opaque/cutout/translucent entry points sharing the sample helper; cutout alpha discard must use the sampled mip's alpha (averaged leaves alpha still >= 0.5 for opaque leaf texels; verify existing `material_passes` + `pack_atlas` pixel tests).
- **Where:** `crates/bol-render/src/atlas.rs` (pure mip generator + unit tests), `crates/bol-render/src/texture.rs` (mipmapped RGBA8 uploader/helper + sampler), `crates/bol-render/src/shader.rs` (LOD shader change + any shader-unit docs), `crates/bol-render/src/renderer.rs` (`upload_terrain_atlas` + default fallback atlas mipmapped, new `terrain_atlas_mip_levels` accessor, docs), new per-process real-window test `crates/bol-render/tests/atlas_mipmaps.rs`, docs (`IMPL-021`, parity `SYS-08`, evidence next `EV-033`, `UNK-012` counts -> `bol-render` 45 with 9 integration binaries, `PROGRESS.md`, `HANDOVER.md`).
- **Concrete scope:**
  1. `atlas.rs`: add `generate_tile_mip_chain(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<(u32, u32, Vec<u8>)>, AtlasMipError>` (or `TextureUploadError`-compatible error; validate non-zero multiples of `TILE_SIZE = 16`, length match; levels `0..=4` since 16 -> 8 -> 4 -> 2 -> 1 texel per tile edge, i.e. 5 levels for every valid atlas; level k dims `(width >> k, height >> k)` = `(cols * (16 >> k), rows * (16 >> k))`). Level 0 is the input copy. Each next level is computed **per tile independently** from the previous level's same tile: 2x2 box average per channel with rounding, e.g. `(a + b + c + d + 2) / 4`; never sample across tile boundaries. This works for any multiple-of-16 dimensions (e.g. 32x64 -> 5 levels ending at 2x4).
  2. `texture.rs`: add e.g. `upload_rgba8_mipmapped(device, queue, label, levels: &[(u32, u32, Vec<u8>)]) -> Result<GpuTexture, TextureUploadError>` (or `upload_rgba8_levels`), creating the texture with `mip_level_count = levels.len() as u32`, writing each level at `mip_level: k` with tight `bytes_per_row: Some(level_w * 4)`, `rows_per_image: Some(level_h)`, and sampler `mag_filter: Nearest`, `min_filter: Nearest`, `mipmap_filter: Nearest` (keep crisp blocky look and avoid cross-tile bleed; no bilinear/trilinear/anisotropic in this wave), clamp address modes. Keep existing single-level `upload_rgba8` untouched for textures/readback targets and existing tests.
  3. `renderer.rs`: `upload_terrain_atlas` generates the tile mip chain and uploads mipmapped; preserve existing validation/error variants (`InvalidAtlasDimensions`, `Texture`) and "previous atlas stays active on error" contract; default fallback atlas in `Renderer::new` is also uploaded mipmapped so it has 5 levels from startup. Add `Renderer::terrain_atlas_mip_levels(&self) -> u32`. Update docs (remove "no mipmaps" wording in `atlas.rs`/renderer docs as appropriate). Scene render target/blit/depth textures remain single-mip.
  4. `shader.rs`: implement explicit LOD selection from continuous tile UV as described above so the GPU actually samples mip levels; document the atlas mip contract near the shader doc comment (tile-safe mips, nearest filtering, explicit integer LOD). Verify no tile-layer wraparound and out-of-range layer fallback still tile 0.
  5. Unit tests (`atlas.rs`): level count/dims for 64x64 and 32x64; exact per-tile 2x2 box-average values on a known pattern incl. alpha rounding; adjacent pure-red and pure-blue tiles stay pure at the 1-texel-per-tile mip level (proves no cross-tile bleed); non-multiple-of-16/zero dims and wrong length errors. Keep default atlas tests passing.
  6. New real-window `crates/bol-render/tests/atlas_mipmaps.rs` (own binary because one `EventLoop` per process; test-only `with_any_thread(true)`; skip if no display): build a 64x64 atlas whose tile 0 is a 16x16 black/white 1-pixel checkerboard (every 2x2 block averages to mid-gray ~127), upload via `upload_terrain_atlas`, assert `terrain_atlas_mip_levels() == 5`; render a small/far quad with texel footprint > 2 texels/pixel and assert the sampled center pixel is mid-gray (mip sampled, not pure black/white); render a large near quad and assert it still shows crisp black vs white checker texels (nearest magnification + level 0). Reuse the `bol-mesh` quad/camera/window harness pattern from `material_passes.rs`/`pack_atlas.rs`. Also verify existing `renderer_atlas`, `pack_atlas`, `material_passes`, `translucent_sort`, `frustum_culling` tests still pass unchanged.
- **Do not:** change the atlas slot layout/tile indices, change `bol-assets` pack/archive formats, change material passes/blend/depth states, add anisotropic filtering/texture arrays, change single-level `upload_rgba8` semantics, or add new dependencies.
- **Verification:** full gates (`fmt --check`, workspace `clippy -D warnings`, `DISPLAY=:0.0 cargo test --workspace`, `check_layers`, `check_public_tree`, hardware GL `bol-client --frames 5`), then docs sync and PR/merge.

## 10. Git state

- Branch `feat/wave17-pack-stack` created from `main@7d988b5` (PR #29 neighbor-aware meshing merged; `main == origin/main` at branch start). Working tree contains the `IMPL-020` code + docs changes to commit and push, then open PR against `main`, watch `gh pr checks <N> --watch --interval 15`, merge with `gh pr merge <N> --merge --delete-branch`, sync `main` (`git checkout main && git pull --ff-only origin main`), verify `main == origin/main` before starting `IMPL-021`.
- Other agents may push concurrently: check `git status`/`git log`/`git fetch origin` before pushing/merging; stage only this task's files; never run destructive git commands. Open PRs may exist elsewhere (#25 bol-world Data3D, #23 client capture/benchmark, #21 protocol packets).

---

# Wave 12b addendum — `bol-world` Data3D biomes + full chunk assembly (`IMPL-021`)

**Date:** 2026-12-30 (parallel wave touching only `bol-world` + docs; zero code overlap with merged waves 12–17 and open PRs #21/#23/#25/#32 — but see the PR #25 note below)
**Branch:** `feat/wave12b-world-data3d-chunk-assembly`

## Why

IMPL-005's second half ("`Data3D` biome decoder not yet started") was the documented unfinished system, and `bol-world` was untouched by the in-flight rendering/protocol waves when this work started. It was chosen deliberately to avoid conflicts while completing a real subsystem.

## What was implemented

- **`crates/bol-world/src/data3d.rs`** — full `Data3D` (`0x2B`) codec: 512-byte heightmap + **24** paletted 3D biome sections. `BiomeSection` supports the verified on-disk form: header `bpb << 1`, `u32 LE` no-overflow YZX words (same packing as block storage), `i32 LE` palette count omitted iff `bpb == 0` (single entry still present, zero words), `127` sentinel (clone previous section; both `0xFE`/`0xFF` header encodings decode). Strict decode (truncation, bad bpb, palette bounds, sentinel misuse, trailing bytes, wrong section count all named errors); encode never emits the sentinel. `Data3D::biome(x, world_y, z)` maps the full `-64..=319` column. 16 unit tests including byte-exact hand-built records.
- **`crates/bol-world/src/chunk.rs`** — `ChunkColumn` (version 40/41 gated, `Data3D`, 24 optional SubChunk slots) with world-space `block`/`biome`/`heightmap` queries; `load_chunk`/`store_chunk` generic over a new `ChunkRecordStore` trait (map-backed in tests, `WorldStore` under `leveldb-storage`); legacy `0x76` version and pre-1.18 `Data2D` surfaced as named errors; `decode_digp_actors` for `i64 LE` actor id lists. 13 unit tests.
- **`storage.rs`** — `impl ChunkRecordStore for WorldStore<F>` + a real on-disk full-column roundtrip test (store, flush, close, reopen, reload equal).

## Evidence (`EV-033`, resolves `UNK-005`, half of `UNK-006`)

All format facts verified against pinned sources (same method as `VER-004`): `pmmp/PocketMine-MP@5.23.3` (`composer.json` pins `bedrock-data ~2.15.0+bedrock-1.21.50`) `LevelDB.php` for section counts/palette/sentinel/serialization; `pmmp/ext-chunkutils2` `PalettedBlockArray.h` for the YZX axis order and word packing (biomes go through the same `fromData` as blocks — no transposition); `PM@5.44.3` `ChunkVersion.php` for version byte `41`. Heightmap index order remains the one uninterpreted piece (PM discards it on read); noted in `UNK-005` residue.

## Verification

`cargo test -p bol-world` 29/29 (default) and 36/36 (`--features leveldb-storage`, including the on-disk LevelDB roundtrip); workspace `fmt --check`, `clippy --workspace --all-targets -D warnings`, `cargo test --workspace`, `check_layers.py` (15 crates), `check_public_tree.py` — all PASS, re-verified on top of `main@725c8d1` after the second ID renumber.

## ID history + concurrent-work notes

- This wave was drafted as `IMPL-018`/`EV-030` and renumbered twice as concurrent waves landed: wave 15 (translucent sort, PR #28, merged) took `IMPL-018`/`EV-030`; wave 16 (neighbor-aware meshing, PR #29, merged) took `IMPL-019`/`EV-031`; wave 17 (pack stack, PR #31, merged) took `IMPL-020`/`EV-032`. Final IDs: `IMPL-021`/`EV-033`. Next free IDs for successors at the time of writing: `IMPL-022`, `EV-034` (note: open PR #32 currently claims the already-merged `IMPL-020` and will need its own renumber).
- Open PR #25 (`feat/wave13-world-data3d-leveldat`, forked from pre-wave-13 main) independently implements a smaller `data3d.rs` (single `0xFF` inherit-header constant, up-to-32 sections, section-local biome query) plus a `level_dat.rs` this wave does not include. If both are kept, merge this PR first (current with main, superset Data3D, adds chunk column assembly) and rebase PR #25 to contribute its `level_dat.rs` + cross-format integration tests, dropping its `data3d.rs` in favor of this one.

## Next tasks this unblocks

- Render a real saved world: `load_chunk` + per-subchunk `bol-mesh` meshing + `upload_subchunk_meshes_placed` (world placement already landed in `IMPL-016`); remaining work is wiring `load_chunk` output into the client scene plus a `level.dat`-driven spawn position.
- `level.dat` parsing (8-byte header + LE NBT, `EV-009`) as its own small task — PR #25 already has a `level_dat.rs` to harvest; `UNK-006` remainder (header version 10 vs 3, tag `0x41` semantics) still needs a live save.
