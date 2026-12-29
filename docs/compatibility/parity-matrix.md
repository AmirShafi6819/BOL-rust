# Behavioral Parity Matrix

Statuses:
`Not Investigated` | `Investigated` | `Understood` | `Specified` | `Implemented` | `Tested` | `Verified` | `Partially Compatible` | `Incompatible` | `Blocked`

| ID | Domain | Component | `1.21.51` Status | `1.21.50` Status | Automated Tests | Reference Verification | Notes |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `SYS-01` | Networking | RakNet v11 Transport | Specified | Specified | In progress (`bol-raknet`) | None | Clean-room Sans-I/O |
| `SYS-02` | Networking | Bedrock Protocol `766` Framing & Codecs | Specified | Specified | In progress (`bol-codec`) | None | `bol-protocol` next |
| `SYS-03` | Auth | Offline Username Login | Understood | Understood | None | None | `bol-auth` planned |
| `SYS-04` | Auth | Microsoft / XBL / MC Auth | Understood | Understood | None | None | Legacy P-384 JWT chain |
| `SYS-05` | World | LevelDB Persistence & `level.dat` | Specified | Specified | In progress (`bol-nbt`, `bol-world`) | None | Needs type `4` raw deflate |
| `SYS-06` | World | Chunks, SubChunks v8/v9, `Data3D` | Specified | Specified | In progress (`bol-world`) | None | Verify `Data3D` order (`UNK-005`) |
| `SYS-07` | Registries | Block, Item, Biome & Entity Data | Understood | Understood | None | None | `ItemData` stays in `StartGame` |
| `SYS-08` | Rendering | Graphics Backend (GL + Vulkan) | Understood | Understood | `bol-render` 41 + `bol-client` 24 + `bol-mesh` 7 frustum tests (real window + hardware GL) | None | `wgpu` 31 + winit 0.30 `Renderer` API (`new(window, display_handle)`, camera, multi-mesh upload, resize, capture, `upload_terrain_atlas`) with three `MaterialPass` pipelines (opaque/cutout alpha-discard at `< 0.5`/translucent `ALPHA_BLENDING` with depth write disabled) drawn opaque -> cutout -> translucent, offscreen scene target + blit, hardware GL `radeonsi` selected per ADR-0004; clean-room 4x4 fallback atlas from `bol-assets` with `uv_corner`/`texture_layer_id` sampling incl. `minecraft:oak_leaves` cutout tile slot 10; world-driven `3x1x3` demo grid placed at per-subchunk world origins (vertex buffer slot 1 `VertexStepMode::Instance`) with per-frame view-frustum AABB culling + `DrawStats` (`IMPL-016`); persistent main-thread `bol-client` `ApplicationHandler` loop driven by real winit resize/redraw/keyboard/raw-mouse events with camera controller and demo subchunk incl. cutout leaves + translucent water (`IMPL-014`, `IMPL-015`); no real resource-pack PNG atlas, no mipmaps, no occlusion culling/back-to-front translucent sort |
| `SYS-09` | Assets | Resource Packs, Textures, Models | Understood | Understood | `bol-assets` 5 unit tests (`IMPL-015`) | None | User-supplied + fallback; clean-room 16x16 procedural fallback tiles in `bol-assets` (stone/cobblestone/dirt/grass_block/oak_planks/pale_oak_planks/water with alpha `0xCC`/sand/bedrock + `minecraft:oak_leaves` cutout tile with alpha-0 gaps) assembled into 4x4 `bol-render::atlas`; no real resource-pack PNG/document loader in the render path yet |
| `SYS-10` | Gameplay | Movement, Physics & `PlayerAuthInput` | Understood | Understood | Constants (`bol-core`) | None | `0.5625` step, `f32`, Haste/Fatigue |
| `SYS-11` | Gameplay | Inventory, Crafting & Containers | Understood | Understood | None | None | `ItemStackRequest` (`0x93`/`0x94`) |
| `SYS-12` | Gameplay | Entities, AI, Combat & Effects | Understood | Understood | None | None | No attack cooldown/sweep |
| `SYS-13` | UI / HUD | Menus, HUD, Screens, Chat, Forms | Understood | Understood | `bol-text` in progress | None | Clean-room native UI; no Gameface |
| `SYS-14` | Audio | Sound Events, Music, Vorbis | Understood | Understood | None | None | `kira` + `cpal` + `lewton` |
| `SYS-15` | Input | Keyboard, Mouse, Controllers | Understood | Understood | `bol-client` 14 controller unit tests (`IMPL-014`) | None | `winit` keyboard state (WASD/arrows + Space/Shift relative to yaw) + raw mouse motion with pitch clamp wired in `bol-client`; controllers (`gilrs`) not started yet |
| `SYS-16` | Singleplayer | Local World Generation & Server Loop | Investigated | Investigated | None | None | Requires `bol-world` + `bol-game` |
| `SYS-17` | Platform | Linux Integration, Config, Crash Diag | Understood | Understood | None | None | `ENV-001` complete |
