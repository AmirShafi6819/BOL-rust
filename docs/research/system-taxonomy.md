# BOL-rust Living System Taxonomy

> **Target:** Minecraft Bedrock Edition `1.21.51` (primary) / `1.21.50` (compatibility), Protocol `766`, RakNet `11`.
> **Rule:** Expand recursively whenever an agent discovers a missing internal component. A parent node cannot be marked `Verified` while child nodes remain incomplete or unverified.

## Status Legend
- **Research Confidence:** `[VERIFIED]` | `[STRONG]` | `[HYPOTHESIS]` | `[UNKNOWN]`
- **Impl Status:** `Planned` | `Specified` | `Implementing` | `Unit-Tested` | `Integrated` | `Verified`
- **Parity Status:** `Unverified` | `Partial` | `Verified` | `Blocked`

---

## Root: `BOL` — Minecraft Bedrock Edition Client (Linux Native)

### `BOL.01` — Core Foundations & Version Isolation (`crates/bol-core`)
- **Parent:** `BOL`
- **Responsibilities:** Shared identifiers, math primitives (`f32`), version delta isolation (`1.21.50` vs `1.21.51`), canonical FNV-1a 32-bit hashing, error taxonomy, physics constants.
- **Children:**
  - `BOL.01.01` Version & Compatibility Descriptor (`TargetVersion::{V1_21_50, V1_21_51}`, `PROTOCOL_VERSION = 766`, `RAKNET_VERSION = 11`) — `[VERIFIED]`, `Specified`
  - `BOL.01.02` World & Entity Coordinates/IDs (`BlockPos`, `ChunkPos`, `SubChunkPos`, `DimensionId`, `ActorUniqueId(i64)`, `ActorRuntimeId(u64)`) — `[VERIFIED]`, `Specified`
  - `BOL.01.03` Canonical Hashing (`fnv1a_32` for Bedrock block state hashes) — `[STRONG]`, `Specified`
  - `BOL.01.04` Physics Constants & Bedrock Formulas (`0.5625` step height, `0.08` gravity, `0.98` drag, `max(vy, jump_vel)`, Haste `(1+0.2L)*1.2^L`, Fatigue `0.21^L`) — `[VERIFIED]`, `Specified`
- **Dependencies:** None (Layer 0)
- **Known Unknowns:** Exact fluid/bubble/cobweb/honey/elytra constants (`RES-007`).

### `BOL.02` — Wire Serialization & Framing (`crates/bol-codec`)
- **Parent:** `BOL`
- **Responsibilities:** Safe, bounds-checked, panic-free Bedrock wire encoding/decoding, variable integers, compression framing, packet headers.
- **Children:**
  - `BOL.02.01` Bounds-checked LE/BE primitive `ByteReader`/`ByteWriter` — `[VERIFIED]`, `Specified`
  - `BOL.02.02` Unsigned LEB128 (`VarUInt32`/`VarUInt64`) & ZigZag (`VarInt32`/`VarLong64`) — `[VERIFIED]`, `Specified`
  - `BOL.02.03` Length-prefixed UTF-8 strings & byte arrays with DoS max caps — `[VERIFIED]`, `Specified`
  - `BOL.02.04` Game-batch framing (`0xFE`, compression header `0x00`/`0x01`/`0xFF`, length-prefixed packets) — `[VERIFIED]`, `Specified`
  - `BOL.02.05` GamePacket header (`packet_id` 10-bit, `sender_sub_client` 2-bit, `target_sub_client` 2-bit) — `[VERIFIED]`, `Specified`
  - `BOL.02.06` Compression adapters (raw DEFLATE / zlib / Snappy / None) — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01` (Layer 1)
- **Known Unknowns:** Whether BDS `1.21.51` compression byte `0x00` expects raw DEFLATE (RFC 1951) vs zlib-wrapped (RFC 1950).

### `BOL.03` — NBT Serialization (`crates/bol-nbt`)
- **Parent:** `BOL`
- **Responsibilities:** Full Bedrock NBT reading/writing in both Disk Little-Endian and Network Little-Endian (VarInt/ZigZag) modes, canonical sorting for block-state hashing, `level.dat` 8-byte header handling.
- **Children:**
  - `BOL.03.01` NBT Value AST (`Tag::Byte`..`Tag::LongArray`) with deterministic `BTreeMap` compound ordering — `[VERIFIED]`, `Specified`
  - `BOL.03.02` Disk Little-Endian codec (fixed `i32`/`i64`/`u16` lengths) — `[VERIFIED]`, `Specified`
  - `BOL.03.03` Network Little-Endian codec (ZigZag `i32`/`i64`/list/array lengths, VarUInt32 string lengths) — `[VERIFIED]`, `Specified`
  - `BOL.03.04` Canonical block-state NBT hasher (`{name, states}` sorted, no `version`, `"minecraft:unknown"` -> `-2`) — `[STRONG]`, `Specified`
  - `BOL.03.05` `level.dat` header (`storage_version: i32 LE` = `10`, `nbt_len: i32 LE`) + bounded Disk LE NBT root compound codec — `[VERIFIED]`, `Implemented` (`bol-world`, `IMPL-028`)
  - `BOL.03.06` Recursion-depth & total-allocation DoS guards — `[VERIFIED]`, `Specified`
- **Dependencies:** `BOL.01`, `BOL.02` (Layer 1)
- **Known Unknowns:** Exact `level.dat` header version byte (`10` vs `3`) on live BDS `1.21.51` save.

### `BOL.04` — RakNet v11 Transport (`crates/bol-raknet`)
- **Parent:** `BOL`
- **Responsibilities:** Sans-I/O RakNet v11 client & LAN discovery transport over UDP (IPv4/IPv6).
- **Children:**
  - `BOL.04.01` `SystemAddress` codec (IPv4 bitwise-inverted, IPv6 `sin6_family=23 LE` raw 16B) — `[VERIFIED]`, `Specified`
  - `BOL.04.02` Offline handshake packets (`0x01`, `0x1C`, `0x05`, `0x06`, `0x07`, `0x08`, `0x19`) & `MAGIC` — `[VERIFIED]`, `Specified`
  - `BOL.04.03` Tolerant `UnconnectedPong` MOTD parser/encoder (`;` delimited) — `[VERIFIED]`, `Specified`
  - `BOL.04.04` `FrameSet` (`0x80..=0x8F`), `Frame` (`u16 BE` bit-lengths, `u24 LE` wrap-safe indices), reliability modes `0..=7`, ordering channels `0..=31` — `[VERIFIED]`, `Specified`
  - `BOL.04.05` ACK (`0xC0`) / NACK (`0xA0`) range codec with DoS expansion caps — `[VERIFIED]`, `Specified`
  - `BOL.04.06` Split/fragment reassembler (`max_split_count`, `max_concurrent_splits`, byte cap, TTL) — `[VERIFIED]`, `Specified`
  - `BOL.04.07` Connected control packets (`0x09`, `0x10`, `0x13` with `10` vs `20` internal addr auto-detection, `0x00`, `0x03`, `0x15`) — `[STRONG]`, `Specified`
  - `BOL.04.08` Sliding-window congestion control, RTT estimator, retransmission queue, MTU ladder (`1492 -> 1400 -> 1200 -> 576`, IPv6 min `1280`) — `[STRONG]`, `Planned`
  - `BOL.04.09` Non-blocking UDP socket driver (IPv4 + IPv6 dual-stack, DNS resolution) — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01`, `BOL.02` (Layer 1)
- **Known Unknowns:** Exact official binary `INIT_RTT` / `DEFAULT_TIMEOUT` constants.

### `BOL.05` — Bedrock Protocol `766` & Encryption (`crates/bol-protocol`)
- **Parent:** `BOL`
- **Responsibilities:** Session state machine, ECDH P-384 + AES-256-CTR + 8B SHA-256 checksum transport crypto, typed packets for `1.21.51`/`1.21.50` (`766`).
- **Children:**
  - `BOL.05.01` `RequestNetworkSettings` (`0xC1`), `NetworkSettings` (`0x8F`), `Login` (`0x01`), `PlayStatus` (`0x02`), `Disconnect` (`0x05`) — `[VERIFIED]`, `Planned`
  - `BOL.05.02` `ServerToClientHandshake` (`0x03`), `ClientToServerHandshake` (`0x04`), ECDH P-384 + `AES-256-CTR` + checksum — `[VERIFIED]` / `[STRONG]`, `Planned`
  - `BOL.05.03` Resource Pack negotiation (`0x06`, `0x07`, `0x08`, `0x52`, `0x53`, `0x54`) — `[VERIFIED]`, `Planned`
  - `BOL.05.04` World init (`StartGame` `0x0B` w/ embedded items, `CreativeContent` `0x91`, `BiomeDefinitionList` `0x7A`, `ItemComponent` `0xA2`) — `CreativeContent` codec `[VERIFIED]` (`EV-048`, `IMPL-036`); full world-init registry body `[STRONG]`, `Planned`
  - `BOL.05.05` Chunks (`LevelChunk` `0x3A`, `RequestChunkRadius` `0x45`, `ChunkRadiusUpdated` `0x46`, `NetworkChunkPublisherUpdate` `0x79`, `SubChunk`/`Req` `0xAE`/`0xAF`) — `[VERIFIED]`, `Planned`
  - `BOL.05.06` Movement & action (`MovePlayer` `0x13`, `PlayerAction` `0x24`, `PlayerAuthInput` `0x90`, `CorrectPlayerMovePrediction` `0xA1`) — `[VERIFIED]` / `[STRONG]`, `Planned`
  - `BOL.05.07` Entities & blocks (`AddPlayer` `0x0C`, `AddActor` `0x0D`, `RemoveActor` `0x0E`, `MoveActorAbsolute` `0x12`, `MoveActorDelta` `0x6F`, `UpdateBlock` `0x15`, `SetActorData` `0x27`, `SetActorMotion` `0x28`, `UpdateAttributes` `0x1D`, `MobEffect` `0x1C`, `ActorEvent` `0x1B`, `Animate` `0x2C`, `BlockActorData` `0x38`) — `[VERIFIED]`, `Planned`
  - `BOL.05.08` Inventory & crafting (`InventoryTransaction` `0x1E`, `ContainerOpen` `0x2E`, `ContainerClose` `0x2F`, `InventoryContent` `0x31`, `InventorySlot` `0x32`, `CraftingData` `0x34`, `CreativeContent` `0x91`, `ItemStackRequest` `0x93`, `ItemStackResponse` `0x94`) — `InventoryContent`/`InventorySlot`/`ItemStackRequest`/`ItemStackResponse`/`CraftingData`/`CreativeContent`/`ContainerOpen`/`ContainerClose`/`ContainerSetData` codecs + item-stack/request/response/recipe types `[VERIFIED]` and implemented (`EV-047`, `EV-048`, `IMPL-035`, `IMPL-036`); grid crafting/creative creation request execution implemented; legacy `InventoryTransaction` (`0x1E`) execution, non-grid recipe execution, and open-container session state `[STRONG]`, `Planned`
  - `BOL.05.09` UI, chat, commands (`Text` `0x09`, `AvailableCommands` `0x4C`, `CommandRequest` `0x4D`, `CommandOutput` `0x4F`, `BossEvent` `0x4A`, `SetTitle` `0x58`, `ModalFormRequest` `0x64`, `ModalFormResponse` `0x65`, `ServerSettings` `0x66`/`0x67`, Scoreboard `0x6A`–`0x6C`, `ToastRequest` `0xBA`) — `[STRONG]`, `Planned`
  - `BOL.05.10` Events, sound, particles (`LevelEvent` `0x19`, `BlockEvent` `0x1A`, `PlaySound` `0x56`, `SpawnParticleEffect` `0x76`, `LevelSoundEvent` `0x7B`) — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01`, `BOL.02`, `BOL.03` (Layer 2)
- **Known Unknowns:** Complete v766 packet-field golden captures; `1.21.50` vs `1.21.51` palette/item hash diff.

### `BOL.06` — Authentication & Identity (`crates/bol-auth`)
- **Parent:** `BOL`
- **Responsibilities:** Legitimate Microsoft/XBL OAuth2 device-code auth, Mojang P-384 JWT chain validation, explicit offline mode (`online-mode=false`), secure Linux credential storage.
- **Children:**
  - `BOL.06.01` Ephemeral P-384 keypair generation, SPKI DER Base64 encoding, `ES384` JWS signing (`r||s` 96B) — `[VERIFIED]`, `Planned`
  - `BOL.06.02` Offline self-signed JWT chain + `clientData` builder — `[VERIFIED]`, `Planned`
  - `BOL.06.03` Microsoft Live Connect device-code + refresh token lifecycle — `[STRONG]`, `Planned`
  - `BOL.06.04` XBL User/Device (`P-256` ProofKey + `FILETIME` HTTP `Signature`), SISU/XSTS (`XErr` codes), `multiplayer.minecraft.net/authentication` — `[VERIFIED]` / `[STRONG]`, `Planned`
  - `BOL.06.05` Linux Secret Service / `keyring` storage + explicit non-plaintext fallback policy + `secrecy`/`zeroize` — `[VERIFIED]`, `Planned`
  - `BOL.06.06` Multi-account index (`$XDG_DATA_HOME/bol-rust/accounts.json`, `0600`, no secrets) — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01` (Layer 2)
- **Known Unknowns:** Universal OAuth revocation endpoint; `DeviceOS` handling on strict servers.

### `BOL.07` — World, Storage & Registries (`crates/bol-world`)
- **Parent:** `BOL`
- **Responsibilities:** Chunk/SubChunk v8/v9 storage, `Data3D` biomes & heightmaps, LevelDB (`leveldb-mcpe` raw deflate type `4`) key layout & persistence, `digp`/`actorprefix`, block/item/biome registries.
- **Children:**
  - `BOL.07.01` LevelDB chunk key codec (Overworld 9/10B, Nether/End 13/14B, signed-Y `0x2F`, tags `0x2B`–`0x41`, `0x76`, `digp`/`actorprefix`) — `[VERIFIED]`, `Implemented` (`IMPL-005`, `IMPL-033`)
  - `BOL.07.02` `digp` & `actorprefix` key codecs + actor storage (modern `digp` 8-byte key digests, global `actorprefix` LE NBT records, corpus-pinned key derivation, `0x41` version byte, `WorldStore` add/remove/load, `IMPL-031`; legacy inline `0x32` concatenated NBT entity list, unified `ChunkActors.legacy` load/save, `IMPL-032`) — `[VERIFIED]`, `Implemented`
  - `BOL.07.03` SubChunk v8/v9 paletted storage (`bpb` `0/1/2/3/4/5/6/8/16`, `u32 LE` no-overflow packing, YZX `(x<<8)|(z<<4)|y`, multi-layer waterlogging, disk NBT vs network ZigZag palettes, strict trailing-byte/palette/v9 embedded-Y validation, signed-Y chunk persistence, `IMPL-033`) — `[VERIFIED]`, `Implemented`
  - `BOL.07.04` `Data3D` heightmap (256 × `i16 LE`) & 24-section 3D paletted biome codec (YZX words, `127` repeat sentinel, `bpb == 0` single biome, biome queries, `IMPL-033`; heightmap order raw/uninterpreted) — `[VERIFIED]` / `[HYPOTHESIS]` (heightmap order), `Implemented`
  - `BOL.07.05` LevelDB storage engine adapter (`bedrock-crustaceans/leveldb` pure-Rust type `0/1/2/4` blocks, `WorldStore`, `ChunkRecordStore`, actor/chunk APIs) — `[VERIFIED]`, `Implemented`
  - `BOL.07.06` World lifecycle (`level.dat` + `db/` creation defaults, `create`/`open_existing`/`save`/`delete`, metadata validation, symlink-safe delete, and resilient sorted world discovery via `list_worlds`, `IMPL-028`..`IMPL-030`; live BDS crash recovery/`level.dat_old`/`levelname.txt` planned) — `[VERIFIED]`, `Partially Implemented`
  - `BOL.07.07` Block, Item, Biome (`pale_garden = 193`), and Recipe registries — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01`, `BOL.02`, `BOL.03` (Layer 2)
- **Known Unknowns:** Live-save `Data3D` heightmap index order only (biome order/sentinel/24-section count, `0x2C` version byte, and `bpb == 0` palette length resolved in `EV-046`).

### `BOL.08` — Text, Localization & Formatting (`crates/bol-text`)
- **Parent:** `BOL`
- **Responsibilities:** Bedrock `§0–§f` / `§g–§v` / `§k–§r` formatting parser, `.lang` localization loader with `%key` / `%1..%n` / `%%1` escaping, JSON rawtext decoder.
- **Children:**
  - `BOL.08.01` `§`-code rich text span parser (Bedrock material colors `§m` redstone, `§n` copper, `§v` resin — NOT Java!) — `[STRONG]`, `Specified`
  - `BOL.08.02` `.lang` key-value parser + cyclic-recursion-safe `%key` / positional substitution — `[STRONG]`, `Specified`
  - `BOL.08.03` JSON rawtext (`{"rawtext":[...]}`) decoder — `[STRONG]`, `Planned`
- **Dependencies:** `BOL.01` (Layer 1)
- **Known Unknowns:** Exact color-code reset behavior on `§l`/`§o`/`§k`; exact `§v` RGB constant.

### `BOL.09` — Gameplay, Physics & Simulation (`crates/bol-physics`, `crates/bol-game`)
- **Parent:** `BOL`
- **Responsibilities:** 20 TPS fixed-timestep player physics (`f32`, exact `sin`/`cos`, `Y->X->Z`, `0.5625` auto-step, `1.21.50` bounce `max()`), prediction rewind/replay, block breaking/placement, inventory state, entities, combat (no cooldown/sweep), singleplayer world tick & generation.
- **Dependencies:** `BOL.01`, `BOL.07` (Layer 3)
- **Status:** `Discovered` (child decomposition planned after core foundation)

### `BOL.10` — Assets & Resource Packs (`crates/bol-assets`)
- **Parent:** `BOL`
- **Responsibilities:** Clean-room loader for user-supplied Bedrock resource packs (`manifest.json`, `terrain_texture.json`, `flipbook_textures.json`, `blocks.json`, colormaps, `*.geo.json`, animations, render controllers, `fogs/`, `sound_definitions.json`, `font/`) + procedural fallback pack (zero proprietary assets in Git).
- **Dependencies:** `BOL.01`, `BOL.08` (Layer 3)
- **Status:** `Discovered`

### `BOL.11` — Rendering & Graphics (`crates/bol-render`)
- **Parent:** `BOL`
- **Responsibilities:** `wgpu` renderer supporting **both hardware OpenGL/GLES (`radeonsi` host requirement!) and Vulkan**, packed 8–12B subchunk meshes, shared quad index buffer w/ AO diagonal flip, frustum culling, opaque/cutout/entity/cloud (`Y=192..196`)/translucent/particle/fog/UI passes, dynamic lightmap LUT, bounded LRU GPU buffer cache.
- **Dependencies:** `BOL.01`, `BOL.07`, `BOL.10` (Layer 4)
- **Status:** `Discovered`

### `BOL.12` — UI, HUD & Audio (`crates/bol-ui`, `crates/bol-audio`)
- **Parent:** `BOL`
- **Responsibilities:** Clean-room native Rust screen state machines (Main Menu, Play/Servers/Friends, World Create, Settings, Pause, Death, Sleep, Chat/Commands, Forms, Scoreboard, Boss Bar, Containers, HUD) + `kira`/`cpal`/`lewton` spatial audio & streaming music. No embedded browser / Gameface.
- **Dependencies:** `BOL.01`, `BOL.08`, `BOL.09`, `BOL.10`, `BOL.11` (Layer 4)
- **Status:** `Discovered`

### `BOL.13` — Linux Platform & Client Application (`crates/bol-client`)
- **Parent:** `BOL`
- **Responsibilities:** Thin binary wrapping `winit` (X11 + Wayland), `gilrs` controllers, `arboard` clipboard, CLI/config/XDG dirs, session orchestrator, diagnostics & crash logging.
- **Dependencies:** All client library crates (Layer 5)
- **Status:** `Discovered`
