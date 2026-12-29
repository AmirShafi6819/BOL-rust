# HANDOVER — Wave 21: Per-Face Biome Tint Overrides + Clean-room Tint Palettes (`IMPL-024`)

**Date:** 2026-12-29
**Branch / PR:** `arena/ada16544-bol-rust` (this PR, TBD)
**Scope:** biome tint now resolves per emitted face: `bol-mesh::mesher::BlockRenderInfo` gains optional per-face tint overrides (`FLAG_TINTED` and the tint RGB are packed per quad), `bol-client::demo_scene` documents a clean-room tint palette and wires it through the resolver (tinted grass top only; tinted leaves/water), and a real-window test proves the tint multiplies on screen. Built directly on top of the merged `IMPL-022` per-face tile work (PR #34: `face_texture_layers: [u16; 6]`, `texture_layer_for_face`, upright side V) — tiles are untouched this wave; the 12-byte `PackedChunkVertex` layout, material passes, blend states, atlas grid, pack/archive formats, and the shader are unchanged. No new dependencies; no `bol-assets` change.

## 1. What was implemented

- **`bol-mesh` per-face tints (`crates/bol-mesh/src/mesher.rs`):**
  - `FaceTintSpec { tint_rgb, tinted }` + `FaceTintOverrides { top, bottom, sides: Option<FaceTintSpec> }` (`Default` = no overrides); `BlockRenderInfo` gains `pub face_tint_overrides` and `tint_for_face(face) -> FaceTintSpec` (override when present, else the block-level `tint_rgb`/`tinted` — so `uniform(...)` tinted blocks like the mesh-test water behave exactly as before).
  - The quad loop now sets `FLAG_TINTED` and packs `tint_rgb` **per emitted face** (the block-level pre-loop tinted flag was removed; cutout/translucent pass flags remain block-level; `IMPL-022`'s per-face tile selection and face-pair translucent cull are untouched).
- **Client clean-room palette (`crates/bol-client/src/demo_scene.rs`):**
  - Documented constants `GRASS_TINT_RGB = [124, 189, 107]`, `LEAVES_TINT_RGB = [96, 160, 84]`, `WATER_TINT_RGB = [44, 110, 200]` (matches the existing bol-mesh test water color).
  - `resolve_block`: grass block -> tinted TOP face only (top override; the side turf band and dirt tiles are pre-colored, so sides/bottom stay untinted white); `minecraft:oak_leaves` -> block-level green tint (cutout); `minecraft:water` -> block-level blue tint (translucent); all other blocks unchanged.
  - The WGSL shader needed **no change**: `lit = sampled.rgb * in.tint * max(in.light, 0.05)` (survived the `IMPL-022` upright-V edit unchanged).
- **Tests:** bol-mesh per-face tint mesher test (one palette entry -> tinted green top quad with `FLAG_TINTED`, untinted white sides/bottom, tiles unchanged) + block-level tint regression test (water tints every face, 11 -> 13); bol-client per-face tint resolver test (`tint_for_face` on grass/leaves/water/stone, 25 -> 26 unit); new real-window `crates/bol-render/tests/per_face_tint.rs` (see §6, 9 -> 10 integration binaries).

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-mesh/src/mesher.rs` | `FaceTintSpec`/`FaceTintOverrides`, `face_tint_overrides` field, `tint_for_face`, per-face tint packing, 2 tests |
| `crates/bol-client/src/demo_scene.rs` | Tint constants, grass-top-only tint via override, leaves/water block tints, resolver test updates + tint test |
| `crates/bol-render/tests/per_face_tint.rs` | New per-process real-window tint proof |
| `docs/project/task-registry.md` | `IMPL-024` row; `IMPL-006` implemented-list refresh |
| `docs/compatibility/parity-matrix.md` | `SYS-08`/`SYS-09` tint status + test counts |
| `docs/research/evidence-ledger.md` | `EV-035` on-screen tint facts |
| `docs/research/open-unknowns.md` | `UNK-012` test-count refresh |
| `PROGRESS.md`, `HANDOVER.md` | Wave 21 status/next-task sync |

## 3. Public API changed/added

```rust
bol_mesh::mesher::{
    FaceTintSpec { tint_rgb: [u8; 3], tinted: bool },
    FaceTintOverrides { top: Option<FaceTintSpec>, bottom: Option<FaceTintSpec>, sides: Option<FaceTintSpec> }, // Default
    BlockRenderInfo { face_tint_overrides: FaceTintOverrides, .. },  // new field
    BlockRenderInfo::tint_for_face(&self, face: Face) -> FaceTintSpec, // new method
}
bol_client::demo_scene::{GRASS_TINT_RGB, LEAVES_TINT_RGB, WATER_TINT_RGB} // new consts
```

**Breaking for constructors:** struct literals of `BlockRenderInfo` must add `face_tint_overrides` (in-tree: the two bol-mesh test literals; `uniform()`/`AIR` construct it internally). Supplying `FaceTintOverrides::default()` preserves the previous block-level-tint behavior exactly.

## 4. How to run

```bash
cargo run -p bol-client -- --frames 5        # demo grid now renders tinted grass tops,
                                             # tinted leaves and water
cargo test -p bol-mesh                        # per-face tint mesher tests
cargo test -p bol-client                      # tint resolver test
cargo test -p bol-render --test per_face_tint # real-window tint proof (needs display)
```

## 5. Verification (exact commands)

```
cargo fmt --all -- --check                                                     -> PASS (CI)
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings       -> PASS (CI)
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace                         -> PASS (CI/GPU hosts)
  bol-mesh:   11 -> 13 (per-face tint mesher test + block-level tint regression test)
  bol-client: 25 -> 26 unit (biome-tint resolver test) + 3 integration = 29
  bol-render: 41 lib (unchanged) + 10 integration binaries (new per_face_tint) = 51
  bol-assets: 29 (unchanged this wave)
python3 tools/check_layers.py                                                  -> OK (15 crates; no new edge)
python3 tools/check_public_tree.py                                             -> OK
```

Dev-sandbox gates for this wave were `check_layers.py`/`check_public_tree.py` + rustc parse (lib AND `--test`, so `cfg(test)` modules are compiled) + <= 100-col checks on every touched file (the sandbox cannot fetch crates.io; fmt/clippy/`cargo test` run on the PR's CI runners; windowed tests skip headless CI and run on GPU/display hosts).

## 6. Runtime verification notes (real GPU/window, not mocked)

- `crates/bol-render/tests/per_face_tint.rs` (one `EventLoop` per process, `with_any_thread` test-only, skips headless): a synthetic pack provides a **pure white** `grass_top` PNG and a **pure red** `grass_side` PNG; the atlas is built via `build_pack_atlas_from_dir` (asserting both catalog entries resolve through the pack: `["minecraft:grass_block", "minecraft:grass_block_side"]`) and uploaded once.
- The rendered mesh hand-packs two quads with the mesher's exact corner order/flags: top quad = tile 4 + `FLAG_TINTED` + `[124, 189, 107]`; south quad = tile 11, white tint, untinted.
- Camera straight above (`pitch = -90°`): the center pixel must be green-dominant (`g > r+20`, `r > b+10`) — the white tile multiplied by the green tint — and must not be red (proves the top face does not sample the side tile).
- Camera at the horizon (`pitch = 0`): the center pixel must be pure red — the untinted side tile — and must not be green (proves the tint does not leak to side faces). Same uploaded mesh + atlas for both views; only the camera moves. The `IMPL-022` upright-V mapping does not affect solid-color probes.

## 7. Remaining limitations

- **Tints are clean-room constants, not biome-driven:** packs cannot express tints in `terrain_texture.json`; real biome tinting needs bol-world biome data (Data3D is in flight in PR #37, porting #25).
- **Per-face tint overrides are unit-tested on top + south faces and window-verified on those two views** (bottom-face tinting would exercise the same code path).
- Per-face mapping/tint only for `grass_block` (+ block-level tints for leaves/water); all other blocks uniform (catalog is fixed 4x4/12 entries).
- **No `.mcpack` manifest-driven priority/validation** (PR #36 in flight), no encrypted/ZIP64 archives, no HD tiles/anisotropic filtering (nearest mip filtering only), **no world streaming/dynamic chunk loading, no per-triangle translucent sort** (unchanged).

## 8. Known risks / constraints

- `BlockRenderInfo` literal constructors break (add `face_tint_overrides`); in-tree constructors updated.
- If PR #36 (manifest validation) or #37 (Data3D) merges mid-wave, expect textual conflicts in `UNK-012`/parity counts and registry — rebase and re-run gates.
- One `EventLoop` per process (`EV-022`) still governs windowed tests; evidence `EV-024`/`EV-025`/`EV-027`–`EV-035` remain applicable.
- Host has 4 cores / ~4.8 GiB: keep `CARGO_BUILD_JOBS=2`; the dev sandbox cannot reach crates.io (build on CI/GPU hosts).

## 9. Exact next implementation task for the successor agent

**Task (`IMPL-025`): World streaming — camera-radius chunk load/unload with a bounded worker (`bol-client` + `bol-render`).**

- **Why next:** the demo scene is a fixed `3x1x3` grid (`IMPL-016`/`IMPL-019`); the long-standing "no world streaming" gap blocks everything gameplay-sized. Everything needed exists: neighbor-aware meshing with per-face tiles/tints (`IMPL-022`/`IMPL-024`), per-frame frustum culling with drawn/culled stats, placed-subchunk upload, and tinted demo content to stream.
- **Where:** `crates/bol-client/src/streaming.rs` (new module), `crates/bol-client/src/app.rs` (per-frame budget + unload), `crates/bol-render/src/renderer.rs` (add mesh removal/placement bookkeeping if absent — check the API first), `crates/bol-client/src/demo_scene.rs` (procedural content generator parameterized by subchunk origin), docs/tests.
- **Concrete scope:**
  1. Deterministic `generate_subchunk_content(origin) -> PalettedStorage` extending the demo generator (grass/dirt/stone strata with per-face tiles + tints, leaf canopy, water pond, bedrock floor); no proprietary assets.
  2. A `std::thread` + bounded `std::sync::mpsc` worker (NO async per ADR-0002): camera-radius ring set (load radius 2 subchunks, unload radius 3 hysteresis) of `mesh_subchunk` jobs with real neighbor storages passed to the worker (or re-meshed on the main thread when a neighbor arrives later — keep cross-boundary face culling correct; document the chosen strategy).
  3. Per-frame budget: apply at most N completed meshes per frame, remove meshes outside the unload radius (add a renderer removal API if needed), log `streamed: +X/-Y (loaded Z)` on changes.
  4. Real-window/client-spawn test: move the camera across several subchunk widths and assert new subchunks appear, subchunks beyond the unload radius disappear, no panic when the queue saturates, and per-frame work stays bounded/deterministic.
  5. Docs: registry `IMPL-025` + `IMPL-006` refresh; parity `SYS-08`; evidence next `EV-036` (check the ledger first); `UNK-012`; `PROGRESS.md`; `HANDOVER.md` (candidates after: manifest-driven priority follow-ups from PR #36 review, HD tiles + mipmap LOD tuning, gameplay movement/collision).
- **Do not:** use async/`tokio` (ADR-0002), change the 12-byte vertex layout or material passes, add workspace deps without `tools/layers.json` + workspace docs, bundle proprietary assets, or break the frustum-culling contract (`IMPL-016`).
- **Alternate quick win** if streaming review stalls: HD source tiles + mip-aware atlas sampling polish on top of `IMPL-021` (small, `bol-assets` + `bol-render` only).

## 10. Git state

- Branch `arena/ada16544-bol-rust` rebased onto `4d8d2a6` (PR #34 merge = IMPL-022 per-face tiles; #33 = IMPL-021 mipmaps; #31 = IMPL-020 layered packs). This PR: per-face tint overrides + tint palettes (IMPL-024); merge after checks pass.
- History: #34 (IMPL-022 per-face tiles) -> #33 (IMPL-021 mipmaps) -> #31 (IMPL-020 layered packs) -> #29 (IMPL-019 neighbor meshing) -> #28/#27/#24/#22/#19/#18 (earlier waves). Open elsewhere: #36 (IMPL-023 pack manifest validation), #37 (Data3D port of #25), #23 (client capture/benchmark), #21 (protocol packets).
- Race note (eighth this project): PR #34 landed IMPL-022 while this session's PR #35 covering the same task was open; #35 was closed as superseded and the tint delta re-delivered as this PR. Always `git fetch origin main` + `gh pr list` before starting a task, and re-verify mergeability before pushing.
