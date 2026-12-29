# HANDOVER — Wave 19: Per-Face Block Mapping + Biome Tint Palettes (`IMPL-022`)

**Date:** 2026-12-29
**Branch / PR:** `arena/ada16544-bol-rust` (this PR, TBD)
**Scope:** per-face texture/tint resolution in the mesher (one palette entry now renders different tiles and tints per face), a documented clean-room biome tint palette wired through `demo_scene::resolve_block`, an 11th catalog alias row (`minecraft:grass_side` -> slot 11) so packs can supply the face tile through the layered `PackStack`, and a real-window test proving tint + per-face tiles reach the screen. The 12-byte `PackedChunkVertex` layout, the WGSL shader (`sampled.rgb * in.tint` already existed), material passes, blend states, and the atlas grid (`4x4`, 12 of 16 slots cataloged) are unchanged. No new dependencies.

## 1. What was implemented

- **`bol-mesh` per-face render specs (`crates/bol-mesh/src/mesher.rs`):**
  - New `FaceRenderSpec { texture_layer, tint_rgb, tinted }` and `FaceRenderOverrides { top, bottom, sides: Option<FaceRenderSpec> }` (`sides` covers all four horizontal faces); both `Debug/Clone/Copy/PartialEq/Eq`, overrides `Default` (no overrides).
  - `BlockRenderInfo` gains `pub face_overrides: FaceRenderOverrides` and `face_spec(face) -> FaceRenderSpec` (override when present, otherwise the block's base `texture_layer`/`tint_rgb`/`tinted`). `BlockRenderInfo::AIR` unchanged semantically.
  - The quad loop now resolves `info.face_spec(face)` per emitted quad, packs `spec.texture_layer`/`spec.tint_rgb`, and sets `FLAG_TINTED` per face. Pass flags (cutout/translucent) stay block-level; the translucent same-tile face cull still compares base `texture_layer`s (block-level material identity), documented in the row.
  - `PackedChunkVertex` stays 12 bytes (`word1` already carried per-vertex layer+flags, `word2` tint) — this wave is purely resolver-side.
- **Client clean-room palette + per-face grass (`crates/bol-client/src/demo_scene.rs`):**
  - Documented constants `GRASS_TINT_RGB = [124, 189, 107]`, `LEAVES_TINT_RGB = [96, 160, 84]`, `WATER_TINT_RGB = [44, 110, 200]` (matches the existing bol-mesh test water color).
  - `resolve_block`: `minecraft:grass_block` -> tinted grass top (base tile 4), `minecraft:grass_side` band tile (slot 11) on the four sides, plain dirt (slot 3) below, tint only on top (the side band and dirt tiles are pre-colored); `minecraft:oak_leaves` -> tinted green cutout; `minecraft:water` -> tinted translucent. All other blocks unchanged (white, untinted).
  - The WGSL shader needed **no change**: `lit = sampled.rgb * in.tint * max(in.light, 0.05)` already multiplies the per-vertex tint.
- **`bol-assets` face tile in the catalog (`crates/bol-assets/src/pack_atlas.rs`, `fallback.rs`):**
  - `PACK_ATLAS_BLOCK_ALIASES` grows to 11 entries: `("minecraft:grass_side", 11, ["grass_side", "grass_block_side"])`, so a pack's face tile resolves through the layered stack with the same priority/caps/fallback-reason semantics as every other catalog row.
  - `generate_fallback_tile("minecraft:grass_side")`: clean-room dirt body with a deterministic green top band (rows 0..3 always, row 4 dithered) so the side face reads correctly without any tint.
- **`bol-render` slot 11 (`crates/bol-render/src/atlas.rs`):**
  - `TILE_GRASS_SIDE = 11` + `("minecraft:grass_side", TILE_GRASS_SIDE)` in `FALLBACK_TILE_BLOCKS`; the fallback atlas blits the grass-side tile at slot 11 (col 3, row 2); slots 12..=15 stay the missing-texture checkerboard.
- **Tests:** `bol-mesh` per-face mesher test (top/sides/bottom quads assert layer+tint+flags from one palette entry); `bol-client` per-face grass resolver test; `bol-assets` pack-provided vs clean-room-fallback grass-side atlas tests; real-window `crates/bol-render/tests/per_face_tint.rs` (see §6). Updated count assertions for the 11-entry catalog (`fallback_tile_count` 8/9/10 -> 9/10/11; smoke log counts 10 -> 11 fallback tiles).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-mesh/src/mesher.rs` | `FaceRenderSpec`/`FaceRenderOverrides`, `face_overrides` field, `face_spec`, per-face quad packing, per-face test |
| `crates/bol-client/src/demo_scene.rs` | Tint constants, per-face grass mapping, resolver test, test literal updates |
| `crates/bol-assets/src/pack_atlas.rs` | 11th alias row, grass-side pack/fallback tests, count updates |
| `crates/bol-assets/src/fallback.rs` | Clean-room grass-side tile + test |
| `crates/bol-render/src/atlas.rs` | `TILE_GRASS_SIDE`, fallback table row, slot-11 atlas test |
| `crates/bol-render/tests/pack_atlas.rs` | `fallback_tile_count` 9 -> 10 (11-entry catalog) |
| `crates/bol-client/tests/run_smoke.rs` | Fallback tile counts 10 -> 11 in three smoke assertions |
| `crates/bol-render/tests/per_face_tint.rs` | New per-process real-window per-face + tint test |
| `docs/project/task-registry.md` | `IMPL-022` row; `IMPL-006` implemented-list refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-08`/`SYS-09` per-face + tint status + test counts |
| `docs/research/evidence-ledger.md` | `EV-034` per-face/tint on-screen facts |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Wave 19 status/next-task sync |

## 3. Public API changed/added

```rust
bol_mesh::mesher::{
    FaceRenderSpec { texture_layer: u16, tint_rgb: [u8; 3], tinted: bool },
    FaceRenderOverrides { top: Option<FaceRenderSpec>, bottom: Option<FaceRenderSpec>, sides: Option<FaceRenderSpec> }, // Default
    BlockRenderInfo { face_overrides: FaceRenderOverrides, .. },       // new field
    BlockRenderInfo::face_spec(&self, face: Face) -> FaceRenderSpec,   // new method
}
bol_render::atlas::TILE_GRASS_SIDE: u16 = 11                            // new const
bol_client::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB} // new consts
```

**Breaking for constructors:** struct literals of `BlockRenderInfo` must add `face_overrides` (all in-tree constructors updated: `BlockRenderInfo::AIR`, bol-mesh tests, `demo_scene` + its tests). `BlockRenderInfo::face_overrides` defaults to no overrides, so behavior of previously-written resolvers is unchanged once the field is supplied.

## 4. How to run

```bash
cargo run -p bol-client -- --frames 5        # demo grid now renders tinted grass tops,
                                             # grass-side band tiles, tinted leaves/water
cargo test -p bol-mesh                        # per-face mesher test
cargo test -p bol-assets                      # grass-side catalog/fallback tests
cargo test -p bol-render --test per_face_tint # real-window tint + per-face proof (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI/GPU hosts)
  bol-mesh:   8 -> 9 (per-face override mesher test)
  bol-assets: 27 -> 29 (grass-side catalog row + fallback tile tests)
  bol-render: 41 lib -> 42 (slot-11 atlas test); 9 -> 10 integration binaries (per_face_tint) = 52
              (cumulative with the merged IMPL-021 mipmap wave: 41 lib incl. 5 mip tests)
  bol-client: 24 unit -> 25 (per-face grass resolver) + 3 integration = 28
python3 tools/check_layers.py                                                  -> OK (15 crates; no new edge)
python3 tools/check_public_tree.py                                             -> OK
```

Dev-sandbox gates for this wave were `check_layers.py`/`check_public_tree.py` + rustc parse + <= 100-col checks on every touched file (the sandbox cannot fetch crates.io, so fmt/clippy/`cargo test` run on the PR's CI runners; windowed tests skip on headless CI and run on GPU/display hosts).

## 6. Runtime verification notes (real GPU/window, not mocked)

- `crates/bol-render/tests/per_face_tint.rs` (one `EventLoop` per process, `with_any_thread` test-only, skips headless): a synthetic pack provides a **pure white** `grass_top` PNG and a **pure red** `grass_side` PNG; the atlas is built via `build_pack_atlas_from_dir` (asserting both catalog entries resolve through the pack) and uploaded once.
- The rendered mesh hand-packs two quads with the mesher's exact corner order/flags: top quad = tile 4 + `FLAG_TINTED` + `[124, 189, 107]`; south quad = tile 11, white tint, untinted.
- Camera straight above (`pitch = -90°`): the center pixel must be green-dominant (`g > r+20`, `r > b+10`) — the white tile multiplied by the green tint — and must not be red (proves the top face does not sample the side tile).
- Camera at the horizon (`pitch = 0`): the center pixel must be pure red — the untinted side tile — and must not be green (proves the tint does not leak to side faces). Same uploaded mesh + atlas for both views; only the camera moves.
- The tint math rides the pre-existing `sampled.rgb * in.tint` shader path (`IMPL-014`), so no shader edit was needed and `material_passes` expectations are untouched.

## 7. Remaining limitations

- **Tints are clean-room constants, not biome-driven:** packs cannot express tints in `terrain_texture.json`; real biome tinting needs bol-world biome data (Data3D is in flight in PR #25).
- **Alias table still fixed:** 11 catalog entries on a fixed 4x4 grid (12 of 16 slots used); no pack-manifest/priority JSON (priority remains CLI flag order).
- **Bottom-face tint/mapping is unit-tested but not window-verified** (the two window scenarios view top and south faces only).
- **No `.mcpack` sub-pack/manifest validation, no encrypted/ZIP64 archives, no HD tiles/anisotropic filtering** (a tile-safe 5-level mipmap chain + explicit shader LOD landed in `IMPL-021`/PR #33; HD source tiles + mipmap LOD tuning remain future), **no world streaming/dynamic chunk loading, no per-triangle translucent sort** (unchanged).

## 8. Known risks / constraints

- `BlockRenderInfo` literal constructors break (add `face_overrides`); the binary and in-tree tests are the only constructors and are updated.
- PR #33 (IMPL-021 mipmaps: `generate_tile_mip_chain` per-tile 5-level pyramid, `upload_rgba8_mipmapped`, explicit shader LOD via `textureSampleLevel`, real-window `atlas_mipmaps.rs`) merged as `93f2d96` mid-wave; this branch was rebased onto it (atlas.rs keeps both test sets; UNK-012/SYS-08 counts combined: bol-render 50/50 -> 52/52).
- One `EventLoop` per process (`EV-022`) still governs windowed tests; evidence `EV-024`/`EV-025`/`EV-027`–`EV-034` remain applicable.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`; the dev sandbox cannot reach crates.io (build on CI/GPU hosts).

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-023`): World streaming — camera-radius chunk load/unload with a bounded worker (`bol-client` + `bol-render`).**

- **Why next:** the demo scene is a fixed `3x1x3` grid (`IMPL-016`/`IMPL-019`); the long-standing "no world streaming" gap blocks everything gameplay-sized. Everything needed exists: neighbor-aware meshing, per-frame frustum culling with drawn/culled stats, placed-subchunk upload, and per-face tinted demo content to stream.
- **Where:** `crates/bol-client/src/streaming.rs` (new module), `crates/bol-client/src/app.rs` (wire per-frame budget + unload), `crates/bol-render/src/renderer.rs` (add `remove_subchunk_mesh`/placement bookkeeping if absent — check current API first), `crates/bol-client/src/demo_scene.rs` (procedural content generator parameterized by subchunk origin), docs/tests.
- **Concrete scope:**
  1. A deterministic `generate_subchunk_content(origin) -> PalettedStorage` extending the existing demo generator (grass/dirt/stone strata, leaf canopy, water pond, bedrock floor) so every streamed cell looks right; no proprietary assets.
  2. A `std::thread` + bounded `std::sync::mpsc` worker (NO async per ADR-0002; bounded queue so the main thread never queues unbounded work): camera-radius ring set (e.g. load radius 2 subchunks, unload radius 3 hysteresis) of `mesh_subchunk` jobs with real neighbor storages passed to the worker (or re-meshed on the main thread when a neighbor arrives later — keep cross-boundary face culling correct; document the chosen strategy).
  3. Per-frame budget: apply at most N completed meshes per frame (upload via `upload_subchunk_meshes_placed` path or per-mesh `upload_subchunk_mesh_at`), remove meshes outside the unload radius (add a renderer removal API if needed), and log `streamed: +X/-Y (loaded Z)` on changes.
  4. Real-window test `crates/bol-render/tests/` or client-side spawn smoke: move the camera across several subchunk widths and assert (a) new subchunks appear (drawn-bucket count grows), (b) subchunks behind the unload radius disappear, (c) no panic when the queue is saturated, (d) the whole pipeline stays deterministic/synchronous per frame.
  5. Docs: registry `IMPL-023` + `IMPL-006` refresh; parity `SYS-08`; evidence next `EV-035` (check the ledger first — PR #33 may take EV-033); `UNK-012`; `PROGRESS.md`; `HANDOVER.md` (candidates after: pack-manifest priority JSON, HD tiles + mipmap LOD tuning after #33, gameplay movement/collision).
- **Do not:** use async/`tokio` (ADR-0002), change the 12-byte vertex layout or material passes, add workspace deps without `tools/layers.json` + workspace docs, bundle proprietary assets, or break the frustum-culling contract from `IMPL-016`.
- **Alternate quick win** if streaming review stalls: pack-manifest-driven pack priority/validation (`pack_manifest.json` -> ordered `PackStack` construction with validation errors) — small, self-contained, `bol-assets` + client flags only.

## 10. Git state

- Branch `arena/ada16544-bol-rust` rebased onto `93f2d96` (PR #33 merge = IMPL-021 mipmaps; PR #31 = canonical IMPL-020). This PR: per-face mapping + tint palettes (IMPL-022); merge after checks pass.
- History: #33 (IMPL-021 mipmaps) -> #31 (IMPL-020 layered packs) -> #29 (IMPL-019 neighbor meshing) -> #28 (IMPL-018 translucent sort) -> #27 (IMPL-017 pack atlas) -> #24 (IMPL-016 frustum culling) -> #22/#19/#18 (earlier waves). Open elsewhere: #25 (bol-world Data3D), #23 (client capture/benchmark), #21 (protocol packets).
- Race note (seventh this project): PR #31 landed IMPL-020 while this session's duplicate PR #32 was open; #32 was closed as superseded and the branch reset to the new main. Always `git fetch origin main` + `gh pr list` before starting a task, and re-verify the base before opening a PR.
