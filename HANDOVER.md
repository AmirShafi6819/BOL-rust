# HANDOVER — Wave 20: Optional `manifest.json` Validation + Per-Layer Metadata Logs (`IMPL-023`)

**Date:** 2026-12-29
**Branch / PR:** `feat/wave20-pack-manifest` (from `main@4d8d2a6`; PR TBD)
**Scope:** `bol-assets::PackLayer` / `PackStack` now load and validate an optional root `manifest.json` for directory and archive pack layers through the existing bounded, traversal-safe read path, expose the parsed metadata via `PackLayer::manifest()`, and `bol-client` logs parsed manifest metadata per layer. Manifest-less packs keep working unchanged. No dependency changes; atlas slots, per-face grass layers, shader UV mapping, and CLI flags/priority order are untouched.

## 1. What was implemented

- **Byte-slice manifest parser (`crates/bol-assets/src/manifest.rs`):**
  - Added `PackManifest::parse_bytes(&[u8]) -> Result<Self>`: enforces `MAX_MANIFEST_JSON_BYTES` (256 KiB) and UTF-8 before delegating to `PackManifest::parse_json` (shared `format_version` `1..=2`, header UUID, module UUID validation).
  - Existing `parses_valid_resource_pack_manifest` test extended with byte-slice parse equality, non-UTF-8 rejection (`AssetError::InvalidManifest`), and oversized (`MAX_MANIFEST_JSON_BYTES + 1`) rejection.
- **Optional manifest loading on `PackLayer` (`crates/bol-assets/src/pack_stack.rs`):**
  - `PackLayer` gained private `manifest: Option<PackManifest>` and `pub fn manifest(&self) -> Option<&PackManifest>`.
  - `LayerSource::MetadataOnly` layers (`from_entries`) always have `manifest = None`.
  - `from_dir` and archive constructors (`from_archive`, `from_archive_bytes`, `from_archive_file`) now build the layer and call private `with_loaded_manifest()`:
    - Reads root `manifest.json` via `self.read_bounded("manifest.json", MAX_MANIFEST_JSON_BYTES)` — same path normalization, canonical root/symlink confinement, file cap, and traversal rejection as any pack asset. The file is indexed normally and counts toward `entry_count()`.
    - Absent file (`Ok(None)`) -> `manifest = None` (backward compatible for existing packs and CLI smokes).
    - Present file -> `PackManifest::parse_bytes(&bytes)?`; malformed JSON returns `AssetError::Json`; invalid UTF-8/UUID/`format_version`/oversized manifest returns `AssetError::InvalidManifest` or `AssetError::Io` for read-cap overflow.
    - Present manifest must be a resource pack (`manifest.is_resource_pack()`, i.e. a module with `type == "resources"`); otherwise `AssetError::InvalidManifest("manifest.json has no \"resources\" module")`.
  - **API change:** `PackLayer::from_archive(name, archive)` now returns `Result<Self>` instead of `Self` (only in-crate callers `from_archive_bytes`/`from_archive_file` needed updating; both already returned `Result`). All `PackLayer` docs/`# Errors` sections updated.
  - Module docs describe manifest behavior; archive layers read manifests in memory with no disk extraction.
- **Client manifest logging (`crates/bol-client/src/app.rs`):**
  - After the existing `bol-client: pack layer N: <kind> "<path>" (M file(s))` line, a layer with parsed metadata logs:
    `bol-client: pack layer N manifest: "<name>" version=<major>.<minor>.<patch> (format_version=<F>, uuid=<U>, resources=true)`
  - Added `format_layer_manifest(&bol_assets::PackManifest) -> String` helper with unit test asserting the exact format.
  - Malformed/invalid manifests fail during layer construction via the existing `ClientError::Assets` path, printing `asset pack error: ...` to stderr and exiting non-zero. `USAGE` and CLI flags/priority order unchanged.
- **Smoke coverage (`crates/bol-client/tests/run_smoke.rs`):**
  - Valid `--pack-dir` fixture now writes a valid `manifest.json` alongside `textures/terrain_texture.json`; asserts `2 file(s)` and the exact manifest log line, plus existing 11 fallback-tile behavior.
  - New malformed `manifest.json` fixture fails the run with `asset pack error:` and `JSON` in stderr.
  - New valid-JSON data-only manifest (no `resources` module) fails with `asset pack error:` and `resources` in stderr.
  - `--pack-file` synthetic STORE archive now includes a valid `manifest.json` and asserts `2 file(s)` + the archive manifest log line; existing layered/no-manifest/archive-error scenarios unchanged and passing.
- **Tests / counts:** `bol-assets` `29 -> 34` (5 new `pack_stack` tests: directory present/absent + metadata/entry count, invalid variants, archive present/absent/malformed/non-resource, metadata-only, symlink manifest escape); `bol-client` `25 -> 26` lib + `3` integration = `29`; `bol-render` 50 and `bol-mesh` 11 unchanged.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-assets/src/manifest.rs` | `PackManifest::parse_bytes` + byte/UTF-8/size assertions in existing test |
| `crates/bol-assets/src/pack_stack.rs` | `PackLayer.manifest`, `manifest()`, `with_loaded_manifest`, `from_archive -> Result`, updated docs/errors, 5 new tests |
| `crates/bol-client/src/app.rs` | Per-layer manifest log condition, `format_layer_manifest` helper + unit test |
| `crates/bol-client/tests/run_smoke.rs` | Manifest fixtures/assertions for `--pack-dir` and `--pack-file`, malformed/non-resource failure scenarios |
| `docs/project/task-registry.md` | `IMPL-023` row; `IMPL-022` merged PR #34; `IMPL-006` remaining refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-08`/`SYS-09` test counts + manifest loading/validation/logging description/limitations |
| `docs/research/evidence-ledger.md` | `EV-035` |
| `docs/research/open-unknowns.md` | `UNK-012` verification counts (after `IMPL-023`) |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No changes to `Cargo.toml`, `Cargo.lock`, dependencies, `bol-render`, `bol-mesh`, `bol-world`, `tools/layers.json`, or architecture docs.

## 3. Public API changed/added

```rust
// bol-assets::manifest
impl PackManifest {
    pub fn parse_bytes(raw: &[u8]) -> Result<Self>; // new
}

// bol-assets::pack_stack
impl PackLayer {
    pub fn manifest(&self) -> Option<&PackManifest>; // new
    pub fn from_archive(name: impl Into<String>, archive: PackArchive) -> Result<Self>; // was -> Self
    // from_dir / from_archive_bytes / from_archive_file now also surface manifest parse/validation errors
}
```

No new error variants; reuse `AssetError::{Json, InvalidManifest, UnsafePath, Io}`. `PackLayer` still derives `Debug`/`Clone` (`PackManifest` already did). In-tree only `pack_stack.rs` constructed layers internally; external callers of `PackLayer::from_archive` must now handle `Result`.

## 4. How to run

```bash
cargo test -p bol-assets --lib                                # 34 tests
cargo test -p bol-client --lib                                # 26 tests
DISPLAY=:0.0 cargo test -p bol-client --test run_smoke         # 3 integration tests (real window + CLI fixtures)
DISPLAY=:0.0 cargo test -p bol-render --all-targets            # 50 tests
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5          # hardware GL client smoke
DISPLAY=:0.0 cargo test --workspace
```

Manual manifest smoke (optional): create a temp dir with a valid resource-pack `manifest.json` + `textures/terrain_texture.json`, then run `cargo run -q -p bol-client -- --pack-dir <dir> --frames 2` and look for `bol-client: pack layer 1 manifest: "<name>" version=... (format_version=2, uuid=..., resources=true)`; malformed manifests exit non-zero with `asset pack error: ...`.

## 5. Verification (exact commands, all PASS)

```
cargo fmt --all -- --check                                                    -> PASS
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings      -> PASS
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                        -> PASS
  bol-render: 41 lib + 9 integration = 50
  bol-client: 26 lib + 3 integration = 29
  bol-assets: 34 lib
  bol-mesh: 11 lib
python3 tools/check_layers.py                                                 -> OK (15 crates verified)
python3 tools/check_public_tree.py                                            -> OK
DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5                         -> exit 0
  radeonsi hardware GL, atlas=(64, 64), meshes=27, frame 1 drew 18/27 (9 culled)
```

## 6. Runtime verification details (real GPU/window, not mocked)

- `run_smoke` spawns the built `bol-client` binary against temp package directories and synthetic STORE ZIP archives on `DISPLAY=:0.0`:
  - valid directory manifest (`BOL Smoke Pack`, `[1,2,3]`, format 2, resources module) logs `pack layer 1: dir "... " (2 file(s))` and `bol-client: pack layer 1 manifest: "BOL Smoke Pack" version=1.2.3 (format_version=2, uuid=11111111-1111-1111-1111-111111111111, resources=true)`, renders 2 frames, and reports `0 tile(s) from pack, 11 fallback tile(s)`;
  - malformed manifest (`{broken manifest`) and data-only manifest both exit non-zero with `asset pack error:` messages (`JSON` / `resources`);
  - `--pack-file` archive with manifest logs `"BOL Archive Pack" version=2.0.1 (format_version=2, uuid=33333333-3333-3333-3333-333333333333, resources=true)` and `2 file(s)`;
  - all pre-existing no-manifest/layered/archive-error scenarios still pass.
- `bol-assets` symlink manifest escape test (Unix) confirms a `manifest.json` symlink pointing outside the pack root is rejected at `from_dir` time with `AssetError::UnsafePath`.
- Full hardware GL smoke renders the existing `3x1x3` scene unchanged (27 buckets; 18 drawn / 9 culled).

## 7. Remaining limitations

- **Manifest scope:** manifest is optional and validated per layer only; the client does not auto-select, reorder, or filter packs by manifest metadata/version compatibility, and does not enforce `min_engine_version` against `1.21.50`/`1.21.51`. There is no packed/language/module asset validation beyond `format_version`, UUID shape, and presence of a `resources` module.
- **Assets:** fixed 4x4 atlas / 12 catalog entries (`0..=11`), per-face mapping only for `grass_block`, no biome tint, no models/animations/fonts/sounds, nearest filtering only.
- **Cutout mips (next task):** `generate_tile_mip_chain` still box-averages straight RGBA, so binary-alpha cutout tiles (e.g. `oak_leaves`) get semi-transparent averaged mips and transparent texel RGB can bleed into opaque averages (known limitation from `IMPL-021`).
- **Rendering/world:** translucent sorting per subchunk bucket only; fixed `3x1x3` demo grid, no streaming/LOD; no linear/anisotropic filtering; verified only on GL `radeonsi`, Vulkan not exercised.
- **Client CLI:** `--pack-dir`/`--pack-file` only; no config file/XDG integration for packs yet.

## 8. Known risks / constraints

- **`from_archive` is now fallible:** any new caller must handle `Result`; keep `from_archive_bytes`/`from_archive_file` errors including manifest failures.
- **Manifest presence is intentionally optional:** do not make `manifest.json` mandatory or existing packs/smoke fixtures break. A present manifest without a `resources` module is deliberately rejected; if data packs ever load through `PackLayer`, add an explicit pack-kind parameter rather than relaxing this silently.
- **Path safety:** manifest loading must continue to go through `read_bounded` (not direct `std::fs::read`) so canonical containment and symlink escape checks apply; the root `manifest.json` counts toward `MAX_PACK_LAYER_FILES` and `entry_count()`.
- **Size cap:** oversized manifests surface as `AssetError::Io` from the bounded read before `parse_bytes` sees them; `parse_bytes` still enforces `MAX_MANIFEST_JSON_BYTES` for direct callers.
- **Client log compatibility:** existing `pack layer N:` log line is unchanged and precedes the new manifest line; `run_smoke` asserts both `2 file(s)` and the full manifest line — keep format stable if editing `format_layer_manifest`.
- Keep `CARGO_BUILD_JOBS=2` (4 cores / ~4.8 GiB RAM host). One `EventLoop` per process for windowed integration tests.
- Stage only this task's files; check `git status`/`git log`/`git fetch origin` before pushing/merging because concurrent agents may push to `main`.

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-024`): Cutout-aware tile mipmap generation in `bol-render::atlas`.**

- **Why next:** `IMPL-021` added per-tile 5-level mipmaps, but `generate_tile_mip_chain` box-averages straight RGBA at every level. For binary-alpha cutout tiles (e.g. `minecraft:oak_leaves` fallback and pack leaf PNGs), averaging produces semi-transparent texels; the cutout shader discards sampled alpha `< 0.5` (`fs_cutout`), so distant foliage coverage shrinks/thickens unpredictably, and fully transparent texels (often RGB `0,0,0`) darken averaged opaque colors. This is the remaining known quality gap in the mip pipeline and is self-contained in `bol-render`.
- **Required behavior:**
  - In `crates/bol-render/src/atlas.rs`, keep `generate_tile_mip_chain(width, height, rgba) -> Result<Vec<(u32, u32, Vec<u8>)>, AtlasMipError>` signature and 5-level layout unchanged.
  - Classify each `16x16` base tile's alpha mode from level 0:
    - **opaque** (no texel with alpha `< 128`? or all alpha `== 255`) and **uniform-translucent** (e.g. water, all texels alpha `0xCC`/>= 128) keep the existing rounded 2x2 straight-RGBA box average byte-for-byte; this keeps `tile_mip_chain_averages_per_tile_without_cross_tile_bleed` / `tile_mip_chain_has_five_levels_and_halves_dimensions` expectations valid.
    - **cutout** tiles (contain both texels with alpha `< 128` and texels with alpha `>= 128`, e.g. leaves) generate mips with binary alpha `0`/`255` and RGB averaged only over opaque base texels, never bleeding transparent texel RGB into opaque averages.
  - Suggested exact-coverage approach: for each cutout tile and each destination texel at level `k` (`1..=4`), consider the `2^k x 2^k` block of level-0 texels it covers; count those with alpha `>= 128`; write alpha `255` iff opaque count `* 2 >= block_texels` (i.e. coverage `>= 50%`, matching the shader's `< 0.5` discard threshold), else alpha `0` with RGB `0,0,0`; when opaque, write rounded average RGB over the opaque level-0 texels in that block. (A 2x2-majority recursive variant is acceptable if tests below pass, but exact base-block coverage avoids recursive threshold bias; document the chosen rule.)
  - Do not change level 0 (`rgba.to_vec()`), the number of levels, cross-tile isolation, the atlas layout/slots, shader LOD math, or `textures` filtering.
- **Tests to add/update:**
  - Unit tests in `bol-render/src/atlas.rs`:
    - a cutout tile split opaque-red left half / transparent-right half (transparent texels arbitrary/black RGB) keeps left opaque red and right fully transparent (alpha 0/255, no semi-transparent texels) at every mip level, with no red darkening from transparent RGB;
    - a cutout tile with a sparse hole pattern (e.g. single transparent texel in an otherwise opaque block, or 1-of-4 transparent) yields binary alpha at all levels and correct 50% majority/coverage behavior at the coarsest level;
    - fallback `oak_leaves` tile's generated chain (from `fallback_atlas_rgba()`) has only alpha `0`/`255` at every level and still contains both values at intermediate levels (e.g. level 1/2);
    - water (`alpha 0xCC`) and opaque tiles' mip bytes are unchanged versus the existing box filter (existing tests + explicit water translucency preservation check).
  - Real-window: ensure existing `DISPLAY=:0.0 cargo test -p bol-render --test atlas_mipmaps` still passes (checker opaque tile behavior unchanged); if practical, add a cutout scenario to `atlas_mipmaps` or a new per-process test proving a minified cutout tile rendered through the Cutout pipeline shows the expected hole/background coverage on `DISPLAY=:0.0` (do not break the one-`EventLoop`-per-process rule). At minimum run `atlas_mipmaps`, `material_passes`, `pack_atlas`, `renderer_atlas`, `translucent_sort`.
  - Update counts (`bol-render` lib tests grow from 41; integration may stay 9 or grow if a new test binary is added).
- **Docs sync:** add `IMPL-024` row to `docs/project/task-registry.md`, refresh `IMPL-006` remaining wording (drop/average-mip cutout limitation; keep fixed 4x4 atlas, no biome tint, etc.), update `docs/compatibility/parity-matrix.md` `SYS-08` counts/description and `SYS-09` if test counts change, append `EV-036` to `docs/research/evidence-ledger.md`, update `UNK-012` counts, rewrite `HANDOVER.md`, append `PROGRESS.md`.
- **Do not:** change atlas slot layout/indices (`0..=11`), per-face grass layers, upright V mapping, pack manifest loading behavior, public `generate_tile_mip_chain` signature, or dependencies; do not remove the existing straight-RGBA averaging for opaque/translucent-uniform tiles.
- **Gates:** `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace`; `python3 tools/check_layers.py`; `python3 tools/check_public_tree.py`; `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5`.

## 10. Git state

- Branch `feat/wave20-pack-manifest` created from `main@4d8d2a6` (Wave 19 `IMPL-022` merged via PR #34; `main == origin/main` at branch start).
- Working tree contains the `IMPL-023` code + tests + docs to commit: `crates/bol-assets/src/{manifest.rs,pack_stack.rs}`, `crates/bol-client/src/app.rs`, `crates/bol-client/tests/run_smoke.rs`, `docs/project/task-registry.md`, `docs/compatibility/parity-matrix.md`, `docs/research/evidence-ledger.md`, `docs/research/open-unknowns.md`, `HANDOVER.md`, `PROGRESS.md`.
- Next steps: re-run full gates if any further edits, stage only these files, commit on `feat/wave20-pack-manifest`, push, open PR against `main`, watch `gh pr checks <N> --watch --interval 15`, merge with `gh pr merge <N> --merge --delete-branch`, sync `main` (`git checkout main && git pull --ff-only origin main`), verify `main == origin/main`, then start `IMPL-024` on a fresh branch. Watch for concurrent agent pushes/PRs before merging; never run destructive git commands.
