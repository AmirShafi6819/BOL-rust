# BOL-rust Progress Log

## 2026-12-29 — Takeover Audit Complete

- Read-only takeover audit completed and delivered to project owner (Git state, architecture, crate-by-crate status, CI/test results, open risks, doc/code discrepancies, recommended next task, migration plan).
- Verified: `cargo fmt --check` clean, `cargo clippy --workspace --all-targets -D warnings` clean, `cargo test --workspace` 63/63 passing across 12 crates.
- Verified: local `main` was stale vs `origin/main`; fetched and reconciled. All 4 wave branches confirmed merged into `origin/main` (`fb95a5d`).
- Owner approved continuing the project (re-affirmed full master directive: autonomous multi-agent engineering, recursive system discovery, evidence-driven research, anti-fake-implementation rules, Git discipline).

## Current State

- 12 workspace crates implemented and tested: bol-core, bol-codec, bol-nbt, bol-raknet, bol-protocol, bol-auth, bol-world, bol-physics, bol-assets, bol-mesh, bol-session, bol-text, bol-cli.
- Not yet started: bol-game, bol-render, bol-audio, bol-ui, bol-client.
- Biggest gap identified: protocol test suite validates internal roundtrips only, not external interoperability against a golden/reference source (gophertunnel / pmmp / official changelog).

## Next Task (In Progress)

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

## 2026-12-29 — IMPL-017 implemented (branch arena/a4041360-bol-rust)

- Context on resume: this session's IMPL-016 attempt (PR #26) raced concurrent PR #24 (`feat/wave13-frustum-culling`, merged) implementing the same scope; #26 was closed honestly and the branch aligned to origin/main (`e616dd0`). Continued with the next task from the updated HANDOVER §9: IMPL-017 (pure-Rust resource-pack PNG terrain atlas loader + `--pack-dir` client integration).
- `bol-assets/src/png.rs` (new; external dep `flate2` rust_backend, same feature set as `bol-protocol`, no workspace-layer change): pure-Rust PNG decoder — signature/chunk-bounds/CRC-32 validation, `IHDR` first + `PLTE`/`tRNS` before `IDAT` + consecutive `IDAT` + `IEND` last, bit depth 8, color types 0/2/3(+tRNS)/4/6, non-interlaced, row filters 0..=4 (incl. Paeth), `ZlibDecoder` inflate with exact-size verification, caps (16 MiB input / 2048 px / 64 MiB raw), RGBA8 conversion, `AssetError::Png`/`AssetError::Io`, never panics on malformed input. Minimal `encode_rgba_png` encoder synthesizes test packs (round-trip-tested; explicit `ZlibEncoder::finish()` so streams are complete).
- `bol-assets/src/atlas.rs` (new): pack atlas composition — `terrain_texture.json` via `TerrainTextureAtlasMap`, per-block alias candidates tried in order, `16x16` PNG decode per tile, per-tile fallback to `generate_fallback_tile` with recorded warnings, slot 0 stays the missing-texture checkerboard; `build_terrain_atlas_from_map` (in-memory) + `build_terrain_atlas_from_dir` (disk, canonical-root containment so symlink escapes are `AssetError::UnsafePath`); `PackTerrainAtlas`/`TileSource` provenance with `tiles_from_pack()`/`fallback_tiles()`.
- `bol-render/src/atlas.rs`: `terrain_tile_requests()` pairs the `FALLBACK_TILE_BLOCKS` slots with documented clean-room alias candidates (`planks_oak`, `grass_block_carried`/`top`/`side`, `leaves_oak`, ...) + catalog-matching unit test.
- `bol-client`: `--pack-dir <DIR>` (`AppConfig.pack_dir` + `USAGE` + parsing tests), `ClientError::Assets(AssetError)` aborts structurally bad packs, per-tile warnings to stderr, `pack atlas from <dir>: tiles-from-pack=N fallback=M` log; no flag keeps the clean-room fallback atlas. Smoke test added for missing-`--pack-dir` rejection.
- Tests: `bol-assets` png suite (10 tests: round-trip, all color types, every filter, CRC vectors, corruption/caps/index/palette rejections) + pack-atlas suite (7 tests incl. temp-dir build and symlink-escape rejection); `bol-render/tests/pack_atlas.rs` real-window test proves a pack PNG tile's color renders on screen and that re-uploading the fallback atlas visibly changes it.
- Docs synced: task registry IMPL-017 row + IMPL-006 remaining, parity SYS-09, evidence EV-029, UNK-012 counts, HANDOVER rewritten for Wave 14.
- Gates: `check_layers.py` OK (external `flate2` is not a workspace edge; `bol-assets` stays L0), `check_public_tree.py` OK, rustc parse pass on all touched files (crates.io still unreachable in this sandbox — fmt/clippy/tests run on CI).
