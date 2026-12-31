# Progress Log

## 2026-12-31 — M2-014: bounded local block/sky lighting + emissive mapping (merged PR #94, `6891632`)

- **Branch/verify:** `feat/m2-014-local-lighting` from `main@da67c5e`; full 11-stage `tools/verify.sh` passed in 345s (`/tmp/opencode/verify-m2-014.log`): 488 workspace tests passed (5 ignored local, 0 failed) + 70 storage tests; hardware-GL 5-frame smoke passed; fmt/clippy clean.
- **Solver (`bol-mesh::lighting`):** bounded `16^3` `SubChunkLighting` over subchunk + 6 neighbor storages; block light seeds own emitters and touching neighbor boundary emitters at `emission - 1`, cardinal BFS attenuates 1/block through non-opaque layers (opaque blocks propagation but still emits); sky light top-down column scan with `neighbors.up` occlusion, 15 direct, scattered BFS 1/block; missing neighbors/top = open sky. +6 tests (34 mesh total).
- **Mesher (`bol-mesh::mesher`):** writes real `(block_light, sky_light)` into all cube/cross/box/fence/pane vertices; face sample = own + adjacent cell (outside = `(0,15)` unless immediate cardinal neighbor opaque -> `(0,0)`; own emission maxed in).
- **Emissive table (`bol-client::block_registry`):** clean-room state-aware `emissive_light_for` for torches/lanterns/fire/lava/glowstone/froglights/campfires/candles/candle cakes/glow lichen/sea pickles/copper bulbs/respawn anchors/enchanting/brewing/portals/sculk sensors/etc.; +1 test; +1 `server_scene` lava/roof vertex-light test; `bol-client` lib 112 passed / 4 ignored.
- **GPU test:** `renderer_api` extended capture asserts `(0,0)` dark and `(15,0)`/`(0,15)` match full light.
- **Merge/post-merge verify:** PR #94 CI all green (build 4m43s + both checks); merged as `6891632`; post-merge full 11-stage `tools/verify.sh` on `main` passed in 594s (`/tmp/opencode/verify-main-post-94.log`, 488 workspace tests / 5 ignored local + 70 storage; hardware-GL smoke passed).
- **Docs/evidence:** task-registry `M2-014` (`INTEGRATED`, PR #94), `EV-077`, parity `SYS-08`/`SYS-09`, roadmap/README/HANDOVER; docs sync PR next.
- **Limitations / next:** bounded per-subchunk solver (not full cross-chunk light engine), uniform 1/block attenuation (no water extra), neighbor-edge local approximations, no colored light/day-night, emission values are clean-room public mechanics; no official-client comparison. Next: dense-scene upload pacing (`RSK-010`) or sky time-of-day.

## 2026-12-31 — M2-013: `liquid_depth` water/lava surfaces, lava tile, and fluid face culling (merged PR #92, `b1ac10d`)

- **Branch/verify:** `feat/m2-013-liquid-geometry` (`f280cf6`) from `main@75edfc8`; full 11-stage `tools/verify.sh` passed in 179s (`/tmp/opencode/verify-m2-013.log`): 480 workspace tests passed (5 ignored local, 0 failed) + 70 storage tests; hardware-GL 5-frame smoke passed; fmt/clippy clean. PR #92 opened.
- **Geometry (`bol-client::block_registry`):** `water`/`flowing_water`/`lava`/`flowing_lava` resolve to a single full-footprint `Boxes` column from `liquid_depth`: falling bit `0x8` or level `0` -> 16/16, levels `1..=7` -> `16 - 2*level` (14..2), full-tile UV crop `(0,0)`. Water stays Translucent+biome-tinted; lava Opaque+untinted with fallback tile `minecraft:lava`.
- **Lava tile/atlas (`bol-assets`/`bol-render`):** opaque orange `minecraft:lava` fallback tile; `TILE_LAVA = 12` (`FALLBACK_TILE_BLOCKS` 11 -> 12); pack atlas slot 12 aliases `lava`/`still_lava`/`lava_still`/`flowing_lava` (11 -> 12 table); fallback counts updated (no-pack 12 fallback, 1 pack + 11 fallback).
- **Mesher (`bol-mesh`):** `emit_box_model` culls boundary faces between adjacent/stacked full-column `Boxes` with same layer and touching-face texture when the neighbor covers the face interval; opaque cube culling unchanged; +2 tests (adjacent/stacked internal culling, mixed-height/other-material strips + full-tile UV; 28 total).
- **Tests:** +1 `bol-assets` fallback test (57 lib, 1 ignored local), +2 `bol-mesh` (28), +2 `bol-client` lib (110 passed, 4 ignored incl. new local all-64-liquid-state resolution check), extended atlas/pack/smoke counts; `bol-render` 48 lib + 10 integration.
- **Merge/post-merge verify:** PR #92 CI all green (build 4m53s + both checks); merged as `b1ac10d`; post-merge full 11-stage `tools/verify.sh` on `main` passed in 450s (`/tmp/opencode/verify-main-post-92.log`, 480 workspace tests / 5 ignored local + 70 storage tests; `bol-assets` 57/1 ignored, `bol-client` lib 110/4 ignored, `bol-mesh` 28, `bol-render` 48 lib + 10 integration; hardware-GL smoke passed).
- **Docs/evidence:** `EV-076`, task-registry `M2-013` (`INTEGRATED`, merged PR #92, `b1ac10d`), parity `SYS-08`/`SYS-09`, roadmap/README/HANDOVER; docs sync PR next.
- **Limitations / next:** clean-room `2/16`-per-level height approximation without neighbor/corner height blending, flow-direction UVs, animated fluid frames, or fluid simulation; taller column keeps full side quad against shorter neighbor; lava emission/lighting pending. Next: lighting.

## 2026-12-31 — M2-012: chunk-biome-driven grass/foliage/water tint (merged PR #90, `344a844`)

- **Merged/verified:** PR #90 CI all green (build 4m43s + checks); merged as `344a844`. Branch full 11-stage `tools/verify.sh` passed in 187s (`/tmp/opencode/verify-m2-012.log`); post-merge full 11-stage verify on `main` passed in 301s (`/tmp/opencode/verify-main-post-90.log`, 475 workspace tests / 4 ignored local + 70 storage tests).
- **Mesher (`bol-mesh`):** added `mesh_subchunk_with_tint(storage, neighbors, resolve, tint_at)`; hook runs once per non-air center block with palette entry, local `[x,y,z]` (`0..16`), and base `BlockRenderInfo`, returning the descriptor used for quads; culling/AO keep `resolve`; `mesh_subchunk` delegates with identity hook. +1 test (26 total).
- **Biome palette (`bol-client::biome_tint`):** clean-room `BiomeColors { grass, foliage, water }` swatches for common legacy Bedrock biome IDs (`0..=44`, `48..=49`) with `DEFAULT_BIOME_COLORS` = existing `IMPL-037` constants for plains/unknown/absent `Data3D`. +2 tests.
- **Registry/scene (`bol-client`):** `BlockVisuals` holds parallel `BiomeTintKind`; `apply_biome_tint` retints grass top override, leaves, water only. `server_scene::mesh_scene_candidate` uses `Data3D::biome(local_x, sy*16+local_y, local_z)` -> `biome_colors` -> `apply_biome_tint`. +1 block_registry test, +1 server_scene test (desert/swamp/missing/unknown + section index check).
- **Verification:** `cargo fmt --all -- --check`, clippy clean, full 11-stage `tools/verify.sh` passed in 187s (`/tmp/opencode/verify-m2-012.log`): 475 workspace tests passed (4 ignored local, 0 failed) + 70 storage tests; `bol-client` lib 108/3 ignored, `bol-mesh` 26; hardware-GL smoke passed. Manual parallel `cargo test --workspace` without `RUST_TEST_THREADS=1` hit the known GPU-contention `server_smoke` scene-log flake; standalone/serial/full verify passed.
- **Docs/evidence:** `EV-075`, task-registry `M2-012` (`INTEGRATED`, PR #90), parity `SYS-08`/`SYS-09`, roadmap/README/HANDOVER; docs sync PR opened.
- **Limitations / next:** clean-room swatches/ID grouping not official tint tables; legacy IDs only with default fallback; no temperature/rainfall blending or foliage-plant/grass-side tint; lighting/fluids pending. Next: lighting/fluids on a new feature branch.

## 2026-12-31 — M2-011: neighbor-aware connected fences, panes, and iron bars (merged PR #88, `e32f750`)

- **Merged/verified:** PR #88 CI all green (build 4m39s + both checks); merged as `e32f750`. Branch full 11-stage `tools/verify.sh` passed in 172s (`/tmp/opencode/verify-m2-011.log`); post-merge full 11-stage verify on `main` passed in 200s (`/tmp/opencode/verify-main-post-88.log`, 470 workspace tests / 4 ignored local + 70 storage tests).
- **Mesher (`bol-mesh`):** added non-cube `BlockShape::Fence` and `BlockShape::Pane` and raised `MAX_MODEL_BOXES` to 12. `emit_box_model` shares box emission with a boundary-skip mask; `connected_box_model` samples four horizontal neighbors via `sample_entry` (cross-subchunk supported) and connects to same-family shapes or opaque cubes. Fences: post `[6,0,6]-[10,16,10]` + two rails per connected direction (y 6..9 / 12..15, thickness 2); panes: post `[7,0,7]-[9,16,9]` + full-height 2-thick arm per connected direction. Same-family seams and opaque-cube-facing boundary faces are culled; fence/pane boxes use full-tile UV crop `(0, 0)`.
- **Registry (`bol-client`):** `fence`/`*_fence` -> Opaque `Fence`; `*_pane` -> Translucent `Pane`; `iron_bars` -> Cutout `Pane`. Candidate aliases add wood `fence` variants, color-indexed `stained_glass_pane`, and `hard_*_pane` fallbacks. `server_scene::block_boxes` keeps full-cube collision for connected shapes.
- **Tests:** +5 `bol-mesh` connection/UV tests (25 total), +2 `block_registry` unit tests, +1 ignored local test resolving all 48 connected fence/pane/iron-bar blocks (existing local non-cube 40/40 and fixture 63 blocks/4,648 states still pass). Full 11-stage `tools/verify.sh` passed in 172s (`/tmp/opencode/verify-m2-011.log`): 470 workspace tests passed (4 ignored local, 0 failed) + 70 storage tests; `bol-client` lib 104/3 ignored; hardware-GL smoke passed. First verify attempt flaked in stage 7 (`server_smoke` fake-server timeout); standalone rerun and full rerun passed.
- **Docs/evidence:** `EV-074`, task-registry `M2-011` (`INTEGRATED`, PR #88), parity `SYS-08`/`SYS-09`, roadmap/README/HANDOVER; docs sync PR opened.
- **Limitations / next:** no fence-gate/wall/glass-cube connections; full-cube collision instead of 1.5-block fence height; clean-room boxes without official-client visual comparison; interior post/rail faces remain. Next: biome tint/lighting/fluids on a new feature branch.

## 2026-12-31 — M2-010: state-driven fixture block geometry + glyph UV crop (merged PR #86, `e66033c`)

- **Merged/verified:** PR #86 CI all green (build 6m5s + both checks); merged as `e66033c`. Branch full 11-stage `tools/verify.sh` passed in 174s (`/tmp/opencode/verify-m2-010.log`); post-merge full 11-stage verify on `main@e66033c` passed in 184s (`/tmp/opencode/verify-main-post-86.log`), 463 workspace tests passed (3 ignored local, 0 failed) + 70 storage tests; hardware-GL 5-frame smoke passed.
- **Geometry:** `bol-client::block_registry` now gives state-driven `Boxes` shapes to torches (standing + 4 wall directions), buttons (`facing_direction` 0..5 x `button_pressed_bit`), levers (8 `lever_direction` x `open_bit`), ladders (`facing_direction` 0..5), fence gates (`direction`/`open_bit`/`in_wall_bit`), and walls (`wall_post_bit` + four `wall_connection_type_*` none/short/tall, max 5 boxes); cutout layer for torches/levers/ladders, opaque for buttons/gates/walls; `server_scene::is_passable` includes colored torches.
- **Textures/UV:** aliases `oak_button -> wooden_button`, `oak_fence_gate -> fence_gate`, chemistry torches fallback `torch_on`; local ignored fixture test resolves 63 blocks / 4,648/4,648 states; existing non-cube local test 40/40. `BoxModel::with_uv_crop` + WGSL crop modes 7 (v rows 6..16) and 8 (u cols 7..9) sample the torch/lever glyph area.
- **Tests:** +7 `block_registry` unit tests (+1 ignored local fixture test), +1 `bol-mesh` test, extended real-window `renderer_atlas` glyph capture (17 frames). Full 11-stage `tools/verify.sh` passed in 174s (`/tmp/opencode/verify-m2-010.log`): 463 workspace tests passed (3 ignored local, 0 failed) + 70 storage tests passed (`bol-client` lib 102, `bol-mesh` 20, `bol-render` 48 lib + 10 integration).
- **Docs/evidence:** `EV-073`, task-registry `M2-010` (`INTEGRATED`, merged PR #86, `e66033c`), parity `SYS-08`/`SYS-09`, roadmap/README/HANDOVER.
- **Limitations / next:** clean-room fixture boxes lack official-client visual comparison; connected wall/fence-gate silhouettes are per-block state only; open gate swing is centered (no hinge offset); crop modes outside glyph modes remain quarter-step approximations. Next: connected fences/panes (neighbor-aware geometry), biome tint/lighting/fluids.

## 2026-12-31 — Post-M2-009 fixes: bounded smoke input, fake-server gameplay packets, XInput init order

- **M2-009 merged:** PR #82 (`31b6bab`), CI green; task-registry `M2-009` -> `INTEGRATED`. Post-merge verify on `main@31b6bab` failed stage 7 on real-window SIGSEGV in `bol-render::translucent_sort`, then in `bol-render::frustum_culling` on the rerun; a separate rerun failed `bol-client::server_smoke::client_drains_and_decodes_streamed_server_chunks` with `fake loopback server failed: unexpected client packet 0x24` because the bounded `--run-seconds` smoke window accepted a physical left-mouse event while playing.
- **Client fix:** `Application::handle_mouse_button` now requires `accepts_pointer_input()`, so bounded `--frames`/`--run-seconds` smoke runs ignore mouse breaking/placing; interactive runs still grab cursor and handle mouse input.
- **Fake server:** `FakeBedrockServer` now decodes and records `PlayerAction` (`0x24`), `InventoryTransaction` (`0x1E`), `Text` (`0x09`), and `CommandRequest` (`0x4D`) in `FakeServerReport`; `live_connection` sends all four after `Playing` and asserts decoded fields.
- **XInput init-order crash fix:** both SIGSEGV cores are in libXi `XInputWireToEvent`/`_XiCheckVersion` dereferencing uninitialized `XInputData::vers` while `_XiCheckExtInit` waits for its version reply. winit 0.30.13 selected raw XInput2 masks before `init_device(ALL_DEVICES)` (`XIQueryDevice`), allowing a queued `XI_RawMotion` during the version request to trigger libXi's reentrancy bug. Vendored patched winit 0.30.13 in `third_party/winit` (`[patch.crates-io]`, workspace-excluded, patch documented in `PATCHES.md`, Apache-2.0 license kept) now calls `init_device` before selecting any XI2 event masks. Standalone `frustum_culling` stress: 2/12 crashes before, 15/15 + 20/20 pass after.
- **Verification:** targeted `bol-session --features test-support --test live_connection` 4/4, `bol-client --test server_smoke` 4/4, clippy for both crates clean. Full 11-stage `tools/verify.sh` passed before rebase (`VERIFY_EXIT=0`, 460s, `/tmp/opencode/verify-smoke-fix-winit.log`: 447 workspace tests passed / 2 ignored local + 70 `bol-world --features leveldb-storage` tests passed), on the branch rebased onto PR #83's `main@a273017` (`d8de470`: 337s, `/tmp/opencode/verify-smoke-fix-rebased.log`: 455 workspace tests passed / 2 ignored local + 70 storage, stages 1-11 all PASS), and on merged `main@25a0a13` (`VERIFY_EXIT=0`, 241s, `/tmp/opencode/verify-main-post-84.log`: 455 + 70 tests, all stages PASS). CI all green (build 6m4s + 2 check jobs); merged via PR #84 (`25a0a13`). Evidence `EV-071`/`EV-072`, HANDOVER updated.


## 2026-12-31 — M2-009: PNG low-bit-depth, 16-bit, and Adam7 decoding

- **Decoder:** `bol-assets::png` accepts grayscale 1/2/4/8/16-bit, indexed palette 1/2/4/8-bit, RGB/GA/RGBA 8/16-bit; all five row filters with `bpp = ceil(bits_per_pixel/8)`; exact-bit-depth `tRNS` validation/comparison; palette alpha; Adam7 seven-pass interlacing including sub-byte padding; 16-bit high-byte reduction; bounded `MAX_PNG_DECOMPRESSED_BYTES = 64 MiB` scanline read via `take(expected+1)`; invalid color-type/bit-depth combos and unknown interlace methods rejected.
- **Local game-data result:** `1.21.51.1` atlas grows 1,115 tiles / 1,024x288 / 50 issues -> 1,162 tiles / 1,024x304 / 3 issues; all 47 low-bit-depth/interlaced PNG fallback references resolve; remaining 3 issues are genuinely absent `cake.png` and `hanging_pale_moss_middle/tip.png`; ignored local `bol-client` non-cube tile test remains 40/40.
- **Tests:** `bol-assets` 56 passed + 1 ignored local; 3 new PNG tests (low-bit-depth grayscale/palette/filters/tRNS, 16-bit RGBA/RGB/GA/grayscale exact tRNS, Adam7 RGBA + sub-byte palette) + invalid combo/rejection coverage.
- **Docs/evidence:** `EV-070`, task `M2-009` (`INTEGRATED`, PR #82), parity `SYS-08`/`SYS-09`, roadmap, README, HANDOVER.
- **Verification:** full 11-stage `tools/verify.sh` passed in 342s (`VERIFY_EXIT=0`, `/tmp/opencode/verify-m2-009.log`): 447 workspace tests passed (2 ignored local game-data tests, 0 failed) + 70 `bol-world --features leveldb-storage` tests passed; fmt, both clippy lints, layer/public-tree guards, locked builds, and hardware-GL 5-frame smoke. Merged via PR #82 (`31b6bab`), CI green; post-merge verify fix tracked in `EV-071`.

## 2026-12-31 — M2-008: bounded TGA terrain texture decoding

- **Decoder:** new `bol-assets::tga` bounded pure-Rust decoder (`MAX_TGA_BYTES` 8 MiB, `MAX_TGA_DIMENSION` 2048, `AssetError::Tga`): uncompressed/RLE true-color 16/24/32bpp and grayscale 8/16bpp, BGRA->RGBA, alpha-bit handling, bottom-left/top-left and horizontal origin flips, ID-field skip, optional trailing footer; rejects colormapped/unsupported types or depths, zero/oversized dimensions, and truncated/overrunning RLE.
- **Atlas loader:** `game_data` tries `.png` then `.tga` candidates per layer in priority order for extensionless, explicit `.png` and explicit `.tga` aliases and caches by first candidate; candidate slicing checks ASCII suffixes first (extensionless Unicode paths safe); local `1.21.51.1` atlas grows to 1,115 tiles/1,024x288 (all 109 local TGA files are supported 32bpp type 2/10; no TGA decode failures remain among 50 fallback issues, which are 4/2-bit or interlaced PNGs plus absent `cake`/`hanging_pale_moss` paths).
- **Tests:** `bol-assets` 53 lib (+10 TGA decoder/atlas/fallback tests; 1 ignored local); ignored local `bol-client` non-cube tile test resolves 40/40 including fern/sugar cane; full 11-stage `tools/verify.sh` pass on branch (`/tmp/verify-m2-008-round1.log`, 184s, 478 tests).
- **Review hardening (PR #81 Round 1):** fixed Unicode extensionless path panic before suffix detection and changed fallback to resolve candidates within each layer in priority order (PNG-first only within a layer) so a higher-priority TGA overrides a lower-priority PNG; added two regression tests; re-ran full 11-stage verify (`/tmp/verify-m2-008-round1.log`, 184s, 478 tests).
- **Docs/evidence:** `EV-067`, task `M2-008` (`READY_FOR_REVIEW`), parity `SYS-08`/`SYS-09`, HANDOVER/roadmap/PROGRESS/README.
- **Limitations / next:** colormapped TGA rejected; no official-client visual comparison. Next: merge M2-008 after CI/review, then PNG low-bit-depth/interlaced support, fixture blocks/connected fences/walls/panes, biome tint/lighting/fluids, optional dense-scene upload pacing (`RSK-010`).


## 2026-12-31 — M2-007 merged + integration docs sync

- **Merged:** PR #79 (`feat/m2-007-uv-crop`) merged as `9ca401e` with clean Round 1 review (one informational note triaged irrelevant); CI green.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `9ca401e` in 118s, 468 tests (`/tmp/verify-main-m2-007.log`).
- **Docs sync (`docs/m2-007-integrated`):** task-registry `M2-007` -> `INTEGRATED` with merged PR #79; HANDOVER rewritten for M2 through `M2-007` (main verified at `9ca401e`); README/roadmap/PROGRESS updated; evidence `EV-066` current; parity `SYS-08` updated for UV cropping.
- **Next:** M2 TGA terrain texture decoding (fern/reeds), fixture blocks (torches/buttons/levers/ladders/fence gates) and connected fences/walls/panes, biome tint/lighting/fluids, optional dense-scene upload pacing (`RSK-010`); `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-007: partial-face UV cropping for non-cube block models

- **Vertex:** `PackedChunkVertex` word2 bits 24..27/28..31 now carry `u_crop`/`v_crop` modes (0 full, 1 first half, 2 second half, 3 first quarter, 4 last quarter, 5 last three quarters, 6 first three quarters); `pack_units_with_uv` plus `u_crop`/`v_crop` accessors added; `pack`/`pack_units` default to full-tile mode 0.
- **Mesher/shader:** `box_face_uv_crops`/`uv_crop_for_axis` compute face-oriented UV crops from box extents; WGSL `crop_range` maps corner UV into the selected sub-rectangle before mip/tile sampling; cubes and cross planes remain full tile.
- **Tests:** `bol-mesh` 19 (+2: crop roundtrip, box-face crop mapping; slab side crop assertions); real-window `renderer_atlas` adds a 4-quadrant tile proving full/u-first/v-first/u+v-first sampling (15 captures). Full 11-stage `tools/verify.sh` pass on branch (`/tmp/verify-m2-007.log`, 168s, 468 tests).
- **Docs/evidence:** `EV-066`, task `M2-007` (`READY_FOR_REVIEW`), parity `SYS-08`, HANDOVER/roadmap/PROGRESS.
- **Limitations / next:** crop modes are quarter-step approximations (e.g. 1/16 carpet side uses last-quarter crop), no arbitrary UV rectangles yet, TGA terrain textures remain undecoded. Next: merge M2-007 after CI/review, then TGA decoding, fixture blocks/connected fences/walls/panes, biome tint/lighting/fluids, optional dense-scene upload pacing (`RSK-010`).


## 2026-12-31 — M2-006 merged + integration docs sync

- **Merged:** PR #77 (`feat/m2-006-non-cube-block-models`) merged as `8373271` after two review rounds: Round 1 recognized all `double_cut_copper_slab` variants as full cubes and fixed closed-door edges to derive from facing with hinge-driven open rotation; Round 2 clean. CI green.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `8373271` in 97s, 466 tests (`/tmp/verify-main-m2-006.log`).
- **Docs sync (`docs/m2-006-integrated`):** task-registry `M2-006` -> `INTEGRATED` with merged PR #77; HANDOVER rewritten for M2 through `M2-006` (main verified at `8373271`); README/roadmap/PROGRESS updated; evidence `EV-065` current; parity `SYS-08` updated for non-cube shapes.
- **Next:** M2 biome tint/lighting/fluids plus non-cube follow-ups (fence/wall/pane neighbor connections, torches/buttons/levers, partial-face UV crop, TGA texture decoding), optional dense-scene upload pacing (`RSK-010`); `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-006: sub-block vertex precision and non-cube block shapes

- **Vertex:** `PackedChunkVertex` stays 12 bytes (`3 x u32`) with `x:9|y:9|z:9|face:3|ao:2` in 1/16-block units (`0..=256`) and `uv_corner`/`block_light`/`sky_light` moved into the high `flags` word (`word1` bits 19..28); `pack` remains the block-corner wrapper, `pack_units`/`pos_units` expose sub-block precision; shader decodes coordinates `/16.0` and translucent centroid uses `pos_units()/16.0`.
- **Mesher:** `BlockShape::{Cube, Cross, Boxes(BoxModel)}` (up to 6 `ModelBox` cuboids in 1/16 units) on `BlockRenderInfo`; emits double-sided cross planes and closed box cuboids, culls box boundary faces only against opaque cubes, preserves cube faces adjacent to non-cube shapes, and computes AO only from opaque cubes.
- **Client shapes:** state-driven slabs (`minecraft:vertical_half`), stairs (`weirdo_direction` 0=East/1=West/2=South/3=North, `upside_down_bit`), cross plants/flowers/saplings/crops, carpets (1/16), snow layers (`height` 0..7 -> 2..16/16), doors and trapdoors (3/16 plates; closed door edge derived from facing, hinge selects open rotation; trapdoor open-edge orientation approximate); cutout layers for cross/door/trapdoor; legacy texture alias mapping for modern names (wood slabs/saplings, flowers, short/tall grass, mushrooms, dead bush, sugar cane, carpets, material aliases).
- **Tests:** `bol-mesh` 17 (+4); `bol-client` 67 lib (+6) + 6 `run_smoke` + 4 `server_smoke` = 77; ignored local test resolves 38/38 non-cube tiles from local `1.21.51.1` data (fern/sugar-cane excluded because their aliases reference undecoded TGA files); real-window `renderer_api` adds a bottom-half slab capture (9 frames). Full 11-stage `tools/verify.sh` pass on branch (`/tmp/verify-m2-006-round1.log`, 105s, 466 tests).
- **Review hardening (PR #77 Round 1):** recognized all `double_cut_copper_slab` variants as full cubes; closed door panels now derive their edge from facing (hinge only chooses the open rotation), with tests for every direction and both hinge values; re-ran full 11-stage verify (105s, 466 tests).
- **Docs/evidence:** `EV-065`, task `M2-006` (`READY_FOR_REVIEW`), parity `SYS-08`, HANDOVER/roadmap/PROGRESS.
- **Limitations / next:** partial-face UVs stretch the full tile (no UV crop yet); fences/walls/panes/torches/buttons/levers remain cube; closed door edges follow facing with hinge-driven open rotation; trapdoor open-edge orientation is approximate; TGA terrain textures are not decoded. Next: merge M2-006 after CI/review, then biome tint/lighting/fluids plus non-cube follow-ups and optional dense-scene upload pacing (`RSK-010`).


## 2026-12-31 — M2-005 merged + integration docs sync

- **Merged:** PR #75 (`feat/m2-005-sky-shading-fog`) merged as `d01bbed` after two review rounds: Round 1 normalized BGRA/RGBA capture channels from `CapturedFrame::format` in the `renderer_api` helpers; Round 2 clean. CI green.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `d01bbed` in 83s, 456 tests (`/tmp/verify-main-m2-005.log`).
- **Docs sync (`docs/m2-005-integrated`):** task-registry `M2-005` -> `INTEGRATED` with merged PR #75; HANDOVER rewritten for M2 through `M2-005` (main verified at `d01bbed`); README/roadmap/PROGRESS updated; evidence `EV-064` current; parity `SYS-08` updated for sky/shading/fog captures.
- **Next:** M2 non-cube block models/states (sub-block vertex precision), biome tint/lighting/fluids, optional dense-scene upload pacing (`RSK-010`); `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-005: sky clear color, directional face shading, and distance fog

- **Renderer:** `SkySettings` (`clear_color`, `fog_color`, `fog_start`, `fog_end`, `fog_enabled`) + `Renderer::sky_settings`/`set_sky_settings`; scene/blit passes use the configured clear color (default black `CLEAR_COLOR` for tests) with clean-room daylight `SKY_CLEAR_COLOR` `(0.47, 0.65, 0.91)`. `CameraUniform` carries world-space eye position + fog color/range (`set_fog` disables non-finite/non-positive spans).
- **Shader:** decodes face normals for classic directional shading (Up 1.0, horizontal 0.85, Down 0.55) and blends lit color toward fog color by linear distance between `fog_start`/`fog_end`.
- **Client:** enables daylight sky + fog 48..160 blocks at startup and logs `bol-client: sky: clear=(0.47, 0.65, 0.91) fog=48..160 blocks`.
- **Tests:** camera uniform eye/fog unit test; real-window `renderer_api` captures for sky clear color, Up-vs-South face shading, and full-strength red fog; client smoke asserts sky log. Full 11-stage `tools/verify.sh` pass on branch (`/tmp/verify-m2-005-round1.log`, 89s, 456 tests).
- **Docs/evidence:** `EV-064`, task `M2-005` (`READY_FOR_REVIEW`), parity `SYS-08`, HANDOVER/roadmap/PROGRESS; README M2-004 wording corrected to avoid overstating retention/reconnect test coverage.
- **Next:** merge M2-005 after CI/review, then non-cube block models/states (sub-block vertex precision), biome tint/lighting/fluids, optional dense-scene upload pacing (`RSK-010`).


## 2026-12-31 — M2-004 merged + integration docs sync

- **Merged:** PR #73 (`feat/m2-004-pack-atlas-layering`) merged as `51bd055` after two review rounds: Round 1 fixed retained per-session server pack layers across download batches and session/scene + base atlas resets on error-driven reconnects (including legacy CLI/fallback atlas restore); Round 2 clean. CI green.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `51bd055` in 94s, 455 tests (`/tmp/verify-main-m2-004.log`).
- **Docs sync (`docs/m2-004-integrated`):** task-registry `M2-004` -> `INTEGRATED` with merged PR #73; HANDOVER rewritten for M2 through `M2-004` (main verified at `51bd055`); README/roadmap/PROGRESS updated; evidence `EV-063` current; parity `SYS-08`/`SYS-09` updated for dynamic atlas layering.
- **Next:** M2 non-cube block models/states, biome tint/lighting/fluids/sky, optional dense-scene upload pacing (`RSK-010`); `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-004: layer CLI/server packs into the dynamic game-data atlas

- **Assets:** `GameTerrainAssets::with_higher_priority_layers` rebuilds merged terrain/blocks metadata and the dynamic 64-column atlas with extra pack layers above the vanilla stack (first extra highest priority), replaces prior extras idempotently, enforces the 64-layer cap, and supports metadata/alias/block/PNG-only overrides; pixel-level synthetic test verifies stone/dirt/extra-block overrides and vanilla restoration.
- **Client:** CLI `--pack-dir`/`--pack-file` layers layer into the dynamic atlas at startup (legacy pack atlas only when no dynamic game data is loaded); `apply_downloaded_packs` layers CLI + unencrypted resource server packs into the active dynamic atlas, uploads the rebuilt atlas, refreshes `BlockVisuals` from the stored `StartGame`, and resets the server scene job/center/dirty or invalidates the demo streamer (`ChunkStreamer::invalidate`); complete per-session server layers are retained across download batches; disconnect/new-connection/error-retry boundaries clear session state and server pack layers before restoring the vanilla+CLI base atlas (or CLI legacy/fallback atlas); legacy fallback path preserved.
- **Tests:** `bol-assets` 43 lib (+1 ignored local); `bol-client` 61 lib + 6 `run_smoke` + 4 `server_smoke` (new real-window smokes `client_game_data_layers_cli_pack_into_dynamic_atlas` and `client_layers_server_pack_into_dynamic_game_data_atlas`; existing fallback pack-cache smoke isolated from host game data). Full 11-stage `tools/verify.sh` pass on branch in 90s, 455 tests (`/tmp/verify-m2-004-round1.log`).
- **Docs/evidence:** `EV-063`, task `M2-004` (`READY_FOR_REVIEW`), parity `SYS-08`/`SYS-09`, HANDOVER/roadmap/PROGRESS.
- **Next:** merge M2-004 after CI/review, then non-cube block models/states, biome tint/lighting/fluids/sky, optional dense-scene upload pacing (`RSK-010`).


## 2026-12-31 — M2-002/M2-003 merged + integration docs sync

- **Merged:** PR #70 (`feat/m2-002-vanilla-assets`) merged as `97446cf` (runtime vanilla game-data discovery/layered `PackStack`/dynamic terrain atlas); PR #71 (`feat/m2-003-server-chunk-rendering`) merged as `2753f36` after four review rounds (Round 4 remaining medium/investigate dense-scene upload-spike risk marked irrelevant with no verified high defect or measured regression; recorded as `RSK-010` follow-up). CI green on both.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `2753f36` in 128s (451 tests across workspace + `leveldb-storage` feature; log `/tmp/verify-main-m2-003.log`).
- **Docs sync (`docs/m2-integrated-sync`):** task-registry `M2-002`/`M2-003` -> `INTEGRATED` with merged PR links; HANDOVER rewritten for M2 through `M2-003` (main verified at `2753f36`); README/roadmap/PROGRESS/parity counts updated; `RSK-010` added for dense-scene completion upload pacing; evidence `EV-060`/`EV-061`/`EV-062` remain current.
- **Next:** M2 server pack layering into the dynamic atlas, non-cube block models/states, biome tint/lighting/fluids/sky, optional dense-scene upload pacing; `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-003: StartGame block registry + streamed server chunk rendering

- **Review hardening (PR #71 Round 2/3):** replaced synchronous render-frame scene meshing with resumable `SceneMeshJob` steps in `app.rs` (4 ms / 8 candidates per frame) and the 64 MiB mesh-byte budget; dense synthetic 729-candidate debug benchmark dropped from 5.1 s synchronous to ~11.5 ms max per step while processing the full window. Removed the temporary 256-candidate/64-subchunk caps (they hid terrain), fixed mid-job chunk arrivals being dropped on completion (dirty stays set until a new job starts), and stopped dirty-driven restarts from discarding in-flight job progress (restart only on camera-section change). Added progressive full-window/byte-budget unit test.
- **Review hardening (PR #71 Round 1):** replaced reliance on `StartGame.block_palette` (custom-block definitions only; empty on ordinary vanilla servers) with the embedded, verified protocol-766 vanilla block-state palette (`bol-client::vanilla_palette`, 15,162 states from MIT Geyser `block_palette.1_21_50.nbt`, cross-checked against PMMP `BedrockData`; all canonical hashes verified), merging custom definitions by `properties` expansion and FNV-1 64-bit name-hash order. Bounded `ServerChunkStore::mesh_scene` to a camera-centered window (±4 chunks, ±4 sections) with nearest-first 64 MiB mesh-byte budget/truncation; remapped dynamic-atlas fallbacks to tile 0 and routed `--game-dir` demo meshes through the active atlas; converted `StartGame` yaw/pitch degrees to radians; cleared chunk store and uploaded scene on `StartGame`/disconnect/new connection. Fake server now sends an empty custom palette and the chunk smoke uses vanilla runtime IDs. `bol-client` 60 lib + 5 `run_smoke` + 3 `server_smoke` and `bol-session` 5 lib + 4 integration pass; verified with local `1.21.51.1` data and fallback-only env; full 11-stage `tools/verify.sh` pass (`/tmp/verify-m2-003-round3.log`).
- **Block registry:** `bol-client::block_registry::BlockVisuals` maps `StartGame.block_palette` entries to `BlockRenderInfo` (indexed runtime IDs or canonical FNV-1a state hashes when `block_network_ids_are_hashes`), resolving faces from `GameTerrainAssets` with legacy alias candidates (`grass_block`->`grass`, `*_planks`->`planks`, `*_log`->`log`/`log2`, `*_leaves`->`leaves`/`leaves2`) and state-variant keys, falling back to clean-room tiles; classifies air/cutout/translucent and applies grass/leaves/water tints.
- **Server scene:** moved `ServerChunkStore` into `server_scene.rs` (FIFO count/128 MiB byte caps) and added `mesh_scene` meshing all stored subchunks with six-direction neighbor culling at `[cx*16, sy*16, cz*16]` origins.
- **Client wiring:** `--game-dir DIR` + `--server` auto-detect (`GameTerrainAssets::load`, dynamic atlas upload at startup; explicit failure is fatal, auto-detect failure falls back); `StartGame` builds visuals and applies spawn camera; server mode rebuilds/uploads the scene when chunks arrive and logs `bol-client: server scene: ...`; legacy pack-atlas upload deferred while dynamic game-data atlas is active.
- **Tests:** `bol-client` 53 lib (5 block registry, 3 server scene), 5 `run_smoke`, 3 `server_smoke`; chunk smoke now streams a section-4 terrain chunk (9 subchunk records, grass floor + dirt/planks/leaves/water pillar) and asserts block registry + `server scene: 1 subchunk(s), 3 mesh bucket(s)`. Verified locally with the user's `1.21.51.1` game data (`game_data_tiles=9`) and with empty HOME/XDG dirs (fallback tiles); full 11-stage `tools/verify.sh` pass.
- **Next:** server pack layering into the dynamic atlas, non-cube block models/states, biome tint/lighting/fluids/sky, then live-BDS capture (`M1-006`).


## 2026-12-31 — M2-002: runtime vanilla game-data loading + dynamic terrain atlas

- **Discovery:** `bol-assets::game_data` finds the user's own Bedrock `data` dir (`BOL_GAME_DATA_DIR`, else XDG/HOME `bedrock-on-linux/games/uwp/<version>/data`, highest semantic version) and builds a lazy priority-ordered `PackStack`: versioned `vanilla_<version>` overlays descending, then base `vanilla` (non-versioned `vanilla_base`/`music`/`trial`/`vr` skipped). `MAX_PACK_LAYER_FILES` raised 4096 -> 32768 to index the 9,233-file vanilla pack.
- **Metadata:** comment-tolerant JSON stripping (`//`, `/* */` outside strings) for `blocks.json` and `terrain_texture.json`; layered merge of both maps (higher layers override matching keys); `BlocksTextureMap` per-face aliases (uniform string or `up`/`down`/`side`/cardinal object), normalizing `minecraft:`-prefixed block keys so namespaced entries resolve and override unprefixed base entries.
- **Atlas:** dynamic 64-column `16x16`-tile terrain atlas from all merged aliases (missing tile 0, PNG decode + nearest resample, alias variant lists, 4,096-tile/128-issue caps, recorded fallbacks); `GameTerrainAssets::block_face_tiles` resolves block faces with direct-alias fallback.
- **Local execution against user's `1.21.51.1` game data:** 42 layers, 1,214 aliases, 1,099 block entries, 1,069 tiles, 1,024x272 RGBA atlas, 96 missing-texture fallbacks in 3.8s. `bol-assets` 42 lib tests pass (+1 ignored local-data test run manually); clippy clean; full 11-stage `tools/verify.sh` pass.
- **Next:** wire `GameTerrainAssets` into `bol-client` (`--game-dir`/auto-detect), StartGame block registry, and mesh/render streamed server chunks.


## 2026-12-31 — M2-001 merged (PR #53) and integration docs sync

- **Merged:** PR #53 (`arena/ada16544-bol-rust`) merged as `8e55baf` after three review rounds (Round 3 clean, all findings resolved/irrelevant). PR #67 (`M1-008`, `8fc9f02`) and PR #66 (`IMPL-034`..`036`, `6f1fff6`) were already merged; docs sync marks `M1-008`, `IMPL-034`, `IMPL-035`, `IMPL-036`, and `M2-001` `INTEGRATED`.
- **Merged-main verification:** full 11-stage `tools/verify.sh` passed on `8e55baf` in 72s (433 tests across workspace + `leveldb-storage`).
- **Next:** M2 step two — render decoded server columns with runtime-loaded vanilla assets from the user's own `1.21.51.1` game files (auto-detect/`--game-dir`, resource-pack layering, block palette/state textures, biome colors, lighting, fluids, sky); `M1-006` official BDS acceptance remains blocked; live Microsoft sign-in remains user-interactive.


## 2026-12-31 — M2-001 Round 2 fixes: bounded decoded store and poll drain cadence (PR #53)

- **Decoded chunk memory budget:** added `ChunkColumn::estimated_bytes` (inline storage + biome/subchunk heap buffers + block-entity NBT) in `bol-world`; replaced the client's unbounded decoded map with `ServerChunkStore`, a FIFO bounded by 4096 columns and 128 MiB estimated decoded bytes that evicts the oldest-inserted column (not the lowest coordinate). Unit tests cover insertion-order eviction, byte budget, count cap, and replacement refresh.
- **Poll drain cadence:** `ClientConnection::poll` now checks the poll deadline inside the receive loop and returns once `pending_chunk_bytes` reaches half of `MAX_PENDING_CHUNK_BYTES` (32 MiB), letting the worker drain before the 64 MiB session cap can trip; added `ClientConnection::pending_chunk_bytes()` passthrough.
- **Verification:** `bol-world` 34 lib, `bol-session` 5 lib + 4 integration, `bol-client` 46 lib + 3 `server_smoke`; targeted tests pass locally, full `tools/verify.sh` re-run before push.


## 2026-12-31 — M2-001 review fixes: verified network chunk framing, byte budget, client drain (PR #53)

- **Network framing verified + fixed:** cross-checked pinned PMMP `5.24.0` `ChunkSerializer.php` (`gh api` fetch); protocol-766 `LevelChunk` payloads are subchunk records, then per-dimension network biome palette sections (Overworld 24 / Nether 8 / End 16; `(bpb << 1) + 1` header, packed YZX `u32` LE words, zigzag-varint palette count and biome IDs), then one border-block count byte (must be 0), then Network LE NBT block entities. Replaced the incorrect disk-style `Data3D` parser with `BiomeSection::decode_network`/`encode_network`, `Data3D::from_network_sections`, `chunk_from_network_payload`, and `ChunkColumn::encode_network_payload`; added `ChunkError::UnsupportedBorderBlocks`; tests cover v8/v9, compact uniform biomes, Nether/End counts, border rejection, encoder roundtrip, and exact network biome bytes.
- **Session memory bound:** added `MAX_PENDING_CHUNK_BYTES = 64 MiB` aggregate payload budget with `SessionError::ChunkQueueBytesExceeded`, `pending_chunk_bytes()` accessor, and reset on `take_chunks`; loopback test asserts rejection leaves queue/bytes unchanged and drain resets the counter.
- **Client drain:** `bol-client` worker drains `ClientConnection::take_chunks()` every poll (`ServerMessage::Chunks`), and `app.rs` decodes into a bounded `BTreeMap<[i32;2], ChunkColumn>` (max 4096), skipping sentinel subchunk counts and logging received/decoded/failed/subchunk/block-entity totals. New real-window `server_smoke` test `client_drains_and_decodes_streamed_server_chunks` streams a synthetic runtime-palette v8 chunk from the fake server and asserts the decode log, `chunk_sent`, clean disconnect, and empty stderr.
- **Verification:** `bol-world` 33 lib, `bol-session` 5 lib + 2 integration, `bol-client` 44 lib + 3 `server_smoke`; fmt, workspace clippy `-D warnings`, full `tools/verify.sh` pass locally (log `/tmp/verify-m2.log`). Evidence `EV-059`, task `M2-001`.
- **Remaining:** live-BDS wire confirmation (`M1-006`), heightmap/sentinel semantics, and rendering decoded server columns with runtime-loaded game assets (M2 next step).


## 2026-12-30 — M2 step one: server chunks reach the client (`M2-001`, on PR #53)

- `bol-session` captures `LevelChunk` packets (bounded queue 4096, `take_chunks`/`pending_chunks`) + the `StartGame` spawn pose; re-exports `LevelChunk` + request sentinels (client layer edges unchanged).
- `bol-world`: `chunk_from_network_payload` assembles full `ChunkColumn`s from network payloads (SubChunk records via new `SubChunk::decode_prefix`, tag-less `Data3D` via new `Data3D::decode_prefix`, Network LE NBT block entities); `ByteReader::advance`; `ChunkError::NetworkPayloadTruncated`.
- Client-facing drain is NOT in this increment: the old standalone `--server` connect mode was superseded by M1-001's `ClientConnection` and removed; decoded columns reach the renderer in M2 step two via `ClientConnection::take_chunks`.
- **Local execution: 27/27 bol-world tests pass** on the std-only rustc chain (codec -> nbt -> world; pypi rustc 1.101 + gold linker). Session verified by CI + local stub type-check; evidence `EV-059`.
- LevelChunk wire layout itself still awaits live-BDS confirmation (UNK-005 family). Next: M2 step two — attach columns to the renderer (unify connect + windowed loops).


## 2026-12-30 — Workspace recovery + M1 client network integration (`IMPL-034`, ADR-0008)

- **Recovery:** new sandbox; the pre-mission, never-pushed simulation increments (old IMPL-025..037 demo-scene gameplay work) were recovered into a patch snapshot (`/tmp/arena-workspace/pre-mission-sim{,-full}.patch`, session-local) and superseded by the mission pivot; the pushed branch had already absorbed all merged waves (PRs #36-#52 merged into main at 10:15-10:16Z; PR queue empty; main = `79d0855`). Session memory numbering vs wave numbering differ; the wave sessions' docs are authoritative.
- **Owner finding (mission pre-flight):** the repository is **public** (`isPrivate: false`) — per the mission copy rules, external-reference copying (VeloRS / limonite-client) is on hold pending the owner's go-ahead. All work remains clean-room.
- **M1 integration:** `bol-client --server ADDR [--user NAME] [--connect-seconds N]` — headless connect mode driving real UDP through `bol-raknet::ClientSession` + `bol-session::GameClientSession` (offline-first identity), full transcript (`AwaitingNetworkSettings` -> `LoggingIn` -> `NegotiatingPacks` -> `Spawning` -> `Playing`), stay-connected window, clean disconnect. `main.rs` routes it before any wgpu/winit setup. ADR-0008 + `layers.json` extension (client -> raknet/session/auth, downward-only, check_layers-guarded). Parse tests + connect unit tests; CI gates verify the build on this push.
- **Blocked:** live-BDS end-to-end verification (sandbox egress cannot download BDS) — needs a user-hosted server. Local cargo is fully blocked (workspace resolution needs crates.io; SSL EOF on egress) — CI is the gate authority.

> **Latest state:** see "2026-12-30 — Main reconciliation, PR cleanup, M1-001" at the end of this file. Earlier "Current State"/"Next Task at takeover" sections below are historical.

## 2026-12-29 — Takeover Audit Complete

- Read-only takeover audit completed and delivered to project owner (Git state, architecture, crate-by-crate status, CI/test results, open risks, doc/code discrepancies, recommended next task, migration plan).
- Verified: `cargo fmt --check` clean, `cargo clippy --workspace --all-targets -D warnings` clean, `cargo test --workspace` 63/63 passing across 12 crates.
- Verified: local `main` was stale vs `origin/main`; fetched and reconciled. All 4 wave branches confirmed merged into `origin/main` (`fb95a5d`).
- Owner approved continuing the project (re-affirmed full master directive: autonomous multi-agent engineering, recursive system discovery, evidence-driven research, anti-fake-implementation rules, Git discipline).

## Current State at 2026-12-29 takeover (historical)

- 12 workspace crates implemented and tested: bol-core, bol-codec, bol-nbt, bol-raknet, bol-protocol, bol-auth, bol-world, bol-physics, bol-assets, bol-mesh, bol-session, bol-text, bol-cli.
- Not yet started at that time: bol-render, bol-client (renderer, demo streaming client, and world storage stack landed later; see entries below).
- Biggest gap identified: protocol test suite validates internal roundtrips only, not external interoperability against a golden/reference source (gophertunnel / pmmp / official changelog).

## Next Task at 2026-12-29 takeover (historical)

**Close UNK-004 remainder**: validate `StartGame` (0x0B), `PlayerAuthInput` (0x90), `CorrectPlayerMovePrediction` (0xA1) field layouts in `crates/bol-protocol/src/packets.rs` and `crates/bol-protocol/src/input.rs` against an external pinned reference (gophertunnel commit `e181313e71` / pmmp/BedrockProtocol v766 schema), not just internal roundtrip tests.

Status: RESEARCHING — gathering reference schema details before touching any code.

### Finding (2026-12-29): live references do not match protocol 766

- Fetched `gophertunnel` `master` branch `StartGame`/`PlayerAuthInput` packet source and the live Mojang bedrock-protocol-docs page for `PlayerAuthInputPacket`.
- **Both reflect the CURRENT live protocol (observed protocol ids 2193-2272), not protocol 766 (Bedrock 1.21.50/1.21.51).** gophertunnel's README confirms it tracks only the latest Minecraft release on `master`; field counts, enum values, and even the packet's field count (19 fields vs our target's handful) differ massively from 766.
- Using these live sources directly to "correct" `bol-protocol` would inject wrong, newer-protocol behavior into a 766 client — this would violate the anti-fake-implementation / evidence-quality rules.
- Need a `gophertunnel` commit/tag pinned to when it supported 1.21.50 (protocol 766), or an archived `pmmp/BedrockProtocol` release for 766, before any golden-vector comparison can be trusted. Initial search did not surface the exact tag.

## UNK-004 Golden-Vector Verification — RESULT (2026-12-29)

**Found and verified a protocol-766-pinned reference**: `pmmp/BedrockProtocol` tag `35.0.3+bedrock-1.21.50` (https://github.com/pmmp/BedrockProtocol/releases/tag/35.0.3%2Bbedrock-1.21.50). Confirmed NOT by tag name alone but by reading `src/ProtocolInfo.php` at that tag, which self-declares `CURRENT_PROTOCOL = 766` and `MINECRAFT_VERSION = 'v1.21.50'` — an in-source, verifiable match to our target, not an assumption.

Cross-checked field-by-field against `crates/bol-protocol/src/input.rs` and `crates/bol-protocol/src/post_login.rs`:

- **`StartGame` (`0x0B`) leading fields** — `src/StartGamePacket.php` decodePayload order: actorUniqueId, actorRuntimeId, playerGamemode, playerPosition, pitch, yaw. **Exact match** to `StartGamePrefix::decode`.
- **`PlayerAuthInput` (`0x90`) full field layout** — `src/PlayerAuthInputPacket.php` decodePayload order: pitch, yaw, position, moveVecX, moveVecZ, headYaw, inputFlags(65-bit), inputMode, playMode, interactionMode, interactRotation, tick, delta, [conditional payloads], analogMoveVecX, analogMoveVecZ, cameraOrientation, rawMove. **Exact match** to `PlayerAuthInput::encode`/`decode`, including the 65-bit flag width and the trailing analogue/camera/raw-move ordering.
- **`PlayerAuthInput` bit-flag indices** — `src/types/PlayerAuthInputFlags.php` gives the full named bit table for protocol 766 (ASCEND=0 .. SNEAK_CURRENT_RAW=63). Checked every bit our code uses: JUMPING=6, SNEAKING=8, UP=10, DOWN=11, LEFT=12, RIGHT=13, SPRINTING=20, START_SPRINTING=25, STOP_SPRINTING=26, START_SNEAKING=27, STOP_SNEAKING=28, START_JUMPING=31, PERFORM_ITEM_INTERACTION=34, PERFORM_BLOCK_ACTIONS=35, PERFORM_ITEM_STACK_REQUEST=36, (IN_)CLIENT_PREDICTED_VEHICLE=45, BLOCK_BREAKING_DELAY_ENABLED=48, HORIZONTAL_COLLISION=49, VERTICAL_COLLISION=50. **Every single bit index matches exactly.**
- **`CorrectPlayerMovePrediction` (`0xA1`) full field layout** — `src/CorrectPlayerMovePredictionPacket.php` decodePayload order: predictionType(byte), position(Vec3), delta(Vec3), [if VEHICLE: vehicleRotation(2xfloat), optional vehicleAngularVelocity], onGround(bool), tick(VarULong). **Exact match** to `CorrectPlayerMovePrediction::encode`/`decode` in `post_login.rs`, including the optional-vehicle-angular-velocity bool-prefix encoding.

**Conclusion: zero discrepancies found.** `bol-protocol`'s encode/decode logic for all three packets is byte-for-byte consistent with an independently-sourced, protocol-766-verified reference implementation — this is real external validation, not just internal roundtrip self-consistency. `docs/research/open-unknowns.md` UNK-004 updated to "MOSTLY RESOLVED" with this evidence and exact source files cited.

**What was searched and why alternatives were rejected:**
- `gophertunnel` `master` branch and the live Mojang bedrock-protocol-docs site were both rejected as references because they track the CURRENT live protocol (observed IDs 2193–2272), not 766 — confirmed via gophertunnel's own README ("supports only one version at a time, generally the latest") and the live docs changelog showing dozens of enum-value shifts across that range.
- Searched for a historical `gophertunnel` tag/commit pinned to 1.21.50/766 specifically (web searches for version tags, release notes) — did not find one with certainty in the time spent; did not use any unpinned/unverified gophertunnel source as a result.
- `pmmp/BedrockProtocol`'s GitHub Releases page was the source that worked: paged through release history, found `35.0.3+bedrock-1.21.50` by name, then verified it in-source via `ProtocolInfo.php` rather than trusting the tag name alone.

**`ResourcePacksInfo` (`0x06`) follow-up check (same session, continued):**

- `src/ResourcePacksInfoPacket.php` (same pinned tag) decodePayload order: mustAccept, hasAddons, hasScripts, worldTemplateId(UUID), worldTemplateVersion(string), resourcePackCount(LShort/u16 LE), then per-entry `ResourcePackInfoEntry::read`. **Exact match** to `ResourcePacksInfo::decode` in `post_login.rs` (`texture_pack_required`, `has_addons`, `has_scripts`, `world_template_uuid`, `world_template_version`, `u16` count).
- `src/types/resourcepacks/ResourcePackInfoEntry.php::read` order: packId(UUID), version(string), sizeBytes(LLong/u64), encryptionKey(string), subPackName(string), contentId(string), hasScripts(bool), isAddonPack(bool), isRtxCapable(bool), cdnUrl(string). **Exact match** to our `TexturePackInfo` struct field order (`uuid`, `version`, `size`, `content_key`, `sub_pack_name`, `content_identity`, `has_scripts`, `addon_pack`, `rtx_enabled`, `download_url`).
- **Zero discrepancies.** `docs/research/open-unknowns.md` UNK-004 updated again to include this packet.

**Still open / not fabricated:**
- No second independent reference (e.g. a confirmed historical gophertunnel tag) was cross-checked against pmmp for these four packets — only one verified reference was used. If the user wants a second source for cross-validation, that remains to be found.
- The full `StartGame` registry tables (block palette, item table, level settings sub-struct, game rules, experiments, etc. — beyond the 6 leading fields already verified) were not cross-checked this pass.
- No claim of full interoperability with a live BDS 1.21.50/1.21.51 server is made — this is static source-level schema verification, not a live packet capture.

## Second-Reference Cross-Validation Attempt (2026-12-29)

Searched for a historical `gophertunnel` tag/commit pinned to protocol 766 (1.21.50) to independently cross-check against the verified `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` findings above. The upstream `Sandertv/gophertunnel` repo does not publish a version-to-tag mapping table; a community fork (`WhiteGrouse/gophertunnel`) does publish one, but it only covers up to Minecraft `1.18.0` and does not list `1.21.50`. No version-pinned `gophertunnel` tag for 1.21.50/766 was found with confidence in the time spent.

**Conclusion: only one independently-verified reference (`pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`) was used for UNK-004.** It is a strong reference (in-source protocol/version self-declaration, not just a tag name), but per the user's requirement to flag disagreement or lack of a second source rather than fabricate one, this is recorded honestly as a single-source verification. Not treated as a blocker — moving on to implementation-track tasks per standing instructions.

## IMPL-005 research findings (continued, 2026-12-29)

- Confirmed `bedrock-crustaceans/leveldb` is real and matches our needs (see `EV-021`): an `examples/mcpe` fixture uses `Options::default().register_compressor(ZlibCompressor::new(level)).compressor(RawDeflateCompressor::new(level))` against a `leveldb-mcpe`-style world, confirming raw-deflate-as-write / zlib-as-read-compat matches `EV-008`'s trailer-byte scheme (0/1/2/4) exactly.
- **Architecture decision:** the repo offers two hosts — a high-level async `leveldb-tokio::Db` (used by the `mcpe` example) and the underlying sans-I/O `leveldb::Engine` (`handle`/`poll`, driven with a `Files` backend from `leveldb-files`). The optional dependency already added to `bol-world`'s `Cargo.toml` (`leveldb = { git = ..., optional = true }`) correctly points at the **sans-I/O engine crate**, not `leveldb-tokio` — this is the right choice for consistency with ADR-0002's sans-I/O/no-async-runtime-coupling principle for headless Layer-2 crates. No `tokio` dependency exists anywhere in the workspace yet (checked), and none should be added to `bol-world` for this.
- **Not yet done, and intentionally not rushed:** driving `Engine::handle`/`poll` correctly (threading `Io`/`Work`/`Continue`/`Done` outputs through a synchronous `Files` executor, wiring real `get`/`put` against our existing `encode_chunk_key`/`encode_actor_key`/`encode_digp_key` codecs) is real, failure-prone engineering work. Writing it hastily risks a subtly-wrong driver loop being committed as "done," which the project's anti-shortcut rules explicitly forbid. This is correctly scoped as the next dedicated implementation task, not something to improvise in the remaining time of this session.

## Next: design and implement the sans-I/O `Engine` driver + `Files` wiring for `bol-world`'s LevelDB adapter, with real tests, as its own focused task.

## IMPL-005 IMPLEMENTED (2026-12-29)

`crates/bol-world/src/storage.rs`: real `WorldStore<F: Files>` driving `leveldb::engine::Engine` by hand (`StdFiles` disk / `MemFiles` test backends), wired to our chunk/actor/digp key codecs. 11 tests passing incl. real on-disk close+reopen persistence. Found and fixed a real bug (open failures were being silently swallowed by copying the reference example's happy-path-only `Output::Ready` handling). fmt+clippy clean on full workspace and on `bol-world --features leveldb-storage`. Merged via PR #8. `Data3D` biome decoder (second half of IMPL-005) not yet started.

## Next: IMPL-006 (Rendering/Linux) starting now.

## Blockers

- None currently. No destructive operations performed.

## 2026-12-29 — Session Resume (post-IMPL-006 handover)

- Read `HANDOVER.md`, `PROGRESS.md`, task registry, and `bol-render` source. Working tree clean at `4c7170d` (main == origin/main).
- Baseline re-verified: `cargo fmt --check` PASS; `cargo test -p bol-render --all-targets` 32/32 PASS with real display `:0.0`.
- Branch created: `feat/wave9-bol-render-renderer-api`.
- Next (from HANDOVER §9): extract `FrameApp` per-frame logic out of `crates/bol-render/src/window.rs` into a public reusable `Renderer` (`new`/`update_camera`/`upload_chunk_meshes`/`render`/`render_and_capture`/`resize`) in `crates/bol-render/src/renderer.rs`; reimplement `FrameApp` on top of it; add direct `Renderer` tests.

## 2026-12-29 — Wave 9 renderer API + real hardware GL (`IMPL-012`)

- Extracted public `Renderer` (`da9bf5b`), fixed 256-byte readback row alignment, moved windowed tests to per-process integration binaries (34 tests now: 31 unit + 3 real-window).
- Fixed CI layer guard (`97f3eb9`, `bol-render` L4 -> `bol-mesh` L3).
- Found and fixed a real graphics defect: `InstanceDescriptor::new_without_display_handle()` made the hardware GL adapter report the surface unsupported, so rendering ran on CPU `llvmpipe` Vulkan. `Renderer::new(window, display_handle)` now takes winit's `OwnedDisplayHandle`; verified selected adapter is hardware GL `radeonsi, kabini, ACO` (backend Gl).
- GL swapchain surfaces are render-attachment-only (reject `COPY_SRC`), so added an offscreen scene target (`create_color_target`) + fullscreen blit `BlitPipeline`; scene renders to the offscreen texture, blit presents to surface, capture reads back from the scene texture. Surface usage is now `RENDER_ATTACHMENT` only.
- `cargo clippy -p bol-render --all-targets -- -D warnings` PASS; `cargo test -p bol-render --all-targets` 34/34 PASS on real display/GPU.
- Next: full workspace fmt/clippy/test, docs sync (HANDOVER/task-registry/UNK/evidence/parity), push/update PR #17 and merge.

## 2026-12-29 — Wave 10 terrain atlas (`IMPL-013`) started

- Branch `feat/wave10-terrain-atlas` from `main@b85ad5a`.
- Plan: new `bol-render/src/atlas.rs` building 4x4 clean-room fallback atlas from `bol-assets` tiles; shader decodes `uv_corner` + `texture_layer_id` to sample the atlas grid; `Renderer::new` binds fallback atlas by default; `Renderer::upload_terrain_atlas(width,height,rgba)` replaces it (validates multiples of 16); new `tests/renderer_atlas.rs` verifies tile selection, corner mapping, invalid uploads; update smoke quads to proper corners + stone tile.

## 2026-12-29 — IMPL-013 terrain atlas implemented

- New `bol-render/src/atlas.rs`: 4x4 (64x64) clean-room fallback atlas from `bol-assets` 16x16 tiles (slot 0 missing checkerboard, 1..=9 catalog blocks, unused slots missing), `tile_index_for_block`, tile size 16 contract.
- Shader now samples atlas using `texture_layer_id` and `uv_corner` in bol-mesh `face_corners` order (0=BL,1=BR,2=TR,3=TL); textureDimensions-derived grid; nearest-safe texel-center quantization; out-of-grid layer -> tile 0.
- `Renderer::new` binds fallback atlas by default; `upload_terrain_atlas(width,height,rgba)` validates 16-multiples/length and keeps old atlas on error; `terrain_atlas_dimensions()`.
- Caught/fixed real UV ordering bug via corner-texel test (uv_corner is Gray-code BL/BR/TR/TL, not binary bits). Smoke quads updated to correct corners + stone tile.
- `bol-render` depends on `bol-assets` (layers.json + workspace docs updated).
- Verified: clippy -p bol-render -D warnings PASS; `cargo test -p bol-render --all-targets` 38/38 PASS (34 unit + 4 integration).
- Next: update task registry/parity/evidence/HANDOVER, full workspace verification, push/PR/merge.

## 2026-12-29 — Wave 10 full verification + PR #18

- Full workspace verification PASS: fmt --check, clippy --workspace --all-targets -D warnings, cargo test --workspace, check_layers, check_public_tree.
- Code commit `5443143` pushed; PR #18 opened. HANDOVER.md rewritten for Wave 10 with next task IMPL-014 (`bol-client` persistent main-thread loop + camera input).

## 2026-12-29 — Wave 11 client loop (`IMPL-014`) started

- Branch `feat/wave11-client-loop` from `main@a2db9e0` (PR #18 merged, main == origin/main).
- Plan: new `bol-client` crate (L5; allowed deps `bol-render`, `bol-mesh`, `bol-world`, `bol-assets`, `bol-core`): `camera_controller` (WASD+arrows movement relative to yaw, mouse delta look with pitch clamp, headless unit tests), `demo_scene` (real `bol-world` `PalettedStorage` subchunk meshed with `bol-mesh::mesh_subchunk` using atlas tile indices), `app` (winit 0.30 `ApplicationHandler` main-thread loop: create `Renderer` in `resumed`, resize/redraw/close/focus/keyboard/raw-mouse events, continuous redraw, optional `--frames N` smoke run), thin `main.rs`.

- Created `crates/bol-client`: `camera_controller` (WASD+arrows relative to yaw, Space/Shift vertical, mouse look with pitch clamp ±(π/2−0.01), movement dt cap 0.25s; 14 unit tests), `demo_scene` (16x16x16 PalettedStorage: bedrock/stone/dirt/grass/sand patch/oak-plank pillar meshed via `mesh_subchunk` with atlas tiles; 4 unit tests), `app` (winit ApplicationHandler main-thread loop: Renderer::new in resumed, resize/redraw/close/Escape/focus/keyboard/raw-mouse, cursor grab Locked->Confined fallback, continuous redraw, `--frames N` smoke mode; 3 arg tests), `main.rs`.
- Registered in workspace Cargo.toml + tools/layers.json as L5 (allowed deps bol-render/bol-mesh/bol-world/bol-assets/bol-core) + docs/architecture/workspace.md.
- `clippy -p bol-client --all-targets -D warnings` PASS; `cargo test -p bol-client` 21/21 PASS.
- Next: real-window `cargo run -p bol-client -- --frames 3` smoke verification (running now), then docs + workspace gates + PR.

- Cursor grab fix during real-window smoke: X11 rejects `Locked` (NotSupported) and initial `Confined` during `Focused(true)` failed before the window was mapped; retrying the grab on subsequent frames succeeds (5-frame smoke run: no warning by frame 3, 5 frames rendered, exit 0).
- Real-window smoke verified: `DISPLAY=:0.0 cargo run -p bol-client -- --frames 5` selects hardware GL `(radeonsi, kabini, ACO)`, atlas 64x64, 1 demo subchunk mesh, renders 5 frames, exits 0.
- Added `crates/bol-client/tests/run_smoke.rs`: spawns `bol-client --frames 3` in a child process (real-window test, skips when headless) + help/bad-arg CLI test.

## 2026-12-29 — IMPL-014 complete, full verification + PR #19

- Full workspace verification PASS: fmt --check, clippy --workspace --all-targets -D warnings, cargo test --workspace (bol-client 23/23: 21 unit + 2 integration), check_layers (15 crates), check_public_tree.
- Code commit `7c05bb1` pushed; PR #19 opened: feat(bol-client): persistent main-thread run loop and camera input.
- Docs sync in progress: task registry IMPL-014, parity SYS-08/SYS-15, evidence EV-026 (X11 cursor grab retry), unknowns count, workspace layering, HANDOVER next task IMPL-015.

- Docs sync completed: task registry (IMPL-014 row, IMPL-006 remaining), parity (SYS-08 client loop/input, SYS-15 input controller tests), evidence EV-026 (X11 cursor grab retry), UNK-012 counts, HANDOVER rewritten for Wave 11 with next task IMPL-015 (opaque/cutout/translucent material passes + per-bucket SubChunkMesh upload).

## 2026-12-29 — Wave 11 merged (IMPL-014)

- PR #19 checks all green (2x check + build); merged into `main` (merge commit, branch deleted), local `main` fast-forwarded, `main == origin/main` verified.
- IMPL-014 complete: `bol-client` L5 persistent main-thread winit run loop + `CameraController` + real `bol-world` demo subchunk, 23/23 tests, real-window hardware GL smoke verified. Next: IMPL-015 (material passes) per HANDOVER.md §9.

## 2026-12-29 — IMPL-015 started (branch feat/wave12-material-passes)

- `bol-render`: `ChunkPipeline` now builds 3 pipelines sharing the shader/layouts: opaque (`fs_main`, REPLACE, depth write), cutout (`fs_cutout` alpha discard < 0.5, REPLACE, depth write), translucent (`fs_main`, `ALPHA_BLENDING`, depth test Less, depth write disabled); `MaterialPass::{Opaque,Cutout,Translucent}`, `MaterialPass::ALL` draw order, `pipeline_for`.
- `bol-render::Renderer`: per-pass GPU mesh buckets `[Vec<GpuMesh>; 3]`, draws opaque -> cutout -> translucent; `upload_chunk_meshes` stays opaque-only compat; new `upload_subchunk_mesh` / `upload_subchunk_meshes`, `mesh_count_for_pass`.
- `bol-assets`: `minecraft:oak_leaves` clean-room cutout tile (deterministic alpha-0 gaps + opaque green pixels); `bol-render::atlas`: `TILE_OAK_LEAVES = 10`, catalog now 10 entries (tile 10, slot 15 still missing).
- Unit tests PASS: bol-assets 5/5, bol-render lib 35/35.
- `bol-render` real-window integration test `crates/bol-render/tests/material_passes.rs` PASS: cutout alpha discard (<0.5), opaque pass unaffected (no alpha test), discarded cutout doesn't write depth, translucent blend over opaque with no depth write (front green + back blue both blend over red), translucent depth-tested against closer opaque, opaque depth test + back-face culling unchanged.
- `bol-client` demo scene updated: palette len 9 / bpb 4, adds oak leaf canopy (x/z 5..=8, y 11..=13, Cutout) and water pond (x/z 2..=5, y 6, Translucent), resolver maps layers, `build_demo_mesh() -> SubChunkMesh`, app uploads via `upload_subchunk_mesh` and logs per-pass mesh counts. `clippy -p bol-client` PASS, `cargo test -p bol-client --all-targets` 23/23 PASS.
- Full workspace gates PASS: fmt --check, clippy --workspace --all-targets -D warnings, cargo test --workspace with DISPLAY=:0.0 (bol-render 40/40 = 35 lib + 5 integration incl. new material_passes; bol-assets 5/5; bol-client 23/23), check_layers (15 crates), check_public_tree.
- Real-window client smoke PASS: `DISPLAY=:0.0 cargo run -p bol-client -- --frames 5` -> hardware GL radeonsi, atlas (64,64), `meshes=3 (demo subchunk pass buffers: opaque=1 cutout=1 translucent=1)`, rendered 5 frames, exit 0.
- Next: commit code path, push branch, open PR, sync docs (task registry IMPL-015, parity SYS-08/SYS-09, evidence EV-027, UNK-012 counts, HANDOVER next task).

## 2026-12-29 — IMPL-015 code committed, PR #22 opened

- Code commit `e9ff7aa` pushed to `feat/wave12-material-passes`; PR #22 opened: feat(bol-render): opaque/cutout/translucent material passes.
- Docs synced: task registry IMPL-015 row + IMPL-006 remaining, parity SYS-08/SYS-09, evidence EV-027 (wgpu 31 multi-entry pipelines + cutout threshold + translucent blend/depth-write), UNK-012 test counts.
- Remaining: rewrite HANDOVER.md for Wave 12 with next task IMPL-016, commit docs, wait PR #22 checks, merge + verify main == origin/main.
- HANDOVER.md rewritten for Wave 12 with next task IMPL-016 (world-driven multi-subchunk client scene + view-frustum culling).

## 2026-12-29 — Wave 12 merged (IMPL-015)

- PR #22 checks all green (2x check + build); merged into `origin/main` (merge commit, branch deleted). `origin/main` verified.
- Started stacked branch `feat/wave13-frustum-culling` from `feat/wave12-material-passes` for IMPL-016; working changes uncommitted.
- IMPL-016 progress: `bol-mesh::frustum` adds `Frustum::from_view_proj` (Gribb-Hartmann, wgpu 0..=1 depth, normalized planes, degenerate-safe) + `Aabb3f::{new,for_subchunk}` + unit tests (7/7 bol-mesh pass); shader adds `@location(3) chunk_origin: vec3<f32>` (vertex buffer slot 1, Instance step, Float32x3 stride 12) and translates `world_pos = local + origin`; pipeline adds instance origin vertex layout + test; renderer adds `PlacedSubChunk`, per-mesh origin/instance-slot, shared origin vertex buffer, `upload_subchunk_mesh_at`/`upload_subchunk_meshes_placed`, `drawn_mesh_count`/`culled_mesh_count`, frustum culling via `Frustum::from_view_proj(camera.view_projection_matrix())` + `Aabb3f::for_subchunk(origin)`; `cargo check -p bol-render --all-targets` passes.

## 2026-12-29 — IMPL-016 implementation complete (pre-commit)

- `bol-mesh::frustum`: `Frustum::from_view_proj([[f32;4];4])` (column-major Gribb-Hartmann, wgpu 0..=1 depth, normalized inward planes, degenerate-safe) + `Aabb3f::{new,for_subchunk}` + 3 new unit tests (bol-mesh 7/7).
- `bol-render`: shader `@location(3) chunk_origin: vec3<f32>` instance attribute; pipeline adds instance-step origin vertex layout (`Float32x3`, stride 12) in slot 1 + unit test; `Renderer` adds `PlacedSubChunk`, shared instance-origin vertex buffer, `upload_subchunk_mesh_at`, `upload_subchunk_meshes_placed`, `drawn_mesh_count`/`culled_mesh_count`, per-frame frustum culling via `Frustum::from_view_proj(camera.view_projection_matrix())`/`Aabb3f::for_subchunk(origin)`.
- New real-window integration test `crates/bol-render/tests/frustum_culling.rs`: PASS (origin translation moves red/green chunks to distinct screen regions, targeted chunk renders centered, off-screen/behind chunks culled with zero pixels and counts 2/0 -> 1/1 -> 1/1 -> 0/2).
- `bol-client`: `demo_scene` adds `build_demo_scene() -> Vec<PlacedSubChunk>` (3x1x3 grid centered on `[0,0,16]`, origins x{-16,0,16} z{0,16,32}, includes world-origin chunk, camera inside center chunk) + unit test; `app.rs` uploads via `upload_subchunk_meshes_placed`, logs `meshes=27 (9 placed subchunks 3x1x3: opaque=9 cutout=9 translucent=9)` and first-frame `frustum culling: drew 18 of 27 mesh bucket(s) (9 culled)`; `RunSummary.subchunk_count` added; `main.rs` summary updated; `tests/run_smoke.rs` updated to assert 27 buckets, 3x1x3 log, per-pass counts, and nonzero culling.
- Hardware GL smoke `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5`: radeonsi, atlas 64x64, meshes=27, drew 18 of 27 (9 culled), rendered 5 frames.
- All workspace gates PASS: fmt --check, clippy --workspace --all-targets -D warnings, DISPLAY=:0.0 cargo test --workspace (bol-mesh 7, bol-render 36 lib + 6 integration = 42, bol-client 22 lib + 2 integration = 24), check_layers, check_public_tree.
- Next: docs sync (task registry IMPL-016, parity SYS-08, evidence EV-028, UNK-012 counts, HANDOVER next task IMPL-017), commit, push, PR, merge.

## 2026-12-29 — IMPL-016 code PR #24 opened, docs synced

- Code commit `22c7932` pushed to `feat/wave13-frustum-culling`; PR #24 opened.
- Docs synced: task registry IMPL-016 row + IMPL-006 remaining; parity SYS-08 (counts 42/24, placed subchunks + frustum culling, remaining limitations); evidence EV-028; UNK-012 counts.
- Remaining: rewrite HANDOVER.md for Wave 13 with next task IMPL-017, commit docs, wait PR #24 checks, merge, verify main == origin/main.
- HANDOVER.md rewritten for Wave 13 with next task IMPL-017 (pure-Rust PNG decoder + resource-pack terrain atlas loader + `--pack-dir`).

## 2026-12-29 — Wave 13 merged (IMPL-016); starting IMPL-017

- PR #24 checks all green; merged into `main` (`503bf5b`), local/remote `main` synced at `503bf5b`.
- Started branch `feat/wave14-pack-atlas` for IMPL-017 (pure-Rust PNG decoder + resource-pack terrain atlas loader + client `--pack-dir`).

## 2026-12-29 — IMPL-017 implementation complete (pre-commit)

- `bol-assets`: new bounded pure-Rust PNG decoder `png.rs` (`decode_png` -> `PngImage` RGBA8; supports 8-bit color types 0/2/3/4/6, all 5 row filters, palette + tRNS, valid CRC32 and zlib checks, rejects unsupported bit depths/interlace/unknown critical chunks/bad filters/palette OOB; caps 8 MiB input, 2048px dims; `flate2` rust_backend added to `bol-assets` from workspace cache; new `AssetError::{Png,Io}`).
- `bol-assets`: new `pack_atlas.rs` (`build_pack_atlas_from_dir`): canonical pack-root confinement + symlink/traversal escape hard errors; reads bounded `textures/terrain_texture.json` via `TerrainTextureAtlasMap`; maps 10 catalog blocks (`PACK_ATLAS_BLOCK_ALIASES`, slots match bol-render 1..=10) through candidate aliases to PNG paths, bounds reads (8 MiB), decodes, resamples nearest-neighbor to 16x16 (top frame for animated strips, HD textures downsampled); per-block fallback to clean-room tile with recorded reason (`PackAtlasFallback`); slot 0/11..15 missing checkerboard. `PackAtlas::{pack_tile_count,fallback_tile_count,pixel,tile_pixel}`.
- `bol-client`: `AppConfig.pack_dir: Option<PathBuf>` + `--pack-dir DIR` CLI option (`USAGE`, parse errors for missing/empty, tests); `ClientError::Assets(String)`; resumed loads pack atlas, uploads via `Renderer::upload_terrain_atlas`, logs pack/fallback counts + each fallback reason, aborts clearly on bad pack; default stays clean-room fallback.
- Tests: `bol-assets` 15 unit tests (10 new: PNG filters/RGB+tRNS/gray+tRNS/gray-alpha/palette+tRNS/malformed+critical/ancillary/bit-depth/dims/filter/palette; pack atlas build/resample HD+animated strip/fallback+JSON errors/traversal+symlink escape/fallback slots) PASS; new real-window test `crates/bol-render/tests/pack_atlas.rs` builds synthetic pack PNG via stored-deflate writer, loads pack atlas, uploads and asserts pack cyan renders on stone slot while sand slot keeps clean-room fallback (PASS). `bol-client` `run_smoke` 3 tests PASS (added `--pack-dir` valid empty pack + malformed pack error; usage test covers missing value).
- Workspace gates PASS: fmt --check, clippy --workspace --all-targets -D warnings, DISPLAY=:0.0 cargo test --workspace (bol-assets 15; bol-render 36 lib + 7 integration = 43; bol-client 22 unit + 3 integration = 25; other crates unchanged), check_layers (15 crates), check_public_tree.
- Next: docs sync (task registry IMPL-017, parity SYS-08/SYS-09, evidence EV-029, UNK-012 counts, HANDOVER next task), commit, push, PR, merge.

## 2026-12-29 — Wave 14 merged; starting IMPL-018 (translucent back-to-front sort)

- PR #27 merged into `main` at `ff0be40`; `main == origin/main`.
- Branch `feat/wave15-translucent-sort` created for `IMPL-018`: per-frame camera-distance sort of `MaterialPass::Translucent` placed meshes (farthest first, stable upload-index tie-break), `Renderer::translucent_draw_order() -> &[usize]`, new per-process real-window `crates/bol-render/tests/translucent_sort.rs`, docs sync.

## 2026-12-29 — IMPL-018 implementation complete (pre-commit)

- `bol-render`: `render_impl` pre-sorts the `MaterialPass::Translucent` bucket each frame farthest-first by squared camera distance to each subchunk AABB center `origin + [8,8,8]` (`subchunk_distance_sq`), tie-break upload index; opaque/cutout keep upload order; per-bucket frustum culling/counts unchanged; new `Renderer::translucent_draw_order() -> &[usize]` (drawn translucent indices in draw order, culled omitted, cleared on upload).
- New per-process real-window test `crates/bol-render/tests/translucent_sort.rs`: overlapping half-alpha green/red quads in plane z=8 uploaded near-first + culled blue at z=160; camera (-6,8,24) aiming (2,8,8) -> order `[1,0]`, green-dominant pixel; camera moved to (14,8,24) same target, no re-upload -> order `[0,1]`, red-dominant pixel.
- Gates PASS: fmt --check; workspace clippy -D warnings; DISPLAY=:0.0 cargo test --workspace (bol-render 36 lib + 8 integration = 44; bol-client 25; bol-assets 15); check_layers (15); check_public_tree; hardware GL `bol-client --frames 5` smoke unchanged (27 buckets, drew 18/27, 9 culled).
- Docs synced: task-registry `IMPL-018` + `IMPL-006` remaining, parity `SYS-08`, evidence `EV-030`, UNK-012 counts, `HANDOVER.md` (next: `IMPL-019` neighbor-aware 3x1x3 demo grid meshing).
- Next: commit, push, PR, checks, merge; then start `IMPL-019` on a fresh branch.

## 2026-12-29 — IMPL-019 implemented (branch arena/a4041360-bol-rust)

- Context on resume: this session's IMPL-016 attempt (PR #26) raced merged PR #24 and IMPL-017 (commit 99eb07e) raced merged PR #27; both were closed/superseded and the branch aligned to origin/main each time (`e616dd0`, `e2ace66`). Before picking the next task, `gh pr list` was checked: PR #28 (translucent sort) was open and later merged; the remaining uncovered limitation from the Wave 14 handover was the naive per-chunk demo meshing, so this wave is IMPL-019 (neighbor-aware multi-subchunk demo meshing). Branch merged origin/main (#28, `af750ee`/`ed581fb`) before docs.
- `bol-client::demo_scene::build_demo_scene` now meshes each `3x1x3` grid cell with real `SubChunkNeighbors` references to the adjacent grid storages on the four horizontal sides (up/down stay empty): shared opaque boundary faces between adjacent subchunks are culled, boundary AO uses real neighbor data, world-edge cells keep exterior faces, cutout/translucent faces are never culled (opaque-against-opaque only). Bucket counts stay 9x3 = 27; `build_demo_mesh` (naive baseline) unchanged for compatibility.
- `bol-mesh`: new `cross_subchunk_neighbor_culls_boundary_face` test pins the `+X` neighbor mapping (block at local `x = 15` drops 6 -> 5 quads when the east neighbor has an opaque block at local `x = 0` same `y`/`z`; unchanged when misaligned).
- Demo tests: scene meshes are no longer nine clones; `demo_scene_is_neighbor_aware` proves strictly less opaque geometry than `9 x build_demo_mesh()`, center cell (4 neighbors) culls more than corner (2), all cells keep all three buckets, scene deterministic.
- Docs synced: task registry IMPL-019 row + IMPL-006 refresh, parity SYS-08, evidence EV-031, UNK-012 counts, HANDOVER rewritten for Wave 16.
- Gates: rustc parse pass on both touched files, <= 100 cols; `check_layers.py` (15 crates) + `check_public_tree.py` OK; no dependency changes; fmt/clippy/workspace tests + real-window runs run on CI/GPU hosts.

## 2026-12-29 — Wave 17 (IMPL-020) in progress: PackStack layering + archive extraction

- Branch `feat/wave17-pack-stack` from `main@7d988b5` (PR #29 neighbor-aware meshing merged).
- `bol-assets`: new bounded in-memory `.mcpack`/`.zip` reader `archive.rs` (`PackArchive::parse/from_file`, STORE+DEFLATE, CRC/header validation, 64 MiB/512 entry/64 MiB decompressed caps, rejects encryption/ZIP64/multi-disk/traversal/duplicates; `AssetError::Archive`). `pack_stack.rs`: real `PackLayer::from_dir` (canonical confinement + symlink rejection), `from_archive`/`from_archive_bytes`/`from_archive_file`, `PackStack::{read,read_bounded}` with priority; `from_entries` kept metadata-only. `pack_atlas.rs`: `build_pack_atlas_from_stack`, `build_pack_atlas_from_dir` delegates. `bol-assets` unit tests 15 -> 27.
- `bol-client`: `PackSource::{Dir,Archive}`, `AppConfig.pack_sources: Vec<PackSource>` (first flag = highest priority), repeatable `--pack-dir`/`--pack-file`, layered loads logged; client unit 24.
- Next: run_smoke layered/archive tests + real-window override render test, full gates, docs sync, commit/PR/merge.

## 2026-12-29 — IMPL-020 implementation complete (pre-commit)

- `bol-assets`: new `archive.rs` bounded pure-Rust STORE/DEFLATE ZIP reader (`PackArchive::parse/from_file`; 64 MiB input, 512 entries, 64 MiB decompressed caps; CRC/size/header checks; rejects traversal/encryption/multi-disk/ZIP64/duplicates; `AssetError::Archive`). `pack_stack.rs`: `PackLayer::{from_dir,from_archive,from_archive_bytes,from_archive_file,read,read_bounded,entry_count}`, `PackStack::{read,read_bounded,layers,len,is_empty}` with priority; `from_entries` metadata-only unchanged; directory symlink escapes hard `UnsafePath`. `pack_atlas.rs`: `build_pack_atlas_from_stack` + `from_dir` wrapper, layered override priority. `bol-assets` unit 15 -> 27.
- `bol-client`: `PackSource::{Dir,Archive}`, `AppConfig.pack_sources`, repeatable `--pack-dir`/`--pack-file` (first flag highest priority), per-layer + atlas logs, layered load errors via `ClientError::Assets`; unit 24 + integration 3 = 27. Real-window `pack_atlas.rs` extended with override-pack magenta stone over base-pack cyan stone; `run_smoke.rs` covers layered dirs, synthetic STORE `.mcpack`, malformed archive, missing/empty flags.
- Gates PASS: fmt --check; workspace clippy -D warnings; DISPLAY=:0.0 cargo test --workspace (bol-assets 27; bol-render 36 lib + 8 integration = 44; bol-client 27; bol-mesh 8); check_layers (15 crates); check_public_tree; hardware GL bol-client --frames 5 (18/27 buckets drawn, 9 culled).
- Docs synced: task-registry `IMPL-020` + `IMPL-006`, parity `SYS-08`/`SYS-09`, evidence `EV-032`, UNK-012 counts, HANDOVER (next `IMPL-021` tile-safe atlas mip chain + shader explicit LOD).
- Next: commit, push, PR, checks, merge; then start `IMPL-021` on fresh branch.

## 2026-12-29 — Wave 17 merged; starting IMPL-021 (tile-safe atlas mip chain + shader explicit LOD)

- PR #31 merged into `main`; `main == origin/main` verified after pull.
- Branch `feat/wave18-atlas-mipmaps` created for `IMPL-021`:
  - `bol-render::atlas`: `generate_tile_mip_chain` per-tile 2x2 box-average 5-level pyramid for any multiple-of-16 atlas (`64x64` -> `64,32,16,8,4`, tile edge `16..1`), no cross-tile bleed; `AtlasMipError`.
  - `bol-render::texture`: `upload_rgba8_mipmapped` uploading all levels with nearest sampling (keep `upload_rgba8` unchanged single-level).
  - `bol-render::renderer`: default fallback atlas + `upload_terrain_atlas` use mipmapped upload; add `terrain_atlas_mip_levels()`.
  - `bol-render::shader`: explicit LOD from continuous `tile_uv` derivatives (`dpdx`/`dpdy`) because the current floor-snapped texel UV has ~zero implicit derivatives; sample chosen integer level at its texel center with `textureSampleLevel` (tile-safe, nearest).
  - Tests: atlas unit tests (dims/count/box avg/no bleed/errors), new real-window `crates/bol-render/tests/atlas_mipmaps.rs` (black/white 1px checker renders uniform gray when minified and crisp when magnified), docs sync.

## 2026-12-29 — IMPL-021 implementation complete (pre-commit)

- `bol-render::atlas`: `TILE_MIP_LEVELS = 5` + `generate_tile_mip_chain(width,height,rgba)` per-tile 2x2 box-average pyramid (`(a+b+c+d+2)/4` per RGBA channel, never across tile boundaries; `AtlasMipError::{ZeroSized,NotTileAligned,SizeMismatch}`); 3 new unit tests (64x64/32x64 dims, exact averaging/rounding + adjacent red/blue tile purity, bad dims/lengths).
- `bol-render::texture`: `GpuTexture.mip_level_count`; `TextureUploadError::{EmptyMipChain,MipLevelMismatch,TooManyMipLevels}`; `upload_rgba8_mipmapped` validates chain + writes all levels with nearest mag/min/mipmap sampler; 2 new unit tests (shape/length validation, GPU 5-level roundtrip). Existing `upload_rgba8`/color/depth single-level unchanged.
- `bol-render::renderer`: shared `upload_terrain_atlas_texture` generates mips + uploads for fallback (`Renderer::new`) and `upload_terrain_atlas`; `terrain_atlas_mip_levels() -> u32`; error mapping + previous-atlas-on-error preserved.
- `bol-render::shader`: `sample_terrain` explicit LOD from `dpdx`/`dpdy` of continuous `tile_uv` (*16, max lengths, `ceil(log2(max(footprint,1)))`, clamped to `textureNumLevels-1`), per-level dims/tile grid/texel-center snap, `textureSampleLevel`; shared by `fs_main`/`fs_cutout`, layer fallback to tile 0 preserved.
- Tests: bol-render lib 36 -> 41; new real-window `crates/bol-render/tests/atlas_mipmaps.rs` (fallback 5 mips; 64x64 checker tile near crisp black/white, far 244 units >5 texels/px uniform mid-gray) -> integration 8 -> 9, bol-render total 50/50. Existing 8 integration binaries pass unchanged.
- Gates PASS: fmt --check; workspace clippy `-D warnings`; DISPLAY=:0.0 cargo test --workspace; check_layers (15 crates); check_public_tree; hardware GL bol-client --frames 5 (27 buckets, 18 drawn / 9 culled).
- Docs synced: task-registry `IMPL-021` + `IMPL-006` remaining + merged branch statuses; parity `SYS-08`/`SYS-09`; evidence `EV-033`; UNK-012 counts; HANDOVER next task `IMPL-022` (per-face block texture layers + grass side/bottom slot + pack aliases).
- Next: commit, push, PR, checks, merge; then start `IMPL-022` on fresh branch.

## 2026-12-29 — Wave 18 merged; starting IMPL-022 (per-face block texture layers)

- PR #33 merged into `main`; `main == origin/main` verified after pull.
- Branch `feat/wave19-per-face-tiles` created for `IMPL-022`:
  - `bol-assets::fallback`: clean-room procedural `minecraft:grass_block_side` tile (dirt base + green top band) in a new slot 11.
  - `bol-render::atlas`: `TILE_GRASS_SIDE = 11`, add `("minecraft:grass_block_side", TILE_GRASS_SIDE)` to `FALLBACK_TILE_BLOCKS` (11 entries); fallback atlas fills slot 11.
  - `bol-assets::pack_atlas`: add `("minecraft:grass_block_side", TILE_GRASS_SIDE, &["grass_side", "grass_block_side"])` alias catalog entry (11 entries; fallback counts 10 -> 11 for empty pack; update tests/smoke expectations).
  - `bol-mesh::mesher`: per-face texture layer on `BlockRenderInfo` (e.g. `face_texture_layers: [u16; 6]` indexed by `Face as usize` + helper), mesher emits per-face layer, translucent same-material cull uses face-resolved layer; update literals/tests.
  - `bol-client::demo_scene`: grass block resolves Up=4, Down=3 (dirt), four sides=11; tests updated/added.
  - Gates + docs sync (`IMPL-022`, parity, EV-034, UNK-012, HANDOVER next task), PR/merge.

## 2026-12-29 — IMPL-022 implementation complete (pre-commit)

- `bol-assets::fallback`: clean-room `minecraft:grass_block_side` tile (dirt base + jagged green turf band in image rows 0..=3); unit test top green / body dirt.
- `bol-render::atlas`: `TILE_GRASS_SIDE = 11`, `FALLBACK_TILE_BLOCKS` 11 entries, fallback atlas slots 0..=11 (slot 11 col 3 row 2), docs/tests updated.
- `bol-assets::pack_atlas`: alias entry `("minecraft:grass_block_side", 11, &["grass_side","grass_block_side"])`; empty-pack fallback 11; tests updated (29 total) + layered base/override/alt-alias test.
- `bol-mesh`: `BlockRenderInfo.face_texture_layers: [u16; 6]`, `uniform()`, `texture_layer_for_face()`, `Face::opposite()`, `PackedChunkVertex::face()`; mesher emits per-face layer and culls translucent touching face pair; 3 new tests (11 total).
- `bol-client::demo_scene`: grass resolves Down=3/Up=4/sides=11, others uniform via `BlockRenderInfo::uniform`; demo layer set includes side tile; new grass per-face mesher test (25 unit + 3 integration = 28); `run_smoke` expects 11 fallback tiles.
- `bol-render::shader`: upright V mapping (`corner_v = select(1.0, 0.0, uv_corner >= 2u)`) fixing vertically mirrored side textures (WebGPU v=0 = data row 0 = image top); `renderer_atlas` corner/missing expectations updated.
- `bol-render/tests/pack_atlas.rs`: real-window synthetic grass pack (slots 4/3/11, split top-green/bottom-brown side PNG) renders upright side + green top + brown bottom via `texture_layer_for_face`.
- Gates PASS: fmt --check; workspace clippy `-D warnings`; DISPLAY=:0.0 cargo test --workspace (bol-render 50, bol-client 28, bol-assets 29, bol-mesh 11); check_layers (15 crates); check_public_tree; hardware GL bol-client --frames 5 (27 buckets, 18 drawn / 9 culled).
- Docs synced: task-registry IMPL-022 + IMPL-006 remaining + IMPL-021 merged PR #33; parity SYS-08/SYS-09; evidence EV-034; UNK-012 counts; HANDOVER next task IMPL-023 (manifest.json integration into PackLayer/PackStack/client).
- Next: commit, push, PR, checks, merge; then start IMPL-023.

## 2026-12-29 — IMPL-037 implemented (per-face biome tint overrides + clean-room tint palettes)

- Eighth concurrent race: PR #34 (another agent's IMPL-022, per-face grass tiles with a `face_texture_layers: [u16; 6]` design + upright side UV) merged into main mid-flight while this session's PR #35 (same IMPL-022 incl. tints) was open; #35 closed as superseded for its tile scope, branch reset to `main@4d8d2a6`. Open PRs re-checked: #36 (IMPL-023 pack manifest validation, claimed), #37 (Data3D port, claimed). Chose the remaining delta as IMPL-037: per-face tint overrides + tint palettes on top of #34's per-face tiles.
- `bol-mesh`: `BlockRenderInfo` gains `face_tint_overrides: FaceTintOverrides` (`top`/`bottom`/`sides: Option<FaceTintSpec>` with `tint_rgb`/`tinted`) + `tint_for_face(face)`; the quad loop sets `FLAG_TINTED` per face and packs the face tint; 12-byte vertex layout unchanged; per-face tint test + block-level tint regression test; unit 11 -> 13.
- `bol-client`: `demo_scene` documents the clean-room palette (`GRASS_TINT_RGB`/`LEAVES_TINT_RGB`/`WATER_TINT_RGB`); `resolve_block` tints the grass top only (top override; side band + dirt pre-colored) and leaves/water at block level; resolver tint test; unit 25 -> 26 (29 with integration). Shader needed no change (`sampled.rgb * in.tint` survived the IMPL-022 upright-V edit).
- `bol-render`: new real-window `tests/per_face_tint.rs` (white pack `grass_top` x green tint renders green-dominant from above; red `grass_side` untinted from the horizon; one uploaded mesh, camera-only change); integration 9 -> 10 = 51. No bol-assets change this wave.
- Docs synced: registry `IMPL-037` + `IMPL-006`, parity `SYS-08`/`SYS-09` (counts 51/29/13), evidence `EV-047`, UNK-012 counts, HANDOVER rewritten for Wave 21 (next: `IMPL-025` camera-radius world streaming with a bounded `std::thread` worker).
- Gates: `check_layers.py` (15 crates) + `check_public_tree.py` OK; rustc parse (lib + `--test`) + <= 100-col pass on all touched files; fmt/clippy/workspace tests + real-window runs on CI/GPU hosts.
## 2026-12-30 — Wave 23 (IMPL-026) per-quad translucent sorting implemented (pre-gates)

- Branch `feat/wave23-translucent-triangle-sort` from `main@4d8d2a6`; preserves all pre-existing work.
- `bol-render::translucent` (new public module): `QUAD_INDEX_COUNT = 6`, `TranslucentSortError::{IndexCountNotMultipleOfSix, IndexOutOfBounds}`, `validate_translucent_indices`, `sort_translucent_indices(vertices, indices, origin, view_position)` groups each quad's six indices, computes the world-space centroid (`origin + unique local vertex positions`), sorts farthest-first by squared camera distance with original-quad-index deterministic tie-break, and preserves each quad's six indices verbatim (diagonal flip/winding intact). Rejects non-multiple-of-six and out-of-bounds indices (including indices with no vertices). 4 unit tests cover camera-side flip, deterministic ties/coincident centroids, validation errors (incl. empty vertices/indices), and error messages.
- `bol-render::mesh_upload`: `TranslucentGpuMesh` stores CPU vertex/index copies and a `Uint32` index buffer with `INDEX | COPY_DST`; `upload_translucent_mesh_buffer` validates before creating buffers and returns `Ok(None)` only for empty indices.
- `bol-render::renderer`: `PlacedGeometry::{Static, Translucent}`; opaque/cutout/`upload_chunk_meshes` static path unchanged; translucent buckets retain CPU data, and `render_impl` re-sorts visible translucent buckets per frame by camera position and writes only their dynamic index buffers before draw. `RendererError::InvalidTranslucentMesh` added; `upload_subchunk_mesh(es)/_at/_placed` validate translucent indices before mutating state, preserve the previous scene on error, and return `Result<usize, RendererError>`. `translucent_draw_order` bucket semantics unchanged.
- `bol-client::app`: handles upload error via `ClientError::Renderer` instead of ignoring.
- Tests extended: real-window `tests/translucent_sort.rs` scenarios 3-4 prove two overlapping quads inside the SAME subchunk bucket flip green/red-dominant pixel composite when the camera moves without re-upload; `tests/material_passes.rs` verifies malformed translucent uploads return `InvalidTranslucentMesh` and leave previous geometry bound/renderable. All existing upload callers updated to handle `Result`.
- Targeted checks so far: `cargo fmt --all -- --check` PASS; `cargo check --workspace --all-targets` clean; `cargo test -p bol-render --lib` 45/45 PASS; hardware GL `DISPLAY=:0.0 cargo test -p bol-render --test translucent_sort` PASS; `DISPLAY=:0.0 cargo test -p bol-render --test material_passes` PASS.
- Full gates PASS: `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (bol-render 45 lib + 9 integration = 54; bol-client 25 lib + 3 integration = 28; bol-assets 29; bol-mesh 11; bol-world 5; all green 0 failures); `python3 tools/check_layers.py` (15 crates); `python3 tools/check_public_tree.py`; hardware GL `DISPLAY=:0.0 cargo run -q -p bol-client -- --frames 5` exit 0 (radeonsi GL, 27 buckets, frame 1 drew 18/27, 9 culled).
- Docs synced: task-registry `IMPL-026` (`READY_FOR_REVIEW`) + `IMPL-006` remaining/implemented; parity `SYS-08` (`bol-render` 54 + per-quad sorting notes); evidence `EV-039` (chosen next after main's EV-034 to avoid open-branch EV-035..038 collisions); `UNK-012` counts/notes; `HANDOVER.md` rewritten for Wave 23 with next task `IMPL-027` (Data3D + full chunk-column assembly with signed subchunk Y keying).
- Committed `c3d12bb` on `feat/wave23-translucent-triangle-sort`, pushed, opened unmerged PR #44 (`https://github.com/AmirShafi6819/BOL-rust/pull/44`); CI fully green (`build` + 2 `check` jobs pass). Also confirmed PR #37 CI fully green (`build` + 2 `check` jobs pass) at `234715f`.
- Next: docs follow-up commit recording PR #44/CI status, then start next system `IMPL-027` (Data3D + full chunk-column assembly with signed subchunk Y keying) on a fresh branch from `main`; do not merge PR #44.
## 2026-12-30 — Wave 22 start: IMPL-025 dynamic subchunk-window streaming (branch `feat/wave22-chunk-streaming`)

- Branch created from `main@4d8d2a6` (PR #42 left open/unmerged on `feat/wave21-cutout-mipmaps`).
- Next task chosen from `IMPL-006` remaining gap: client still renders a fixed `3x1x3` demo grid with no dynamic chunk loading.
- Plan: new `bol-client::streaming` (`ChunkPos`, `ChunkStreamer`, `StreamUpdate`) streams a configurable horizontal window around the camera's floor-divided subchunk center, loads chunks through a caller-provided loader, neighbor-meshes only loaded window chunks (loaded-neighbor culling, no unloaded-border culling), skips re-meshing while the center is unchanged, and replaces the renderer's placed mesh set when the window shifts. Client uses radius `1` centered on initial camera `(8, 13.5, 24)` -> center chunk `(0, 1)` so initial `3x1x3` scene/logs stay identical. Real-window test extension proves streamed mesh replacement on GPU. Docs: `IMPL-025`, parity, `EV-037`, UNK-012 counts, HANDOVER/PROGRESS; PR left unmerged.

## 2026-12-30 — Wave 22 implementation complete: IMPL-025 dynamic horizontal subchunk streaming

- New `crates/bol-client/src/streaming.rs`: `ChunkPos` (floor-divided X/Z + world origin), `StreamUpdate`, `ChunkStreamer` (`(2r+1)^2` window around camera center, same-center fast path skips loader/remesh, loader returns `Option<PalettedStorage>`, loaded-coord added/removed stats, loaded-neighbor-only neighbor meshing, deterministic row-major `PlacedSubChunk` scene + non-empty bucket count). 4 unit tests added (`bol-client` lib 25 -> 29, total 32 with 3 integration).
- `bol-client::app` now seeds radius `1` at initial camera `(8, 13.5, 24)` -> chunk `(0, 1)` (identical initial 9 subchunks / 27 buckets / logs), and on camera chunk-boundary crossing rebuilds the window and replaces the renderer scene via `upload_subchunk_meshes_placed`, logging `stream window -> chunk (x, z) ... (+added, -removed, generation N)`.
- Real-window proof: extended `crates/bol-render/tests/frustum_culling.rs` replaces the placed scene with a single shifted red chunk (`uploaded=1`, `mesh_count=1`, camera x=16), asserting drawn=1/culled=0, zero green pixels from old window, red pixels rendering — passed on hardware GL radeonsi.
- Gates PASS: `cargo fmt --all -- --check`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (40 test-result groups all ok, 0 failures: bol-render 41 lib + 9 integration = 50, bol-client 29 lib + 3 integration = 32, bol-mesh 11, bol-assets 29); `check_layers.py` (15 crates); `check_public_tree.py`; hardware GL `bol-client --frames 5` (radeonsi, atlas 64x64, 27 buckets, 18 drawn / 9 culled, exit 0).
- Docs synced: task-registry `IMPL-025` + `IMPL-006`; parity `SYS-08`; evidence `EV-037`; `UNK-012`; `HANDOVER.md` rewritten for Wave 22.
- Next: commit, push branch, open unmerged PR, verify CI, report.
- PR opened unmerged: #43 `feat(client): stream dynamic horizontal subchunk window (IMPL-025)` (https://github.com/AmirShafi6819/BOL-rust/pull/43); commit `2ea18ea`; docs updated with PR number and pushed.
- CI on PR #43 (`2a77105`): `build` pass (3m31s), both `check` jobs pass; mergeable, left open/unmerged for review.
## 2026-12-29 — PR integration delivery + Wave 21 start (IMPL-024 cutout-aware mipmaps)

- PR safety audit + dedicated integration branches delivered (not merged; main untouched at `4d8d2a6`): PR #41 tint subset (`feat/pr35-biome-tint-palette`, `1a2b184`; closes gap from closed PR #35), PR #40 capture/fps/window flags port of #23 (`ad5b813`), PR #38 gameplay/world packet codecs port of #21 (`a481611`), PR #37 Data3D/`level.dat` codecs port of #25 (`01fee40`). Concurrent duplicate PR #39 fails CI (`check` fmt + `build` missing `face_tint_overrides` in `pack_atlas.rs:421`) and is not merged.
- Branch `feat/wave21-cutout-mipmaps` from `main@4d8d2a6` for `IMPL-024`:
  - `bol-render::atlas`: `generate_tile_mip_chain` API/5 levels/opaque-water mip bytes unchanged; binary alpha base tiles (`0`/`255`, both present) use cutout-aware mips (majority threshold -> 0/255 alpha, opaque-only RGB average) so cutout foliage keeps coverage without gray/transparent-RGB bleed.
  - Tests: `bol-render` atlas unit 6 -> 8 (`tile_mip_chain_preserves_cutout_alpha_and_ignores_transparent_rgb`, `fallback_leaves_mips_keep_binary_alpha`); real-window `atlas_mipmaps.rs` adds cutout slot rendered via cutout pipeline (near white + dark holes, far bright white not gray alpha-128).
  - Docs: `EV-036`, task registry `IMPL-024` + `IMPL-006`, parity SYS-08 counts, UNK-012 counts, HANDOVER mip limitation; focused code/docs only.
  - Validation PASS: `cargo fmt --all -- --check`; `cargo check --workspace`; `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`; `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` (`bol-render` 43 lib + 9 integration = 52; `bol-client` 25 lib + 3 integration = 28; `bol-mesh` 11; `bol-assets` 29; 0 failures); `check_layers` (15 crates); `check_public_tree`; hardware GL `bol-client --frames 5` exit 0 (27 buckets, 18/27 drawn, 9 culled).
  - Branch pushed (`885599c`, docs PR-number update to follow); PR #42 opened targeting `main`, left unmerged.
## 2026-12-29 — Wave 20 start: IMPL-023 manifest-driven pack metadata (`feat/wave20-pack-manifest`)

- Base: `main@4d8d2a6` (Wave 19 / PR #34 merged; `main == origin/main`).
- Planned steps:
  1. `bol-assets::manifest`: `PackManifest::parse_bytes` bounded UTF-8/size wrapper + test.
  2. `bol-assets::pack_stack`: optional `manifest: Option<PackManifest>` on `PackLayer`; load/validate `manifest.json` (bounded, traversal-safe) in `from_dir` / archive constructors; `from_archive` returns `Result<Self>`; reject malformed/non-resource-pack manifests; `manifest()` accessor; tests (dir/archive/absent/malformed/non-resource/bad-uuid/unsupported-version/symlink escape/metadata-only).
  3. `bol-client::app`: log parsed manifest metadata per layer; `run_smoke` valid-manifest + malformed-manifest scenarios.
  4. Gates + docs sync (`IMPL-023`, `IMPL-006` remaining, parity `SYS-09`, `EV-035`, `UNK-012`, handover, progress) + commit/PR/merge.

### IMPL-023 Step 1–2 done (disk persisted)
- `manifest.rs`: `PackManifest::parse_bytes` (size cap + UTF-8) and assertions in existing manifest test.
- `pack_stack.rs`: `PackLayer.manifest: Option<PackManifest>`, `manifest()` accessor, `from_dir`/`from_archive` load+validate optional root `manifest.json` (bounded 256 KiB, canonical containment, rejects non-resource packs), `from_archive` now returns `Result<Self>`; 5 new tests (dir present/absent, invalid variants, archive, metadata-only, symlink manifest escape) — `bol-assets` lib **34 passed** (was 29).
- Next: Step 3 `bol-client` manifest logging + run_smoke scenarios.

### IMPL-023 Step 3 done (disk persisted)
- `bol-client/src/app.rs`: after each `pack layer N` log, logs `bol-client: pack layer N manifest: "name" version=x.y.z (format_version=F, uuid=..., resources=true)` when the layer has a parsed manifest; added `format_layer_manifest` helper + unit test (`bol-client` lib 25 -> 26).
- `bol-client/tests/run_smoke.rs`: valid `--pack-dir` now includes `manifest.json` (asserts entry count 2 and manifest log), malformed manifest and non-resource manifest scenarios fail with clear `asset pack error:` stderr; `--pack-file` archive includes manifest and asserts manifest log (integration 3 passed, 29 total with lib).
- Next: full workspace gates.

### IMPL-023 complete (pre-commit)
- Gates PASS: fmt --check; workspace clippy -D warnings; DISPLAY=:0.0 cargo test --workspace (bol-render 50, bol-client 29 [26 lib + 3 integration], bol-assets 34, bol-mesh 11); check_layers (15 crates); check_public_tree; hardware GL bol-client --frames 5 (27 buckets, 18 drawn / 9 culled).
- Docs synced: task-registry IMPL-023 + IMPL-006 remaining + IMPL-022 merged PR #34; parity SYS-08/SYS-09; evidence EV-035; UNK-012 counts; HANDOVER next task IMPL-024 (cutout-aware tile mipmaps in bol-render::atlas).
- Next: commit, push, PR, checks, merge; then IMPL-024 on fresh branch.
## 2026-12-30 — Wave 25 (IMPL-028) level.dat codec + file I/O + WorldDirectory integration started

- Branched `feat/wave25-world-leveldat` from `main@4d8d2a6` (PR #45 remains unmerged at `7d36fb8`, PR #37 unmerged at `234715f`; `main == origin/main` verified).
- Verified upstream format: pinned `pmmp/PocketMine-MP@5.44.3` `src/world/format/io/data/BedrockWorldData.php` writes `i32 LE` storage version (`WorldDataVersions::STORAGE = 10`) + `i32 LE` NBT byte length + uncompressed Disk LE NBT root compound; `load()` rejects files `<= 8` bytes, reads NBT from offset 8, and validates NBT `StorageVersion`/`NetworkVersion` (header version ignored on load).
- Plan: new `crates/bol-world/src/level_dat.rs` (ported/hardened from PR #37: bounded decode/encode, 8-byte header, exact length, 16 MiB cap, typed errors, metadata accessors, bounded file read + atomic temp+rename write), re-exports in `lib.rs`, `WorldDirectory` (`level.dat` + `db/`) + `is_valid_world_dir` + error type in `storage.rs` under `leveldb-storage`, integration tests with independent golden bytes/malformed/file-I/O + real on-disk world directory reopen; sync task registry/parity/evidence EV-041/open-unknowns/taxonomy/HANDOVER/PROGRESS.

## 2026-12-30 — IMPL-028 implementation complete (pre-commit)

- `crates/bol-world/src/level_dat.rs`: `LevelDat` (`format_version`, `data`), strict `decode`/`encode` (8-byte header, exact length, 16 MiB cap, compound root, trailing-byte check), typed `LevelDatError`/`LevelDatFileError`, 13 metadata accessors, bounded `read_from_file` (metadata size check + capped `take` read), atomic `write_to_file` (same-dir temp + sync + rename + cleanup).
- `crates/bol-world/src/lib.rs`: module + re-exports of constants/types/errors, plus `WorldDirectory`/`WorldDirectoryError`/`WORLD_DB_DIR_NAME`/`is_valid_world_dir` under `leveldb-storage`.
- `crates/bol-world/src/storage.rs`: `WorldDirectory` (`level.dat` + `db/`) wrapping `WorldStore<StdFiles>`, open/create, metadata read/write, store mut borrow, close; 2 feature-gated on-disk world-directory tests (create/close/reopen with chunk+actor records + metadata rewrite; missing-world rejection + `is_valid_world_dir` layout).
- `crates/bol-world/tests/level_dat.rs`: 5 integration tests with independent 329-byte synthetic golden fixture, wrong-type accessors, malformed header/payload matrix, encode cap + atomic overwrite preserving existing file, bounded file I/O.
- Gates PASS: `cargo fmt --all -- --check`; workspace clippy `-D warnings`; `bol-world --features leveldb-storage` clippy; `DISPLAY=:0.0 cargo test --workspace` (bol-world 5 lib + 5 integration; bol-client 28; bol-render 50; bol-assets 29; bol-mesh 11); `bol-world --features leveldb-storage` (13 lib + 5 integration); `check_layers` (15 crates); `check_public_tree`; hardware GL `bol-client --frames 5` exit 0 (27 buckets, 18/27 drawn, 9 culled).
- Docs synced: task-registry `IMPL-028` (`READY_FOR_REVIEW`); parity `SYS-05`; evidence `EV-041`; `UNK-006`; taxonomy `BOL.03.05`/`BOL.07.06`; `HANDOVER.md` updated.
- Next: commit on `feat/wave25-world-leveldat`, push, open unmerged PR, watch CI checks, report.

## 2026-12-30 — Wave 26 (IMPL-029) world lifecycle started

- Branched `feat/wave26-world-lifecycle` from `feat/wave25-world-leveldat@40ae4a8` (IMPL-028 stays on unmerged PR #46; `main == origin/main == 4d8d2a6`).
- Verified pinned PMMP `5.44.3`: `LevelDB::generate` creates `db/` then writes `level.dat`; `BedrockWorldData::generate` fields/defaults (Difficulty 2, GameType 0, Generator flat=2/infinite=1, NetworkVersion, RandomSeed Long, SpawnX/Y/Z, StorageVersion 10, Time 0, booleans, lastOpenedWithVersion list, generatorName `flat`/`normal`, generatorOptions); `WorldCreationOptions` defaults spawn `(256,70,256)` and difficulty `2`; `load` requires inline `StorageVersion` and `NetworkVersion` and rejects values greater than supported; `save` refreshes `NetworkVersion`, `StorageVersion`, `lastOpenedWithVersion`; `LevelDB::isValid` = `level.dat` file + `db/` dir.
- Plan: add `WorldCreationOptions`/`WorldGenerator`/`LevelDat::new_world`/`validate_world_metadata`/`mark_saved` in `level_dat.rs` with typed validation errors; add `WorldDirectory::{create,open_existing,save,delete}` + errors and lifecycle-only safety checks (reject non-empty/non-world targets, symlink root, rollback partial creation); tests; docs `IMPL-029`/`EV-042`.

## 2026-12-30 — IMPL-029 implementation complete (pre-commit)

- `level_dat.rs`: `WorldGenerator`/`WorldCreationOptions` (PMMP `5.44.3` defaults + builders), `target_version_array`, `LevelDat::new_world` (30 tags incl. all PMMP `generate` fields), `validate_world_metadata` (required inline `StorageVersion`/`NetworkVersion`, future-version rejection, legacy acceptance), `mark_saved` version refresh; new typed errors `MissingRequiredTag`, `UnsupportedStorageVersion`, `UnsupportedNetworkVersion`.
- `storage.rs`: `WorldDirectory::{create,open_existing,save,delete}` + `WorldDirectoryError::{Metadata,AlreadyExists,NotAWorld}`; non-empty/non-dir/existing-world rejection, absent/empty-dir create with rollback, validated open without creating, DB flush + atomic metadata rewrite on save, symlink-free layout-only delete with `false` for missing paths.
- `lib.rs`: re-exports new constants/enums/options/helper.
- Tests: `bol-world` default 5 lib + 7 `level_dat` integration (5 -> 7); feature `leveldb-storage` 16 unit (13 -> 16 lifecycle tests).
- Gates PASS: `cargo fmt --all -- --check`; workspace clippy `-D warnings`; feature `bol-world` clippy; `DISPLAY=:0.0 cargo test --workspace`; `cargo test -p bol-world --features leveldb-storage`; `check_layers` (15 crates); `check_public_tree`; hardware GL `bol-client --frames 5` exit 0 (27 buckets, 18/27 drawn, 9 culled).
- Docs synced: task-registry `IMPL-029` (`READY_FOR_REVIEW`); parity `SYS-05`; evidence `EV-042`; `UNK-006`; taxonomy `BOL.07.06`; `HANDOVER.md` updated.
- PR #48 opened against `main` (unmerged); docs sync commit updates registry/handover PR number and triggers PR CI checks.

## 2026-12-30 — Wave 27 (IMPL-030) world discovery/listing started

- Branched `feat/wave27-world-listing` from `feat/wave26-world-lifecycle@aeb565e` (IMPL-028/029 stay on unmerged PR #46/#48; `main == origin/main == 4d8d2a6`).
- Plan: add `list_worlds(worlds_root) -> Result<WorldList, WorldDirectoryError>` + `WorldInfo`/`SkippedWorld`/`WorldList` in `storage.rs` (feature `leveldb-storage`): scan real directories (ignore files/symlinks), skip dirs without `level.dat` file + `db/` dir (`NotAWorld`), bounded decode + `validate_world_metadata` each world (`LevelDat`/`Metadata` errors skipped, not fatal), sort valid worlds by `LastPlayed` descending then `LevelName` then path, skipped paths deterministic; tests for sorted listing, skip reasons, ignored files/symlinks, missing/file root errors; docs `IMPL-030`/`EV-043`.

## 2026-12-30 — IMPL-030 implementation complete (pre-commit)

- `storage.rs`: added `WorldInfo`, `SkippedWorld`, `WorldList`, `list_worlds`; scans only real directories (ignores files/symlinks), validates each layout + bounded `level.dat` + inline metadata, reports corrupt candidates in `skipped`, sorts worlds by `LastPlayed` desc then `LevelName` then root path; root read errors propagate `Io`.
- `lib.rs`: re-exports `WorldInfo`, `SkippedWorld`, `WorldList`, `list_worlds` under `leveldb-storage`.
- Tests: feature `leveldb-storage` unit 16 -> 17 (`list_worlds_sorts_valid_worlds_and_reports_skipped_candidates` with time/name/path tie-breaks, missing-db/malformed/missing-NetworkVersion skip errors, ignored file/symlink, missing/file/empty roots).
- Docs synced: task-registry `IMPL-030`, parity `SYS-05`, evidence `EV-043`, taxonomy `BOL.07.06`, `HANDOVER.md`.
- PR #49 opened against `main` (unmerged); docs sync commit records PR number and triggers PR CI.

## 2026-12-30 — Wave 28 (IMPL-031) modern actor storage started

- Reviewed all 17 open PRs and posted verdicts (stacked world PRs #46/#48/#49 approved merge order; #47 preferred IMPL-027; #38 canonical duplicate of #21; #40 supersedes #23; #39 preferred over #41 with CI workflow hunk removed; #45/#25/#37 superseded).
- Branched `feat/wave28-actor-storage` from `feat/wave27-world-listing@51235c6` (stacked; `main == origin/main == 4d8d2a6`).
- Verified format from Microsoft Learn "Actor Storage" (modern `digp<chunk key>` digest + global `actorprefix<8-byte storage key>` uncompressed LE NBT records) and `bedrock-crates/bedrock-rs` level actor module (digest = flat array of 8-byte keys, length multiple of 8; two corpus-proven storage-key derivation formulas keyed on `internalComponents`; embedded `EntityStorageKeyComponent.StorageKey` preference; `0x41` digest version = 1 byte).
- Plan: add `bol-world::actors` codec (`ActorStorageKey`, `derive_actor_storage_key`, record-fallback derivation, `ActorDigest` unique ordered set, `ActorRecord` NBT LE unnamed compound with caps, digest-version byte), feature-gated `WorldStore` actor methods + `ChunkActors` resilient load, unit + integration + on-disk WorldDirectory lifecycle tests, docs `IMPL-031`/`EV-044`.

## 2026-12-30 — IMPL-031 implementation complete (pre-commit)

- `bol-nbt`: added `Tag::RawString(Vec<u8>)` so non-UTF-8 `TAG_String` payloads (actor embedded `StorageKey` bytes) round-trip losslessly in Disk LE and Network LE; valid UTF-8 still decodes to `Tag::String`; new raw string in existing roundtrip test.
- `bol-world::actors`: added `ActorStorageKey`, derivation formulas A/B, `ActorRecord` (LE NBT cap/root/no-trailing), embedded key preference, `stamp_new_actor` with atomic validation, `ActorDigest` unique ordered keys (BTreeSet), flat 8-byte digest codec with 512 KiB cap, one-byte `0x41` version codec, `actorprefix` key codec, typed `ActorError`; exported in lib.
- `bol-world::storage` (`leveldb-storage`): added `ActorStoreError`, `ChunkActors`, `WorldStore::{load_actor_digest,save_actor_digest,load_actor_record,save_actor_record,delete_actor_record,add_actor,remove_actor,load_chunk_actors,load_actor_digest_version,save_actor_digest_version}`; `add_actor` preflights full-digest capacity before record write; missing digest/record semantics typed; exported in lib.
- Tests: new `crates/bol-world/tests/actor_storage.rs` (always-on codec + feature-gated WorldDirectory reopen/remove); `bol-world` feature unit 24 total (5 actors, 14 storage incl. full-digest capacity), `level_dat` 7 unchanged; `bol-nbt` 4.
- Gates passed: fmt, workspace clippy, feature clippy, workspace tests, bol-world feature tests (24+2+7), check_layers 15 crates, check_public_tree, hardware GL client smoke exit 0 (radeonsi, 27 buckets, 18 drawn, 9 culled).
- Docs synced: task-registry `IMPL-031`, evidence `EV-044`, parity `SYS-05`, taxonomy `BOL.07.02`, `UNK-006` note, `HANDOVER.md`.

- PR #50 opened against `main` (unmerged, stacked on PR #49); docs synced and committed.

## 2026-12-30 — Wave 29 (IMPL-032) legacy chunk actor records + unified actor load

- Branch `feat/wave29-legacy-actor-list` from `feat/wave28-actor-storage@67c5478` (stacked on PR #50).
- Scope: legacy inline chunk `0x32` entity list codec (concatenated uncompressed LE NBT compounds), `MAX_LEGACY_ENTITY_BYTES` cap, `WorldStore` load/save/delete legacy actors, extend `ChunkActors` with `legacy` and unified `load_chunk_actors` merging modern `digp` + legacy `0x32`, full tests and docs `IMPL-032`/`EV-045`.

## 2026-12-30 — IMPL-032 implementation complete (pre-commit)

- `actors.rs`: `MAX_LEGACY_ENTITY_BYTES`, `ActorError::LegacyEntitiesTooLarge`, `decode_legacy_actors`/`encode_legacy_actors` (concatenated uncompressed LE NBT compounds, 16 MiB cap, compound-root/truncation rejection); `stamp_new_actor` canonical String/RawString embedded key.
- `storage.rs`: `ChunkActors.legacy`; `load_legacy_chunk_actors`/`save_legacy_chunk_actors`; unified `load_chunk_actors` includes modern digest entries + legacy records; exports in lib.
- Tests: `bol-world` feature unit 26 (new legacy codec + storage merge tests), `actor_storage` integration 3, `level_dat` 7.
- Gates passed: fmt, workspace clippy, feature clippy, workspace tests (42 ok results, 0 failures), bol-world feature tests (26+3+7), check_layers 15 crates, check_public_tree, hardware GL client smoke exit 0 (radeonsi, 27 buckets, 18 drawn, 9 culled).
- Docs synced: `IMPL-032`, `EV-045`, parity `SYS-05`, taxonomy `BOL.07.02`, `HANDOVER.md`.

- PR #51 opened against `main` (unmerged, stacked on PR #50); docs synced and committed.

## 2026-12-30 — Wave 30 (IMPL-033) full Data3D + signed-Y chunk records

- Branch `feat/wave30-chunk-records` from `feat/wave29-legacy-actor-list@8bdb373` (stacked on PR #51).
- Implemented `crates/bol-world/src/data3d.rs` (`Data3D` 24-section biome codec, YZX words, `127` repeat sentinel, `bpb == 0` single biome, biome queries) and `crates/bol-world/src/chunk.rs` (`ChunkColumn` signed-Y `-4..=19` with `-4 -> 0xFC`, `0x2C` versions 40/41, `0x2B` Data3D, `0x2F` subchunks, one-byte `0x36` finalization, concatenated `0x31` block entities, `load_chunk`/`store_chunk`/`delete_chunk`, `ChunkRecordStore`); hardened `SubChunk` trailing/palette/v9-Y validation; `WorldStore` implements `ChunkRecordStore`; corrected `0x36` docs.
- Tests: `bol-world --features leveldb-storage` 40 unit + 3 `actor_storage` + new `tests/chunk_records.rs` 2 + 7 `level_dat`; all pass.
- Gates passed: fmt check, workspace clippy, feature clippy, workspace tests (`DISPLAY=:0.0`, 43 `test result: ok` entries, 0 failures), feature tests (40+3+2+7), check_layers (15), check_public_tree, hardware GL client smoke exit 0 (radeonsi, 27 buckets, 18 drawn, 9 culled).
- Docs synced: `IMPL-033`, `EV-046`, parity `SYS-05`, taxonomy `BOL.07.01`/`.03`/`.04`/`.05`, `UNK-005`/`UNK-006`, `HANDOVER.md`.

- PR #52 opened against `main` (unmerged, stacked on PR #51); docs synced and committed.

## 2026-12-30 — Main reconciliation, PR cleanup, M1-001 (live UDP driver)

- **PR cleanup completed:**
  - Merged world stack: PR #46 -> #48 -> #49 -> #50 -> #51 -> #52 (`IMPL-028`..`IMPL-033`).
  - Merged: PR #38 (`feat/pr21-gameplay-packets`), #40 (`feat/pr23-client-capture-flags`), #36 (`feat/wave20-pack-manifest`), #42 (`feat/wave21-cutout-mipmaps`), #43 (`feat/wave22-chunk-streaming`), #44 (`feat/wave23-translucent-triangle-sort`), #39 (`arena/ada16544-bol-rust` per-face biome tint).
  - Closed superseded: #21, #23, #25, #37, #45, #47, #41.
- **PR #54 (`ec41a0e`, merged `de9821c`):** fixed debug-build `u8` addition overflow in `crates/bol-render/tests/per_face_tint.rs` (`is_tinted_grass_green` widened to `u16`); targeted real-window test + CI green.
- **PR #55 (`39a371f`, merged `726779c`) — M1-001:**
  - `crates/bol-session/src/connection.rs`: production non-blocking UDP `ClientConnection` over `std::net::UdpSocket` uniting `bol-raknet::ClientSession` + `GameClientSession`; config (offline/version/chunk radius/device id), lifecycle events, timeout ticking, ping/pong keepalive, clean disconnect.
  - `bol-session` `GameSessionEvent`/`GameSessionOutcome`/`encode_packets`; `RequestChunkRadius` moved to after `StartGame`; `ResourcePackStack` response fixed to `ResourcePackClientResponse(Completed)`; offline login `device_id` wired.
  - New `crates/bol-session/tests/live_connection.rs`: real loopback UDP fake server test covering handshake, ACK/split, settings/compression, login + ECDH encryption, pack info/stack negotiation, StartGame -> RequestChunkRadius, radius + spawn -> initialized, stay-connected >750 ms ping/pong, and disconnect notification.
  - `cargo test --locked -p bol-session`: 4/4 pass; clippy + fmt clean; CI green.
- **Full 11-stage verification on `origin/main@726779c`: PASS** (`tools/verify.sh`, 301s, `VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-main2.log`): diff/public-tree/layer guards, fmt, workspace + feature clippy `-D warnings`, workspace + feature tests (0 failures), workspace + feature builds, real-window `bol-client --frames 5` smoke on hardware GL `radeonsi` (27 buckets, 18 drawn, 9 culled).
- **Docs reconciliation PR:** `README.md` (public visibility + actual state), `HANDOVER.md`, `PROGRESS.md`, `docs/compatibility/parity-matrix.md` (honest statuses + 0/17 verified report), `docs/project/roadmap.md`, `docs/project/task-registry.md` (merged tasks marked `INTEGRATED`, `M1-001` linked to PR #55), `docs/research/evidence-ledger.md` (`EV-048`), `docs/project/risk-register.md`, `tools/verify.sh` added to repo.
- **Current state:** `M1-001` integrated; `M1-002` (full `StartGame` 0x0B codec) next. `M1-006` (official BDS live acceptance) blocked: no legitimate BDS binary/endpoint on host. `M1-005` live Microsoft sign-in requires user account interaction. `test/low-memory-verification` still has 8 unreviewed commits after `ff29dd0` (no open PR; do not merge blindly). Parity verified: 0/17 rows.
- **Next task:** `M1-002` — complete `StartGame` (`0x0B`) protocol-766 decoder/encoder pinned to `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`, with bounds/trailing-byte checks, fixtures, evidence-ledger citation, and wire-up into `GameSessionEvent::StartGame`.

## 2026-12-30 — M1-002 full `StartGame` (`0x0B`) codec

- **Docs PR #56 merged** (`f780680`): reconciled README/HANDOVER/PROGRESS/parity-matrix/roadmap/task-registry/evidence (`EV-048`), added `tools/verify.sh`; branch `feat/m1-002-start-game` merged `origin/main@f780680` (clean, no conflicts).
- **ADR-0008** (`docs/architecture/adr/0008-protocol-codec-nbt-dependency.md`): `bol-protocol` packet codecs reuse `bol-nbt` (`bol-nbt` added to `bol-protocol` deps; layer promotion `bol-protocol` L1->L2, `bol-session` L2->L3); `tools/layers.json` + `docs/architecture/workspace.md` updated; `check_layers.py` OK (15 crates).
- **`crates/bol-protocol/src/start_game.rs`:** full protocol-766 `StartGame` encode/decode pinned to `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c` (`EV-049`): `SpawnSettings`, `Experiment`/`Experiments`, `GameRule`/`GameRuleValue` (bool `u8`, unsigned varint int, `f32 LE` float), `EducationUriResource`, `LevelSettings` (seed, generator/gamemode/difficulty/editor/edu/time/weather/broadcast/rules/experiments/permissions/locked flags/vanilla version/limited world dimensions/new nether/URI/optional override/chat restriction/server-world-scenario identifiers), `PlayerMovementSettings` (mode 0..=2), `BlockPaletteEntry` (string name + Network LE named-root NBT compound with empty root name), `ItemTypeEntry` (string + signed `i16 LE` + bool), `NetworkPermissions`, full `StartGame` tail/counts/UUID; string 65,535-byte cap, palette/item 65,536, game rules 4,096, experiments 1,024, finite pose/weather/rule-float checks, trailing-byte rejection; `StartGame::prefix()` retained.
- **Exports:** `bol-protocol` `lib.rs` exports `start_game` module and packet/types/constant modules.
- **Session wiring:** `GameSessionEvent::StartGame(Box<StartGame>)` (replaced `StartGamePrefix`-only event), `GameClientSession` decodes full `StartGame`, keeps `local_runtime_id`/`RequestChunkRadius` flow; updated loopback test + `live_connection.rs` fake server/assertions to encode/decode full `StartGame`.
- **Tests:** `bol-protocol` 13 unit (4 new: roundtrip all fields, hand-built all-zero exact-byte v766 fixture, hand-built distinct non-zero exact-byte fixture with palette NBT/item table/3 game-rule types/UUID byte reversal, malformed tests incl. every-prefix truncation, non-finite decode reject, oversized counts) + 5 integration = 18 pass; `bol-session` 2 unit + 2 integration = 4 pass.
- **Local checks:** `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings` pass, `check_layers.py` pass (15 crates), `check_public_tree.py` pass; full `tools/verify.sh`: **all 11 stages PASS** (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-002b.log`). First verify run failed stage 7 on two `bol-client` real-window smoke tests that passed standalone and on full rerun (suspected GPU/window timing flake, recorded in HANDOVER).
- **Docs synced:** `EV-049`, task registry `M1-002` (`READY_FOR_INTEGRATION`, branch `feat/m1-002-start-game`), parity `SYS-02`/`SYS-07`, roadmap, workspace architecture, README status, `UNK-004` note, `HANDOVER.md`.
- **Next task after `M1-002` PR:** `M1-003` resource-pack negotiation + required-pack download flow (`ResourcePacksInfo`/`Stack`/`ClientResponse` data-info/chunk packets pinned to v766), then `M1-004` client `--server` flow, `M1-005` legitimate Microsoft auth, `M1-006` official BDS acceptance (blocked pending BDS/endpoint).

## 2026-12-30 — M1-002 merged + M1-003 resource-pack negotiation/download implemented

- **PR #57 merged** (`210c38a`): M1-002 full `StartGame` (`0x0B`) codec + session `GameSessionEvent::StartGame(Box<StartGame>)`; CI green; branch deleted; `main` fast-forwarded locally. Full `tools/verify.sh` passed on rerun (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-m1-002b.log`); earlier stage-7 window-smoke flake recorded in HANDOVER.
- **M1-003 branch `feat/m1-003-resource-packs`** off `210c38a`:
  - `crates/bol-protocol/src/post_login.rs` + `lib.rs`: `ResourcePackDataInfo` (`0x52`), `ResourcePackChunkData` (`0x53`, raw binary data), `ResourcePackChunkRequest` (`0x54`), `resource_pack_type` constants `0..=8`, `MAX_RESOURCE_PACK_CHUNK_BYTES`; exact-byte fixtures, roundtrip, every-prefix truncation, trailing/invalid/oversize tests. `bol-protocol`: 16 unit + 5 integration pass.
  - `crates/bol-session/src/{lib.rs,connection.rs}` + `Cargo.toml` (`sha2 = "0.11"`): pack state machine (`SendPacks` with `UUID_Version` ids -> sequential chunk requests -> index/offset/size validation -> SHA-256/size verification -> `ResourcePackDownloaded` event + `DownloadedResourcePack` accessors on session/connection -> `HaveAllPacks` after all packs -> `ResourcePackStack`/`Completed`), bounds 16 MiB/chunk, 65,536 chunks, 256 MiB/pack, 512 MiB total, `SessionError::ResourcePack`; unit tests for two-pack multi-chunk transfer + rejection matrix; `live_connection.rs` fake server serves 317-byte non-UTF-8 synthetic pack in 3 chunks and asserts SendPacks/chunk order/events/data. `bol-session`: 4 unit + 2 integration pass.
  - Evidence `EV-050` (`pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` + `PocketMine-MP 5.24.0` semantics); no code copied verbatim; no pack assets committed.
  - Docs synced: task-registry `M1-002` `INTEGRATED`, `M1-003` `READY_FOR_INTEGRATION`, new `M1-007` (client pack on-disk cache + `PackStack`/atlas consumption, deferred); parity `SYS-02`/`SYS-09`; roadmap; README; workspace doc (`sha2` dep note); open-unknowns `UNK-004`; evidence `EV-050`; HANDOVER.
  - Limitation recorded: encrypted `content_key` packs downloaded/verified as wire bytes but not decrypted; on-disk cache/client consumption deferred to `M1-007`; live BDS acceptance still blocked (`M1-006`).
- Local checks passed so far: `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p bol-protocol`, `cargo test -p bol-session`.
- **Next:** run full `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1 tools/verify.sh` on `feat/m1-003-resource-packs`, commit/push/PR, merge when green; then `M1-004` `bol-client --server host:port` connection flow.

## 2026-12-30 — M1-003 merged (PR #58)

- `feat/m1-003-resource-packs` pushed; PR #58 opened; CI checks (`check` x2, `build`) passed; merged as `cb8028f`; remote/local branch deleted; `main` fast-forwarded.
- Full `tools/verify.sh` passed all 11 stages in 188s on the feature branch (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-003.log`); merged tree re-verified on `docs/m1-003-integrated`.
- Task-registry `M1-003` marked `INTEGRATED`; PR #58 merge recorded; `M1-007` tracked as follow-up; next task `M1-004` (`bol-client --server host:port` connection flow).

## 2026-12-30 — M1-004 desktop client server connection flow

- **Branch:** `feat/m1-004-client-server-flow` off `main@9ca8933`; docs/status sync PR #59 merged (`9ca8933`).
- **ADR-0009**: `bol-client` (L5) -> `bol-session` (L3); background connection worker thread (`ServerWorker`) owns `ClientConnection`, worker -> UI via `mpsc` + winit `EventLoopProxy` user events, UI -> worker shutdown channel; `disconnect()` + join on exit. `tools/layers.json`, `tools/check_layers.py` (self dev-dep allowance), `docs/architecture/workspace.md` updated.
- **Test support**: `bol-session` `test-support` feature exposes `bol_session::testing::FakeBedrockServer` (moved from `tests/live_connection.rs`, which now uses it); `bol-client` dev-dep enables it and `bol-session` self dev-dep enables its own feature.
- **`crates/bol-client/src/server_connection.rs`**: `ServerMessage`/`format_server_message`, `ServerWorker::spawn/try_recv/shutdown`, retry backoff 250 ms -> 5 s, 20 ms poll, named thread, graceful disconnect; 3 unit tests.
- **`crates/bol-client/src/app.rs` + `main.rs`/`lib.rs`**: CLI `--server HOST:PORT`, `--username NAME` (requires `--server`, default `BolPlayer`), `--run-seconds S`; `EventLoop::with_user_event()` + proxy; worker started in `resumed`; status/event logs drained on user events; shutdown/join after event loop; explicit offline mode only. 5 new unit tests (`bol-client` 39 lib unit).
- **`crates/bol-client/tests/server_smoke.rs`**: real-window subprocess test against loopback fake server (display required; skip otherwise), asserting lifecycle logs, protocol 766 handshake, encryption/login, pack chunks `[0,1,2]`/317 bytes, `StartGame` (entity 777), spawn, ping/pong, `disconnect_notification_seen`. `run_smoke.rs` asserts new usage/error cases.
- **`EV-052` deterministic smoke fix**: bounded smoke runs (`--frames`/`--run-seconds`) skip cursor grab to avoid X11 confine pointer-warp synthetic `MouseMotion` rotating the capture camera (previously intermittent `corner_brightness=0` and 12/15/18 drawn buckets); 12/12 runs deterministic (`drew 18/27`, center=304, corner=319).
- **Docs synced:** `EV-051`, `EV-052`, task-registry `M1-004` (`READY_FOR_INTEGRATION`), parity matrix SYS-01/03/08/17 (`bol-client` 39 lib + 6 integration), roadmap (`ADR-0009`, evidence range), README status, workspace architecture, HANDOVER.
- **Checks:** `bol-session` 4 unit + 2 integration; `bol-client` 39 lib + 6 integration; fmt + workspace clippy `-D warnings`; full `tools/verify.sh` all 11 stages passed in 81s (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-004.log`). Earlier verify attempts hit pre-existing X11 capture/pointer flake plus one transient SIGSEGV in a smoke subprocess, resolved by `EV-052`/rerun.
- **Next:** commit/push/PR for M1-004; merge when CI green; docs sync `INTEGRATED`; then `M1-007` client pack cache + `PackStack`/atlas consumption.

## 2026-12-30 — M1-004 merged (PR #60)

- `feat/m1-004-client-server-flow` pushed; PR #60 opened; CI checks (`check` x2, `build`) passed; merged as `3b3e66f`; remote/local branch deleted; `main` fast-forwarded.
- Full `tools/verify.sh` passed all 11 stages in 81s on the feature branch (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-m1-004.log`).
- Task-registry `M1-004` marked `INTEGRATED`; docs/status sync branch `docs/m1-004-integrated`; next task `M1-007` (client pack on-disk cache + `PackStack`/atlas consumption).
- Merged tree on `main@00bc34f` re-verified with `tools/verify.sh` all 11 stages PASS in 46s (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-main-m1-004.log`); earlier two runs hit a transient `SIGSEGV` in `bol-render --test material_passes` (passed standalone), consistent with prior GL/window flake.

## 2026-12-30 — M1-007 client resource-pack cache + PackStack/atlas consumption

- **Branch:** `feat/m1-007-client-packs` off `main@00bc34f`.
- **`bol-assets`:** new `pack_cache.rs` (`PackCache`, `CachedPackInfo`, default bounds 64 entries/256 MiB per entry/512 MiB total; content-addressed `<sha256>.mcpack`; verify/reuse, atomic write, eviction, corruption deletion, symlink refusal) with `sha2 = 0.11` dep (already in lockfile, no layer change); 4 new unit tests (`bol-assets` 38 unit).
- **`bol-session` test support:** `FakeBedrockServer::start_with_pack(bytes)` serves caller-provided synthetic pack archives.
- **`bol-client` worker/UI:** `ServerMessage::DownloadedPacks` from `take_downloaded_resource_packs()`; `--pack-cache-dir DIR`; `apply_downloaded_packs` skips encrypted/non-resource packs with logs, parses `PackLayer::from_archive_bytes` (malformed reported nonfatally), caches verified bytes (`stored`/`reused`), combines CLI layers + server layers into `PackStack`, rebuilds/uploads terrain atlas; 41 lib unit (2 new) + 5 `run_smoke` + 2 `server_smoke` (new real-window two-run cache/atlas test).
- **Docs synced:** task-registry `M1-007` `READY_FOR_INTEGRATION`, `EV-053`, workspace architecture (`sha2` dep note), parity SYS-08/09/17, roadmap, README, HANDOVER.
- **Checks:** fmt clean; workspace clippy `-D warnings` clean; full `tools/verify.sh` all 11 stages passed in 43s (`VERIFY_EXIT=0`, log `/tmp/opencode/bol-verify-m1-007.log`).
- **Next:** commit/push/PR for M1-007, merge when CI green, docs sync `INTEGRATED`, then M1-005 (Microsoft auth with injectable transport) and M1-006 (blocked on official BDS).

## 2026-12-30 — M1-007 merged (PR #62)

- `feat/m1-007-client-packs` pushed; PR #62 opened; CI checks (`check` x2, `build`) passed; merged as `3bd97d5`; remote/local branch deleted; `main` fast-forwarded.
- Merged tree on `main@3bd97d5` re-verified with `tools/verify.sh` all 11 stages PASS in 144s (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-main-m1-007.log`).
- Task-registry `M1-007` marked `INTEGRATED`; docs/status sync branch `docs/m1-007-integrated`; next task `M1-005` (legitimate Microsoft/Xbox Live device-code auth with injectable transport; live login needs user interaction), `M1-006` official BDS acceptance blocked on server.

## 2026-12-31 — M1-005 Microsoft/Xbox Live device-code authentication

- **Branch:** `feat/m1-005-microsoft-auth` off `main@0ead72d` (ADR-0005).
- **`bol-auth`:** injectable `HttpTransport` (production `ureq`+rustls HTTPS-only, redirects disabled, timeouts; redacted zeroizing request/response), `CredentialStore` (Linux Secret Service via pure-Rust `keyring`; in-memory test double), `ProofKey` (P-256 JWK + FILETIME P1363 `ProofOfPossession` request signatures), shared `client_data` builder, Live Connect device-code + refresh-token OAuth with cancellation/deadline/rotation, P-256-signed XBL device/user/title/XSTS, `multiplayer.minecraft.net/authentication` chain fetch, Mojang-root-validated 3-link chain preparation + matching ES384 `clientData`, up to 2 chain-fetch retries with forced refresh, cached invalid/expired refresh fallback to device code, typed redacted `AuthError`s; 29 unit tests (15 `microsoft.rs`, 4 `online.rs`, 2 each `http`/`proof_key`/`credential_store`, 2 `jwt`, 1 `keys`, 1 `offline`).
- **`bol-session`:** `GameClientSession::new_online` + shared `LoginMaterial`, `ConnectionConfig::online` reusing the session P-384 keypair/device UUID, `OnlineAuthenticator` production/custom-component wrapper, fake-server report captures raw login chain/`clientData`; 4 unit + 4 integration tests (3-link chain + `clientData` signed by matching keypair over real loopback UDP; offline-mode/missing-material rejection).
- **`bol-client`:** explicit `--online` flag (requires `--server`, conflicts with `--username`, explicit offline mode otherwise), background worker authenticates via device-code prompt then connects; cancellation on shutdown; `AuthFailed` logged with no offline fallback; 44 lib (3 new) + 5 `run_smoke` + 2 `server_smoke` tests.
- **Docs:** `EV-054`; parity SYS-02/03/04/08/17; task-registry `M1-005`; roadmap; README; workspace architecture; `UNK-010` partial update; HANDOVER.
- **Checks:** fmt clean, workspace clippy `-D warnings` clean; `bol-auth` 29, `bol-session` 4+4, `bol-client` 44 lib pass.

## 2026-12-31 — M1-005 merged (PR #64)

- `feat/m1-005-microsoft-auth` pushed; PR #64 opened; CI `check` x2 + `build` passed; merged as `44f79bc`; remote/local branch deleted; `main` fast-forwarded.
- Merged tree on `main@44f79bc` re-verified with `tools/verify.sh` all 11 stages PASS in 101s (`VERIFY_EXIT=0`, `/tmp/opencode/bol-verify-main-m1-005.log`).
- Docs sync `docs/m1-005-integrated`: task-registry `INTEGRATED`; HANDOVER/README/roadmap updated. Next: live Microsoft sign-in requires the user's legitimate account (`bol-client --online --server ...`); `M1-006` official BDS acceptance blocked pending user-supplied BDS/endpoint.

## 2026-12-31 — M1-008 RakNet security cookie + negative client GUID (third-party live probe)

- **Branch:** `feat/raknet-security-cookie` off `main@c24230a`.
- **Problem:** connecting to modern third-party server `play.rlmc.ir:19132` (MOTD protocol `2259` / `1.26.70`) initially failed because its `OpenConnectionReply1` sets RakNet `use_security=1` and expects the per-connection cookie echoed in `OpenConnectionRequest2`; go-raknet-style servers also reject non-negative `ClientGUID` in OCR2 (and may rate-limit the IP after invalid probes).
- **`bol-raknet`:** `OpenConnectionReply1.cookie: Option<u32>` (wire present only when `use_security`), `OpenConnectionRequest2.cookie: Option<u32>` (encoded as `cookie u32 BE` + reserved `0` byte = 5-byte security prefix), `OfflinePacket::decode_ocr2(bytes, server_has_security)`; `ClientSession` stores `security_cookie` from Reply1 and echoes it in Request2 instead of disconnecting on the security flag. Regression tests: secure Reply1/OCR2 roundtrip (32-byte Reply1, 39-byte IPv4 OCR2) and session echo test (`bol-raknet` 14 lib).
- **`bol-session`:** `random_client_guid()` always returns a negative `i64`; test `generated_client_guid_is_always_negative` (`bol-session` 5 unit + 4 integration). `FakeServer` Reply1 updated with `cookie: None`.
- **Live probe:** with security cookie + negative GUID the server accepts the handshake -> `NetworkSettings` -> encrypted login `LoginSuccess` -> `ResourcePacksInfo` (7 required encrypted packs). Server then sends all 7 `ResourcePackDataInfo` in one batch but never answers `ResourcePackChunkRequest`; reproduced with reference gophertunnel Go probe (protocol 2259), so not our client bug. Skipping packs triggers `Disconnect` reason 41 `Connection to auth1 failed: Packet processing error (Error ID: 69e9-35a7-e8a8)`. Recorded as `EV-055`/`EV-056` and `UNK-013`; server unreachable at end of session via `arman-vpn` (UDP ping timeout), so live re-check is pending.
- **Docs:** `EV-055`/`EV-056`, `UNK-013`, task-registry `M1-008` (`READY_FOR_INTEGRATION`), parity SYS-01, README, roadmap, HANDOVER.
- **Next:** full 11-stage `tools/verify.sh`, commit/push/PR/merge `M1-008`, docs sync; then continue third-party server diagnosis (pack stall/auth1) and official BDS `M1-006` when available.
## 2026-12-31 — Merged `test/low-memory-verification` (IMPL-034..IMPL-036, NBT/storage hardening)

## Wave 32: recipe/creative/container codecs + grid crafting (`IMPL-036`)

- [VERIFIED] Added `bol-protocol::{recipes,containers}` pinned to `pmmp/BedrockProtocol@c4d62581` (`35.0.3+bedrock-1.21.50`): `CraftingData` (`0x34`) with all shaped/shapeless/furnace/multi/smithing recipe families + potion/material-reducer tables, `CreativeContent` (`0x91`), `ContainerOpen` (`0x2E`), `ContainerClose` (`0x2F`), `ContainerSetData` (`0x33`), UUID reversed-half wire layout, bounds/trailing checks. `bol-protocol` 27/27 unit tests pass (19 across inventory/recipes/containers).
- [VERIFIED] Added `bol-game::crafting` (data-driven `RecipeBook`, PMMP-5.24.0 semantics for pinned 1.21.50: shaped trimmed/mirrored matching, shapeless greedy matching, `IntIdMeta` `0x7fff` wildcard, 2x2 grid, inventory craft helper with rollback); 9/9 crafting tests pass. Added `bol-game::creative` (bounded `CreativeCatalog`, arbitrary/sparse entry IDs, duplicate/air/malformed/stack-limit rejection); 3/3 tests pass. Source citation corrected for target 766 to `PocketMine-MP 5.24.0` (composer pins `bedrock-protocol ~35.0.0+bedrock-1.21.50`; 5.44.3 targets 1.26.30 and is not a protocol-766 pin).
- [VERIFIED] Integrated `bol-game::inventory` request execution for `CreativeCreate`, `CraftRecipe`, `CraftRecipeAuto`, `CraftingConsumeInput`, `CraftingCreateSpecificResult`, `DeprecatedCraftingResults` no-op, creative-only `Destroy`, virtual `CREATED_OUTPUT` container UI ID `60` / slot `50` without response entries, end-of-request pending-output validation, consumed-input ingredient matching, multi-output support, and atomic rollback on all failures. `bol-game` 30/30 unit tests pass (18 inventory, 9 crafting, 3 creative); targeted Clippy (`bol-protocol`, `bol-game`) passes with `-D warnings`; `cargo fmt --all -- --check` passes.
- [VERIFIED] Local `bash tools/verify.sh` passed all 11 stages in 88s (`/tmp/opencode/bol-verify-crafting.log`): 261 workspace tests (including 7 recipe, 4 container, and 6 new inventory/creative/crafting integration tests) plus 61 `bol-world --features leveldb-storage` tests, zero failed/ignored, both Clippy runs, dev builds, guards, formatting, and five hardware GL frames. CI pending after push.
- [UNKNOWN] Not verified: live BDS/client packet capture differential, exact vanilla item/creative/recipe registries and max-stack/component tables, custom names/durability correction, furnace/smithing/potion/material-reducer execution, legacy `InventoryTransaction` (`0x1E`) execution/open-container session state, non-player/dynamic containers, power-loss durability beyond local storage tests. CI pending after push.
- Deferred: vanilla item/creative/recipe tables, item tags/string IDs/Molang ingredient resolution, furnace/smithing/brewing/material-reducer gameplay, generic `InventoryTransaction` action graph and `CraftItem` events, container UI translation for non-player containers, live BDS/client capture differential.

## Inventory codecs + authoritative player inventory (`IMPL-035`)

- [VERIFIED] Added protocol-766 inventory wire codecs pinned to `pmmp/BedrockProtocol@c4d62581` (`35.0.3+bedrock-1.21.50`): `ContainerUiId` (all 64 IDs, `DYNAMIC = 63`), `FullContainerName` optional `i32 LE` dynamic ID, `ItemStack` raw-extra-data codec (non-UTF-8 bytes allowed), `ItemStackWrapper`, all 18 `ItemStackRequest` actions (types `0..=6, 9..=19`, all five recipe descriptor variants), `ItemStackRequestPacket` (`0x93`), `ItemStackResponsePacket` (`0x94`), `InventoryContent` (`0x31`), and `InventorySlot` (`0x32`), with bounds on list counts, strings, raw extra data and trailing-byte rejection. New `bol-game` crate (layer 3, only `bol-protocol` dep) implements validated item stacks, configurable stack limits (default 64), fixed player containers (36 inventory/hotbar, 4 armor, offhand, cursor, 2x2 crafting inputs), server stack-ID rotation, atomic staged execution of Take/Place/Swap/Drop/Destroy with rollback on failure, stale-ID and request-ID sentinel validation, per-request error responses, response grouping/dedup, Drop/Destroy events, and explicit `UnsupportedAction` for craft/creative/mining/etc.
- [VERIFIED] Local `bash tools/verify.sh` passed all 11 stages in 101s (`/tmp/opencode/bol-verify-inventory.log`): 232 workspace tests (including 8 new `bol-protocol` inventory tests and 12 new `bol-game` tests) plus 61 `bol-world --features leveldb-storage` tests, zero failed/ignored, both Clippy runs, dev builds, guards, formatting, and five hardware GL frames. `bol-protocol`/`bol-game` targeted unit tests and Clippy also pass.
- [UNKNOWN] Not verified: live BDS/client packet capture differential, recipe/creative/item registries and execution, exact vanilla item max-stack/component tables, custom names/durability correction, legacy `InventoryTransaction` (`0x1E`)/container open-close, non-player/dynamic containers. CI pending after push.
- Deferred: crafting/creative/recipe registries, exact vanilla item/max-stack/component tables, custom names/durability correction, legacy `InventoryTransaction` (`0x1E`)/container open-close, non-player containers, live BDS/client capture differential.

## Atomic LevelDB batches, bounded scans, and actor orphan GC

- [VERIFIED] Local `bash tools/verify.sh` passed all 11 stages in 105s (`/tmp/opencode/bol-verify-atomic-storage.log`): 212 workspace tests plus 61 `bol-world --features leveldb-storage` tests (47 unit + 3 `actor_storage` + 2 `chunk_records` + 9 `level_dat`), zero failed/ignored, both Clippy runs, dev builds, guards, formatting, and five hardware GL frames. Implemented native LevelDB `WriteBatch` atomic writes for `store_chunk`/`delete_chunk` and `add_actor`/`remove_actor`, `ChunkRecordStore::apply_chunk_writes`, bounded snapshot prefix scans with typed caps, and single-snapshot orphan `actorprefix` GC that refuses malformed digests/over-limit scans without deleting. Not verified: power-loss durability beyond `flush`, atomic transactions spanning LevelDB + `level.dat`, concurrent multi-process writers. CI pending.

## Chunk write rollback — partial-update hardening

- [VERIFIED] CI passed for `8bead8d` (`check` job). `store_chunk` now snapshots pre-existing values for changed keys before writing, applies only changes, and restores them in reverse on failure; restoration failure returns `ChunkError::Rollback` and is documented as partial-state risk. Not an atomic batch and unsupported for concurrent writers.
- [VERIFIED] `bash tools/verify.sh` passed all 11 stages in 121s (`/tmp/opencode/bol-verify-chunk-rollback.log`): 212 workspace tests, 57 storage-feature tests, zero failed or ignored, both Clippy runs, dev builds, guards, formatting, and five hardware GL frames. New fault-injection test removes the single-writer mid-apply partial-update risk covered by compensation and verifies failed-rollback reporting. No current local blocker. Next: direct commit/push and CI verification.

## Metadata write durability — follow-up to 664ae43

- [VERIFIED] `crates/bol-world/src/level_dat.rs::write_file_atomic` now syncs the parent after rename, requests mode 0600, rejects non-regular destinations and reports cleanup failures. `storage.rs::WorldDirectory` encodes before flushing or creating directories and preserves the published database after a directory-sync error.
- [VERIFIED] `bash tools/verify.sh` passed all 11 stages in 156s (`/tmp/opencode/bol-verify-durability.log`): 211 workspace tests, 56 storage-feature tests, zero failed or ignored, both Clippy runs, dev builds, formatting, repository checks and five hardware GL frames. `creation_sync_error_preserves_published_database_and_metadata` injected an error at directory sync and reopened the actual database. See also `tests/level_dat.rs` for permissions and symlink checks.
- [UNKNOWN] Power-loss behavior and transactions across LevelDB and metadata remain unverified. Assumes one writer in a trusted directory. No local blocker. Next: direct push and CI verification.

## NBT reader integrity — follow-up to fc1c8e6

- [VERIFIED] `crates/bol-nbt/src/lib.rs::read_tag_payload` at `fc1c8e6` overwrote repeated field names and skipped the element type check for empty lists. Implemented duplicate rejection, element-type checks and early rejection of lists exceeding the remaining node budget.
- Added `crates/bol-nbt/tests/reader_integrity.rs` and the on-disk `duplicate_fields_fail_without_modifying_the_file` test. Coverage includes adjacent roots, nested fields, all 256 element type bytes, both encodings and a remaining-node boundary.
- [VERIFIED] `bash tools/verify.sh` passed 11 stages in 137s (local `/tmp/opencode/bol-reader-integrity.log`): 210 workspace and 53 storage-feature tests, 0 failed or ignored, both Clippy and development builds, guards, formatting, and five GL frames. Synthetic data only. No remaining local blocker. Next: direct push and CI verification.

## 2026-12-31 — PR #68 M3/M4 integration onto main (branch `feat/pr68-integration`)

- **Base:** `origin/main@527b9b6` (includes `M1-005`, `M1-008`, `M2-001`..`M2-008`). PR #68 (`MrLemonIR/BOL-rust` fork, `feat/m1-m4-client-milestones@900c830`) reviewed; merged/adapted only its unique M3/M4 work without replacing main's newer auth, inventory/recipes, network chunk, or render pipeline. PR #68's `server_world.rs`, duplicate inventory/recipe codecs, duplicate `LevelChunk` session event, and broken M1-005 auth were not merged.
- **Protocol (`bol-protocol`, pinned `gophertunnel@e181313e71`):** new `inventory_transaction.rs` (`InventoryTransaction` `0x1E`, legacy slot updates, action source types, transaction variants Normal/Mismatch/UseItem/UseItemOnEntity/ReleaseItem, `ItemInstance` = main `ItemStackWrapper`, finite Vec3 + count bounds) and `command.rs` (`CommandRequest` `0x4D`, `CommandOutput` `0x4F`, `CommandOrigin` origins `0..15`); `bol-protocol` 42 unit + 5 integration tests pass.
- **Session (`bol-session`):** 12 new S->C `GameSessionEvent` variants decoded only in `Spawning`/`Playing` (UpdateBlock, SetTime, CorrectPlayerMovePrediction, Text, ContainerOpen/Close/SetData, SetTitle, ToastRequest, ModalFormRequest, InventoryContent/Slot, CraftingData, ItemStackResponse, CommandOutput) with pre-spawn ignore test (`bol-session` 6 lib + 4 live tests). Fake server decodes `PlayerAuthInput` and suppresses duplicate reliable frames before CTR batch decryption; `server_smoke` asserts auth inputs received after spawn.
- **Physics (`bol-physics` M3-001):** new `controller.rs` with `BlockWorld`, `StepInput`, `PlayerController` (walk/swim/water drag/climb/sneak, finite correction validation + `apply_server_correction`, `reset_to_spawn`, pitch clamp), fixing PR #68 climb-direction, water-drag/collision, body-sampling, correction-bound bugs (`bol-physics` 9 tests).
- **Client world (`bol-client` M3/M4):** `camera_controller::movement_axes`; `BlockVisuals` tracks names/runtime IDs/air ID with lookup helpers; `ServerChunkStore` gains `block_entry`/`block_runtime_id`/`apply_update_block`/`set_block`/`set_storage_runtime_block` (layer <=1, bounds, 4096 indices, runtime storage, palette capacity + bit widening); `ServerWorldView` provides `BlockWorld` queries, collision AABBs, water/climbable checks and Bedrock-convention DDA raycast; `gameplay.rs` adapted to main codecs (translation placeholders, form classify/validate/dedupe, inventory/containers/stack responses, recipe book with flattened shaped rows/unsupported skipping, tick-based continue-break + server reconciliation, chat/command parsing, ready-to-send packets).
- **Client app wiring:** 20 TPS simulation while `Playing`, spawn/reset from `StartGame` (Bedrock degrees -> render camera), `PlayerAuthInput` per tick (Bedrock degrees, `[strafe, forward]`, unit camera orientation, collision flags, Classic model), server correction application, key/mouse/wheel/chat/forms/break/place handling, block-break state reconciliation on layer-0 `UpdateBlock` only, placement via `PlayerAction` + `InventoryTransaction`, bounded worker command queue (capacity 64, 16 commands/iter, 64 packets/command, only drained in `Playing`, discarded on reconnect/send failure); client inputs/chat/simulation gated on `PlayerSpawn`.
- **Dependencies/ADR:** `bol-client` adds `bol-physics`, `bol-protocol`, `bol-nbt`, `serde_json`; `tools/layers.json` + `docs/architecture/adr/0010-client-gameplay-world-dependencies.md`; `check_layers.py` (16 crates) and `check_public_tree.py` pass.
- **Tests before full verify:** `cargo fmt --all -- --check` + workspace clippy `-D warnings` passed earlier; full `cargo test --workspace` passed (`444 passed`, `2 ignored` local game-data tests, 0 failed). Full 11-stage `tools/verify.sh` passed in 128s (`VERIFY_EXIT=0`, `/tmp/opencode/verify-pr68-integration.log`; 444 workspace tests + 56 `bol-world --features leveldb-storage` tests, 2 ignored local game-data tests, 0 failed; fmt, workspace clippy `-D warnings`, layer/public-tree guards, builds, hardware-GL 5-frame smoke).
- **Docs/evidence:** `EV-068` (movement/controller/auth input/corrections), `EV-069` (gameplay codecs/events/state/app), task-registry `M3-001`/`M4-001`, parity `SYS-10`/`SYS-13` + PR #68 note, ADR-0010, HANDOVER.
- **Limitations:** no live BDS/server gameplay verification (`M1-006` still blocked); HUD/chat/inventory/forms are maintained as state + logged events with no native rendered UI yet; no encrypted-pack decryption; movement/simulation simplified beyond this controller slice (no sprint input, no full pose/vehicle/entity physics); live Microsoft sign-in still user-dependent; full gameplay parity remains `0 / 17` verified rows.

## Network movement correctness and RakNet reliability (M1-008 / M3-002 / M3-003)

- RakNet: retransmission timeout floor (100 ms) with exponential backoff and Karn's algorithm; duplicate reliable frames are dropped before split reassembly.
- Player positions on the wire are eye level (`PocketMine-MP 5.24.0`: `Player::getOffsetPosition`, `InGamePacketHandler::handlePlayerAuthInput`) `[VERIFIED]`; the client now converts both ways.
- `MovePlayer` is surfaced by the session and applied by the client; teleports are acknowledged with `HandledTeleport`.
- Collision follows block shapes; plants, liquids, and climbables no longer collide. Prediction waits for the player's chunk. Sprint (left Control) and sprint/jump transition flags are sent.
- Not verified against a live server. Raycasting still tests whole block cells rather than model boxes.
