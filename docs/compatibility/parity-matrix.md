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
| `SYS-08` | Rendering | Graphics Backend (GL + Vulkan) | Understood | Understood | `bol-render` 38 + `bol-client` 23 tests (real window + hardware GL) | None | `wgpu` 31 + winit 0.30 `Renderer` API (`new(window, display_handle)`, camera, multi-mesh upload, resize, capture, `upload_terrain_atlas`) with depth-tested chunk pipeline, offscreen scene target + blit, hardware GL `radeonsi` selected per ADR-0004; clean-room 4x4 fallback atlas from `bol-assets` with `uv_corner`/`texture_layer_id` sampling; persistent main-thread `bol-client` `ApplicationHandler` loop driven by real winit resize/redraw/keyboard/raw-mouse events with camera controller and clean-room demo subchunk (`IMPL-014`); no real resource-pack PNG atlas, no cutout/translucent material passes, no frustum culling, no mipmaps |
| `SYS-09` | Assets | Resource Packs, Textures, Models | Understood | Understood | None | None | User-supplied + fallback |
| `SYS-10` | Gameplay | Movement, Physics & `PlayerAuthInput` | Understood | Understood | Constants (`bol-core`) | None | `0.5625` step, `f32`, Haste/Fatigue |
| `SYS-11` | Gameplay | Inventory, Crafting & Containers | Understood | Understood | None | None | `ItemStackRequest` (`0x93`/`0x94`) |
| `SYS-12` | Gameplay | Entities, AI, Combat & Effects | Understood | Understood | None | None | No attack cooldown/sweep |
| `SYS-13` | UI / HUD | Menus, HUD, Screens, Chat, Forms | Understood | Understood | `bol-text` in progress | None | Clean-room native UI; no Gameface |
| `SYS-14` | Audio | Sound Events, Music, Vorbis | Understood | Understood | None | None | `kira` + `cpal` + `lewton` |
| `SYS-15` | Input | Keyboard, Mouse, Controllers | Understood | Understood | `bol-client` 14 controller unit tests (`IMPL-014`) | None | `winit` keyboard state (WASD/arrows + Space/Shift relative to yaw) + raw mouse motion with pitch clamp wired in `bol-client`; controllers (`gilrs`) not started yet |
| `SYS-16` | Singleplayer | Local World Generation & Server Loop | Investigated | Investigated | None | None | Requires `bol-world` + `bol-game` |
| `SYS-17` | Platform | Linux Integration, Config, Crash Diag | Understood | Understood | None | None | `ENV-001` complete |
