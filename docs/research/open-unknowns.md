# Consolidated Open Unknowns Backlog

Items that require direct packet capture, BDS `1.21.50`/`1.21.51` save fixture inspection, or pinned upstream schema cross-checks before locking down full wire/behavioral parity.

| ID | Priority | Domain | Question | Verification Method |
| :--- | :---: | :--- | :--- | :--- |
| `UNK-001` | P0 | Protocol | Does BDS `1.21.51` compression byte `0x00` expect raw DEFLATE (RFC 1951) or zlib-wrapped (RFC 1950)? | Wire capture / `gophertunnel` v1.5x check |
| `UNK-002` | P0 | Protocol | Exact `1.21.50` vs `1.21.51` block/item palette hash & runtime ID diff (`StartGame`, `CreativeContent`, `BiomeDefinitionList`). | Dump BDS `1.21.50` vs `1.21.51` |
| `UNK-003` | P0 | Protocol | Exact encryption checksum input scope (compression byte + compressed bytes vs uncompressed), initial counter (`0`), and continuous CTR vs per-batch reset. | Cross-check `gophertunnel` + live handshake |
| `UNK-004` | P0 | Protocol | Complete `766` wire field layouts for `RequestNetworkSettings` (`0xC1`), `NetworkSettings` (`0x8F`), `ResourcePacksInfo` (`0x06`), `StartGame` (`0x0B`), `PlayerAuthInput` (`0x90`), `CorrectPlayerMovePrediction` (`0xA1`). | Pin `gophertunnel` / `bedrock-protocol-docs` v766 |
| `UNK-005` | P1 | World | `Data3D` biome coordinate order (Y-fastest vs X-fastest), `0xFF` sentinel meaning, trailing section count (`24` vs `25`). | Live `1.21.50` save (e.g. Pale Garden over Lush Caves) |
| `UNK-006` | P1 | World | SubChunk `bpb == 0` disk/network serialization (`palette_len` omitted vs `1`), chunk tag `0x2C` byte (`40`/`41`), `level.dat` header version (`10` vs `3`), tag `0x41` semantics. | Live `1.21.50` / `1.21.51` BDS save |
| `UNK-007` | P1 | Physics | Exact fluid/buoyancy/bubble column, cobweb, honey wall-slide, sweet berry bush, powder snow, slime restitution, ladder, creative fly, and elytra constants. | Differential trace vs BDS `1.21.51` |
| `UNK-008` | P1 | Inventory | Complete v766 `ItemStackRequestActionType` (`>=11`), `ContainerEnumName` (`DynamicContainer = 63` vs `66`), `CraftingData` discriminators, `EntityMetadataFlags` bit indices. | Pin `pmmp/BedrockProtocol` v766 schema |
| `UNK-009` | P2 | UI / Text | Color code reset rules on `§l`/`§o`/`§k`; exact `§v` RGB; `ModalFormRequest` `header`/`divider`/`label` `null` response behavior on `766`; `CommandParameter` flags. | Differential check against client / schema |
| `UNK-010` | P2 | Auth | Universal OAuth revocation endpoint for Live Connect grants; `DeviceOS` handling by strict online servers for native Linux clients. | Endpoint/server policy test |
| `UNK-011` | P2 | Block Entities | Verify `TrialSpawner` & `Vault` NBT IDs and `Sign`/`HangingSign` dual-side schema in `1.21.5x` worlds. | Live `1.21.51` world NBT dump |
| `UNK-012` | P2 | Graphics | Exact lockstep `wgpu` / `egui-wgpu` / `winit` versions compatible with `rustc 1.101.0` & Mesa `radeonsi` GL `4.5` on `4.8 GiB` host. | Build benchmark when adding `bol-render` |
