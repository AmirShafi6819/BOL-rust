# HANDOVER — Wave 19: Per-Face Block Texture Layers + Upright Side Textures (`IMPL-022`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave19-per-face-tiles` (from `main@93f2d96`; PR TBD)
**Scope:** `grass_block` now uses three distinct atlas tiles (grass top on `Up`, dirt on `Down`, dirt-with-turf side tile on the four horizontal faces) in `bol-assets`, `bol-mesh`, `bol-render` and `bol-client`; the atlas gained clean-room side tile slot `11` and pack aliases `grass_side`/`grass_block_side`; the chunk shader maps uploaded image row `0` to the top of side faces (fixing a pre-existing vertical mirror for side textures). No dependency changes; all other block tiles and slots `0..=10` unchanged.

## 1. What was implemented

- **Clean-room grass side fallback (`crates/bol-assets/src/fallback.rs`):**
  - `generate_fallback_tile("minecraft:grass_block_side")` returns a `16x16` opaque tile with the standard dirt base `[0x86, 0x60, 0x43, 0xFF]`, the deterministic bevel/grain pattern, and a jagged green turf band (`[0x5B, 0x9A, 0x3D, 0xFF]`) in image rows `y < 3` plus a deterministic row-3 jag (`y == 3 && (x*5 + 1) % 7 < 4`). Existing block tiles are byte-identical.
  - New unit test `grass_side_tile_has_green_turf_band_over_dirt`: top row (`7,0`) green-dominant, middle (`7,7`) and bottom (`7,15`) red-brown dirt-dominant, opaque alpha, top != bottom.
- **Atlas slot 11 (`crates/bol-render/src/atlas.rs`):**
  - New `pub const TILE_GRASS_SIDE: u16 = 11`.
  - `FALLBACK_TILE_BLOCKS` grows from 10 to 11 entries with `("minecraft:grass_block_side", TILE_GRASS_SIDE)`.
  - Default fallback atlas now fills slot 11 (col `3`, row `2`); existing slots `1..=10` unchanged (slot `0` missing checkerboard, `10` oak leaves cutout, unused `12..=15` stay missing-texture).
  - Module docs and unit test updated: `tile_index_for_block("minecraft:grass_block_side") == 11`, `TILE_GRASS_SIDE == 11`, and slot 11's first pixel equals `generate_fallback_tile` output.
- **Pack alias catalog (`crates/bol-assets/src/pack_atlas.rs`):**
  - `PACK_ATLAS_BLOCK_ALIASES` grows from 10 to 11 entries, appending `("minecraft:grass_block_side", 11, &["grass_side", "grass_block_side"])`.
  - Empty-pack fallback count goes `10 -> 11`; existing tests that asserted counts were updated (`8 -> 9`, `9 -> 10`, `10 -> 11`; "unused slots" check now `12..=15`).
  - New test `grass_side_alias_resolves_to_slot_11_and_layers_override_it`: base pack JSON mapping `grass_top`/`dirt`/`grass_side` loads slots `4`/`3`/`11`; an override layer PNG for `grass_side` wins slot 11 while the base JSON and top tile stay; the secondary `grass_block_side` alias also maps to slot 11.
  - Layered stack priority, top-layer JSON semantics, traversal/symlink hard errors, and per-block fallback reporting are unchanged.
- **Face-aware mesher (`crates/bol-mesh/src/mesher.rs`, `vertex.rs`):**
  - `BlockRenderInfo.texture_layer: u16` is replaced by `pub face_texture_layers: [u16; 6]`, indexed by `Face as usize` (`Down=0`, `Up=1`, `North=2`, `South=3`, `West=4`, `East=5`). `BlockRenderInfo::AIR` uses `[0; 6]`.
  - Added `BlockRenderInfo::uniform(layer, texture_layer, tint_rgb, tinted, emissive_light)` and `pub const fn texture_layer_for_face(&self, face: Face) -> u16`.
  - `mesh_subchunk` packs `info.texture_layer_for_face(face)` for each emitted face.
  - Translucent same-material face culling now compares the touching face pair: `n_info.texture_layer_for_face(face.opposite()) == info.texture_layer_for_face(face)` (opaque culling unchanged).
  - Added `Face::opposite()` and `PackedChunkVertex::face()` accessor (unpacks the 3-bit normal id).
  - AO, diagonal flip, flags, tinting, material passes and vertex bit layout are unchanged.
  - New/updated tests: `per_face_layers_select_top_side_and_bottom_tiles` (single block emits 24 vertices: `Down=3`, `Up=4`, all four sides `11`); `translucent_face_culling_compares_touching_face_layers` (side-by-side `10` quads because East/West both use tile 2; stacked `12` quads because lower Up=3 touches upper Down=2); `face_opposite_pairs_are_symmetric`; `packed_vertex_size_is_12_bytes_and_roundtrips` also checks `face()`. `bol-mesh` tests `8 -> 11`.
- **Demo scene (`crates/bol-client/src/demo_scene.rs`):**
  - `resolve_block` resolves `BLOCK_GRASS` (`minecraft:grass_block`) to `face_texture_layers = [TILE_DIRT, TILE_GRASS_BLOCK, TILE_GRASS_SIDE, TILE_GRASS_SIDE, TILE_GRASS_SIDE, TILE_GRASS_SIDE]`; every other block uses `BlockRenderInfo::uniform(...)` with the same tile on all faces, white tint, untinted, emissive 0.
  - Demo mesh layer-set assertion includes `TILE_GRASS_SIDE`; resolver test checks grass face lookup; new `grass_block_meshes_with_top_side_and_bottom_tiles` meshes one grass block with `resolve_block` and asserts each face's four vertices carry the expected tile. `bol-client` unit tests `24 -> 25` (25 unit + 3 integration = 28).
  - `run_smoke` expected pack log updated to `0 tile(s) from pack, 11 fallback tile(s)` in all three scenarios.
- **Upright side-texture V mapping (`crates/bol-render/src/shader.rs`):**
  - A real-window probe rendered a tile whose image rows `0..7` were red and `8..15` blue on a South quad: screen-top pixels sampled the high (blue) rows, proving uploaded texture row 0 was landing at the bottom of side faces (WebGPU samples `v=0` from data row 0; `bol-mesh` top corners `2`/`3` had `v=1`).
  - `vs_main` now computes `corner_v = select(1.0, 0.0, uv_corner >= 2u)`, so top-face vertices (`2`/`3`) sample image row 0 and bottom vertices (`0`/`1`) sample the last row. Side textures now render upright for both fallback tiles and user pack PNGs.
  - Explicit mip LOD math is unaffected (`dpdx`/`dpdy` magnitudes unchanged). The shader docs describe the corner mapping/upright contract.
  - `crates/bol-render/tests/renderer_atlas.rs` updated: missing-tile checks use `quad_with_corners(MISSING_TILE_INDEX, [0, 1, 2, 3])` (center samples the checkerboard); `uv_corner` color test expectations now reflect upright mapping: corner 0 (bottom-left) -> texel `(0,15)` white; 1 (bottom-right) -> `(15,15)` blue; 2 (top-right) -> `(15,0)` green; 3 (top-left) -> `(0,0)` red.
- **Real-window per-face proof (`crates/bol-render/tests/pack_atlas.rs`, extended):**
  - Added `encode_rgba_png(width, height, color_at)` helper (generalizes `encode_solid_rgba_png`) and `pixel_at(frame, x, y)` helper.
  - New scenario builds a synthetic pack mapping `grass_top`/`dirt`/`grass_side` to `64x64` atlas slots `4`/`3`/`11`; `grass_side.png` has top 8 rows green `[40, 200, 40, 255]` and bottom 8 rows brown `[160, 90, 40, 255]` (rendered through sRGB output predicates).
  - Asserts `pack_blocks == ["minecraft:dirt", "minecraft:grass_block", "minecraft:grass_block_side"]` and atlas pixels at `(TILE_DIRT,0,0)`, `(TILE_GRASS_BLOCK,0,0)`, `(TILE_GRASS_SIDE,0,0)`, `(TILE_GRASS_SIDE,15,15)`.
  - Resolves tiles through `BlockRenderInfo::texture_layer_for_face(Face::South/Up/Down)`, uploads each quad, and asserts: side quad upper half green / lower half brown (upright), Up face green, Down face brown. Passes on hardware GL `radeonsi`.
- **Tests / counts:** `bol-render` lib `41` + integration `9` = `50` (unchanged counts, tests extended); `bol-client` `25` unit + `3` integration = `28`; `bol-assets` `29`; `bol-mesh` `11`.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/src/fallback.rs` | `minecraft:grass_block_side` clean-room tile + unit test |
| `crates/bol-assets/src/pack_atlas.rs` | 11-entry alias table (slot 11), updated docs/counts, layered grass-side alias test |
| `crates/bol-mesh/src/mesher.rs` | `face_texture_layers`, `uniform`, `texture_layer_for_face`, per-face emit + translucent pair culling, 2 new tests |
| `crates/bol-mesh/src/vertex.rs` | `Face::opposite()`, `PackedChunkVertex::face()`, face symmetry test |
| `crates/bol-mesh/src/lib.rs` | crate docs (per-face selection, face-pair culling) |
| `crates/bol-client/src/demo_scene.rs` | per-face grass resolution, uniform helper, docs, resolver + mesher tests |
| `crates/bol-client/tests/run_smoke.rs` | 11 fallback tile log expectation |
| `crates/bol-render/src/atlas.rs` | `TILE_GRASS_SIDE = 11`, 11-entry `FALLBACK_TILE_BLOCKS`, docs/tests |
| `crates/bol-render/src/shader.rs` | upright `corner_v` mapping + docs |
| `crates/bol-render/tests/pack_atlas.rs` | synthetic grass per-face pack scenario (upright split side PNG + top/bottom faces) |
| `crates/bol-render/tests/renderer_atlas.rs` | upright corner expectations + full-corner missing-tile check |
| `docs/project/task-registry.md` | `IMPL-022` row; `IMPL-006` remaining refresh; `IMPL-021` merged PR #33 |
| `docs/compatibility/parity-matrix.md` | `SYS-08`/`SYS-09` counts, per-face/upright description, limitations |
| `docs/research/evidence-ledger.md` | `EV-034` |
| `docs/research/open-unknowns.md` | `UNK-012` verification counts |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No changes to `bol-world`, dependencies, `Cargo.lock`, `tools/layers.json`, or architecture docs.

## 3. Public API changed/added

```rust
// bol-assets::fallback (behavior)
pub fn generate_fallback_tile(block_id: &str) -> RgbaTile; // supports "minecraft:grass_block_side"

// bol-assets::pack_atlas
pub const PACK_ATLAS_BLOCK_ALIASES: [(&str, u16, &[&str]); 11]; // was 10, + grass_block_side -> 11

// bol-render::atlas
pub const TILE_GRASS_SIDE: u16; // 11
pub const FALLBACK_TILE_BLOCKS: [(&str, u16); 11]; // was 10

// bol-mesh::mesher
pub struct BlockRenderInfo {
    pub layer: BlockRenderLayer,
    pub face_texture_layers: [u16; 6], // replaced `texture_layer: u16`
    pub tint_rgb: [u8; 3],
    pub tinted: bool,
    pub emissive_light: u8,
}
impl BlockRenderInfo {
    pub const AIR: Self;
    pub const fn uniform(
        layer: BlockRenderLayer,
        texture_layer: u16,
        tint_rgb: [u8; 3],
        tinted: bool,
        emissive_light: u8,
    ) -> Self;
    pub const fn texture_layer_for_face(&self, face: Face) -> u16;
}

// bol-mesh::vertex
impl Face {
    pub const fn opposite(self) -> Self;
}
impl PackedChunkVertex {
    pub const fn face(self) -> Face;
}
```

Breaking (in-tree only): `BlockRenderInfo` struct field `texture_layer` was replaced by `face_texture_layers`; any external struct literals need `face_texture_layers` or `BlockRenderInfo::uniform`. `bol-client` / `bol-mesh` tests were updated.

## 4. How to run

```bash
cargo test -p bol-assets --lib                                   # 29 tests
cargo test -p bol-mesh --lib                                     # 11 tests
cargo test -p bol-client --lib                                   # 25 tests
DISPLAY=:0.0 cargo test -p bol-client                            # 25 lib + 3 integration
DISPLAY=:0.0 cargo test -p bol-render --test pack_atlas          # per-face/upright real-window test
DISPLAY=:0.0 cargo test -p bol-render --test renderer_atlas      # upright corner mapping
DISPLAY=:0.0 cargo test -p bol-render --all-targets              # 50/50
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5            # hardware GL client smoke
DISPLAY=:0.0 cargo test --workspace
```

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-render: 41 lib + 9 integration = 50
  bol-client: 25 lib + 3 integration = 28
  bol-assets: 29 lib
  bol-mesh: 11 lib
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                         -> exit 0
  radeonsi hardware GL, atlas=(64, 64), meshes=27, frame 1 drew 18/27 (9 culled)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- Orientation probe (temporary real-window test, removed after): a `16x16` tile with red image rows `0..7` and blue rows `8..15` on a South quad showed screen y=52..60 blue and y=64..76 red — image row 0 was at the bottom of the face. After the `corner_v` fix, the permanent `pack_atlas` test renders a top-green/bottom-brown `grass_side` PNG and asserts green in the upper half and brown in the lower half (`pixel_at` at `center_y - 10` / `+ 10`), plus green Up face and brown Down face through `BlockRenderInfo::texture_layer_for_face`.
- `renderer_atlas` corner-color test passes with upright mapping: constant-corner vertices sample `(0,15)` white for corner 0, `(15,15)` blue for corner 1, `(15,0)` green for corner 2, `(0,0)` red for corner 3. Missing tile center uses full-corner quad -> magenta checker center.
- Existing real-window tests (`material_passes`, `frustum_culling`, `atlas_mipmaps`, `translucent_sort`, `renderer_api`, `window_one_frame`, `window_smoke`) and `bol-client` smokes pass unchanged (sRGB output predicates account for `[40,200,40]` displaying ~`[110,229,110]` and `[160,90,40]` displaying warm brown).
- `bol-client --frames 5` renders the `3x1x3` demo grid on hardware GL with per-face grass meshing (27 buckets, 18 drawn / 9 culled).

## 7. Remaining limitations

- **Per-face scope:** only `minecraft:grass_block` has distinct face tiles. All other blocks use one tile on all six faces; the atlas remains a fixed `4x4` grid with 12 catalog entries (`0..=11`).
- **Tint:** grass/leaves are untinted (`tint_rgb = [255,255,255]`, `tinted = false`); no biome tint palette yet. The fallback grass/side tiles already carry baked green colors, so a future tint wave should decide whether fallback tiles become neutral gray or tint factors are normalized.
- **Top/bottom orientation:** the upright V rule applies to all faces uniformly; `Up`/`Down` faces have no natural "up" so their texture rotation is unchanged/arbitrary as before (not normalized per face).
- **Filtering/mips:** nearest filtering only; cutout alpha uses averaged mip alpha (from `IMPL-021`).
- **Pack scope:** no `manifest.json` loading/validation in `PackLayer`/`PackStack` or client yet; fixed alias table; no per-face textures beyond grass; no entity/block model JSON.
- **World scope:** fixed `3x1x3` demo grid, no streaming/dynamic chunks; translucent sorting per subchunk bucket only.
- Verified only on hardware GL `radeonsi`; Vulkan not exercised.

## 8. Known risks / constraints

- **`Face` index order is part of the public contract:** `face_texture_layers` is indexed by `Face as usize` (`Down=0, Up=1, North=2, South=3, West=4, East=5`); keep `Face::ALL` order and array comments in lockstep if adding faces.
- **Translucent culling now depends on `face.opposite()`:** comparing touching face tiles is correct for per-face translucent blocks; uniform translucent blocks still cull identically. Keep `Face::opposite()` symmetric (unit tested).
- **Upright V flip changes texture orientation globally:** any future test/code assuming image row 0 was at the bottom of a face must use the new upright convention. Do not revert `corner_v` without updating `renderer_atlas` corner expectations and `pack_atlas` split side test. The flip does not alter mip LOD math.
- **Slot 11 must stay non-colliding:** `TILE_GRASS_SIDE = 11` maps to `col 3, row 2` in the 4x4 atlas; unused slots `12..=15` remain missing-texture. Do not renumber existing slots `1..=10`.
- **Fallback grass-side orientation:** the generator places turf at image rows `0..=3` (image top); with upright V this renders at the top of side faces. If `corner_v` ever changes, update the fallback tile band or the unit test accordingly.
- **Fallback count strings:** `bol-client` smoke asserts `0 tile(s) from pack, 11 fallback tile(s)`; adding another catalog entry requires updating `PACK_ATLAS_BLOCK_ALIASES`, `FALLBACK_TILE_BLOCKS`, `bol-assets` count assertions, `bol-render` fallback count tests (`pack_atlas.rs`), and `run_smoke.rs`.
- Keep `CARGO_BUILD_JOBS=2` (4 cores / ~4.8 GiB RAM host). One `EventLoop` per process for windowed integration tests.
- Stage only this task's files; check `git status`/`git log`/`gh pr list` before pushing/merging because concurrent agents may push to `main`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-023`): Manifest-driven pack metadata loading and validation in `PackLayer`/`PackStack` + client logging (`bol-assets` + `bol-client`, with real-window/CLI tests).**

- **Why next:** `bol-assets::manifest::PackManifest` already parses/validates Bedrock `manifest.json` (`format_version` 1/2, UUID checks, `is_resource_pack()`), but `PackLayer` never loads `manifest.json` — pack layers are identified only by CLI label, there is no layer metadata or manifest validation at load time. This is the next remaining gap on the rendering/assets milestone (per the `IMPL-006` remaining list).
- **`bol-assets::manifest`:** keep existing `PackManifest::parse_json` and add a bounded byte entry point if useful (e.g. `parse_bytes(&[u8]) -> Result<Self>` enforcing `MAX_MANIFEST_JSON_BYTES` and UTF-8; reuse existing error types `AssetError::InvalidManifest` / `AssetError::Json`). Optionally improve validation: require non-empty `header.name`, and at most/at least rules as appropriate. Do not change `PackHeader`/`PackModule`/`PackManifest` field names without updating existing manifest tests.
- **`bol-assets::pack_stack`:**
  - Add `manifest: Option<PackManifest>` to `PackLayer` and `pub fn manifest(&self) -> Option<&PackManifest>`.
  - On `PackLayer::from_dir` and archive constructors (`from_archive`, `from_archive_bytes`, `from_archive_file`): after indexing/parsing the layer, read normalized `manifest.json` bounded to `MAX_MANIFEST_JSON_BYTES`; if absent -> `manifest = None` (backward compatible: all existing test packs and CLI smokes without a manifest must keep working); if present -> parse with `PackManifest::parse_json` and reject malformed manifests or manifests without a `"resources"` module (`!is_resource_pack()`) with a clear `AssetError::InvalidManifest(...)` (or `AssetError::Json` for JSON syntax errors; document the choice). Missing files return `Ok(None)` from `read_bounded` — use that.
  - `PackLayer::from_archive` currently returns `Self` (infallible). Either change it to `Result<Self>` and update the few in-tree callers (`from_archive_bytes`/`from_archive_file` already return `Result`), or validate inside the fallible constructors after constructing and add a private `with_manifest` helper; pick the cleanest API and document it in handover. `LayerSource::MetadataOnly` layers have no bytes -> `manifest = None`.
  - Keep canonical path confinement/symlink checks for `manifest.json` via the existing `read_normalized_bounded` path; `manifest.json` must be indexed like any file (directory `entry_count` increases if a pack adds it, and `MAX_PACK_LAYER_FILES` applies).
- **`bol-client::app`:** when loading each `--pack-dir`/`--pack-file` layer, after `PackLayer` construction and the existing `pack layer N: ...` log, if `layer.manifest()` is `Some(m)`, log manifest metadata, e.g. `bol-client: pack layer N manifest: "name" version=major.minor.patch (format_version=F, uuid=..., resources=true)` — keep existing log lines unchanged so current smoke assertions still pass. Malformed/invalid manifests should fail with the existing clear `asset pack error: ...` path. Update `USAGE` only if behavior/options change (no new flags required).
- **Tests:**
  - `bol-assets`: directory layer with valid `manifest.json` exposes parsed manifest; layer without manifest has `None`; malformed JSON manifest -> error; valid JSON manifest missing resources module / bad UUID / unsupported `format_version` -> error; archive layer with manifest works; traversal/symlink manifest path still rejected; `PackStack` priority unchanged. Update `bol-assets` test counts/docs.
  - `bol-client`: unit test for manifest log formatting helper if extracted; `run_smoke` add a `--pack-dir` with a valid `manifest.json` (plus existing terrain JSON/PNG) asserting the manifest log line and successful exit; a malformed manifest run fails with `asset pack error:` and manifest message. Keep existing no-manifest scenarios passing.
  - Full gates: `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`; `python3 tools/check_layers.py`; `python3 tools/check_public_tree.py`; hardware GL `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5`.
  - Docs sync: `IMPL-023` row + `IMPL-006` remaining (drop "without manifest-driven pack selection/validation" or narrow to "manifest metadata is validated/logged per layer; no automatic pack selection"); parity `SYS-09`; evidence next `EV-035`; `UNK-012` counts; new `HANDOVER.md`; `PROGRESS.md`.
- **Do not:** make `manifest.json` mandatory for existing packs (would break current tests/smokes and simple packs), alter the 4x4 atlas layout/slots (`0..=11`), change per-face grass behavior or the upright V mapping, change CLI flags/priority order, add dependencies (serde/serde_json already present in `bol-assets`), or bundle proprietary pack files.

## 10. Git state

- Branch `feat/wave19-per-face-tiles` created from `main@93f2d96` (Wave 18 `IMPL-021` merged via PR #33; `main == origin/main` at branch start).
- Working tree contains the uncommitted `IMPL-022` code + tests + docs: `crates/bol-assets/src/{fallback.rs,pack_atlas.rs}`, `crates/bol-mesh/src/{lib.rs,mesher.rs,vertex.rs}`, `crates/bol-client/src/demo_scene.rs`, `crates/bol-client/tests/run_smoke.rs`, `crates/bol-render/src/{atlas.rs,shader.rs}`, `crates/bol-render/tests/{pack_atlas.rs,renderer_atlas.rs}`, `docs/project/task-registry.md`, `docs/compatibility/parity-matrix.md`, `docs/research/evidence-ledger.md`, `docs/research/open-unknowns.md`, `PROGRESS.md`, `HANDOVER.md`.
- Next steps: re-run full gates if any further edits, stage only these files, commit on `feat/wave19-per-face-tiles`, push, open PR against `main`, watch `gh pr checks <N> --watch --interval 15`, merge with `gh pr merge <N> --merge --delete-branch`, sync `main` (`git checkout main && git pull --ff-only origin main`), verify `main == origin/main` before starting `IMPL-023` on a fresh branch. Watch for concurrent agent pushes/PRs before merging; never run destructive git commands.

---

# Wave 12b addendum — `bol-world` Data3D biomes + full chunk assembly (`IMPL-027`)

**Date:** 2026-12-30 (parallel wave touching only `bol-world` + docs; zero code overlap with merged waves 12–19 and open PRs #21/#23/#25/#32 — but see the PR #25 note below)
**Branch:** `feat/wave12b-world-data3d-chunk-assembly-v4`

## Why

IMPL-005's second half ("`Data3D` biome decoder not yet started") was the documented unfinished system, and `bol-world` was untouched by the in-flight rendering/protocol waves when this work started. It was chosen deliberately to avoid conflicts while completing a real subsystem.

## What was implemented

- **`crates/bol-world/src/data3d.rs`** — full `Data3D` (`0x2B`) codec: 512-byte heightmap + **24** paletted 3D biome sections. `BiomeSection` supports the verified on-disk form: header `bpb << 1`, `u32 LE` no-overflow YZX words (same packing as block storage), `i32 LE` palette count omitted iff `bpb == 0` (single entry still present, zero words), `127` sentinel (clone previous section; both `0xFE`/`0xFF` header encodings decode). Strict decode (truncation, bad bpb, palette bounds, sentinel misuse, trailing bytes, wrong section count all named errors); encode never emits the sentinel. `Data3D::biome(x, world_y, z)` maps the full `-64..=319` column. 16 unit tests including byte-exact hand-built records.
- **`crates/bol-world/src/chunk.rs`** — `ChunkColumn` (version 40/41 gated, `Data3D`, 24 optional SubChunk slots) with world-space `block`/`biome`/`heightmap` queries; `load_chunk`/`store_chunk` generic over a new `ChunkRecordStore` trait (map-backed in tests, `WorldStore` under `leveldb-storage`); legacy `0x76` version and pre-1.18 `Data2D` surfaced as named errors; `decode_digp_actors` for `i64 LE` actor id lists. 13 unit tests.
- **`storage.rs`** — `impl ChunkRecordStore for WorldStore<F>` + a real on-disk full-column roundtrip test (store, flush, close, reopen, reload equal).

## Evidence (`EV-039`, resolves `UNK-005`, half of `UNK-006`)

All format facts verified against pinned sources (same method as `VER-004`): `pmmp/PocketMine-MP@5.23.3` (`composer.json` pins `bedrock-data ~2.15.0+bedrock-1.21.50`) `LevelDB.php` for section counts/palette/sentinel/serialization; `pmmp/ext-chunkutils2` `PalettedBlockArray.h` for the YZX axis order and word packing (biomes go through the same `fromData` as blocks — no transposition); `PM@5.44.3` `ChunkVersion.php` for version byte `41`. Heightmap index order remains the one uninterpreted piece (PM discards it on read); noted in `UNK-005` residue.

## Verification

`cargo test -p bol-world` 29/29 (default) and 36/36 (`--features leveldb-storage`, including the on-disk LevelDB roundtrip); workspace `fmt --check`, `clippy --workspace --all-targets -D warnings`, `cargo test --workspace`, `check_layers.py` (15 crates), `check_public_tree.py` — all PASS, re-verified on top of `main@4d8d2a6` after the fifth ID renumber.

## ID history + concurrent-work notes

- This wave was drafted as `IMPL-018`/`EV-030` and renumbered five times as concurrent waves landed: wave 15 (translucent sort, PR #28, merged) took `IMPL-018`/`EV-030`; wave 16 (neighbor-aware meshing, PR #29, merged) took `IMPL-019`/`EV-031`; wave 17 (pack stack, PR #31, merged) took `IMPL-020`/`EV-032`; wave 18 (atlas mipmaps, PR #33, merged) took `IMPL-021`/`EV-033`; wave 19 (per-face tiles, PR #34, merged) took `IMPL-022`/`EV-034`. The fourth renumber (`IMPL-023` -> `IMPL-024`) honored wave 19's merged `HANDOVER.md` §9, which had pre-assigned `IMPL-023`/`EV-035` to the manifest-successor task (`feat/wave20-pack-manifest`). The fifth renumber (`IMPL-024` -> `IMPL-027`) came after wave 21 (`feat/wave21-cutout-mipmaps`, PR #42) pushed `IMPL-024`/`EV-036` code at 00:24:52+03:30 — 64 seconds before this branch's first code push (00:25:56+03:30) — and wave 22 (`feat/wave22-chunk-streaming`, PR #43) took `IMPL-025`/`EV-037`; `IMPL-026`/`EV-038` stays reserved for the per-triangle translucent-sort successor pre-assigned by wave 22's `HANDOVER.md` §9. Final IDs: `IMPL-027`/`EV-039`. Next free IDs for successors at the time of writing: `IMPL-028`, `EV-040` (note: open PR #32 currently claims the already-merged `IMPL-020` and will need its own renumber).
- Concurrent claims resolved in the other waves' favor every time: wave 19's merged `HANDOVER.md` §9 pre-assigned `IMPL-023`/`EV-035` to the manifest successor (public on `main` from 23:38+03:30, before either branch pushed), so `feat/wave20-pack-manifest` keeps those IDs. Wave 20's §9 then pre-assigned `IMPL-024`/`EV-036` to the cutout-mipmaps successor, and wave 21 (`feat/wave21-cutout-mipmaps`, PR #42) pushed that code at 00:24:52+03:30 — 64 seconds before this branch's first renumbered push (00:25:56+03:30) — so wave 21 keeps `IMPL-024`/`EV-036`. Wave 22 (`feat/wave22-chunk-streaming`, PR #43) holds `IMPL-025`/`EV-037`, and its §9 pre-assigns `IMPL-026`/`EV-038` to the per-triangle translucent-sort successor, which this wave leaves untouched. This wave therefore takes `IMPL-027`/`EV-039`. Zero code overlap (waves 20–22 touch only `bol-assets`/`bol-client`/`bol-render`); only the five shared doc files need a rebase for whichever merges out of order.
- Open PR #25 (`feat/wave13-world-data3d-leveldat`, forked from pre-wave-13 main) independently implements a smaller `data3d.rs` (single `0xFF` inherit-header constant, up-to-32 sections, section-local biome query) plus a `level_dat.rs` this wave does not include. If both are kept, merge this PR first (current with main, superset Data3D, adds chunk column assembly) and rebase PR #25 to contribute its `level_dat.rs` + cross-format integration tests, dropping its `data3d.rs` in favor of this one.

## Next tasks this unblocks

- Render a real saved world: `load_chunk` + per-subchunk `bol-mesh` meshing + `upload_subchunk_meshes_placed` (world placement already landed in `IMPL-016`); remaining work is wiring `load_chunk` output into the client scene plus a `level.dat`-driven spawn position.
- `level.dat` parsing (8-byte header + LE NBT, `EV-009`) as its own small task — PR #25 already has a `level_dat.rs` to harvest; `UNK-006` remainder (header version 10 vs 3, tag `0x41` semantics) still needs a live save.
