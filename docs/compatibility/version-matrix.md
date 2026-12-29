# Version Compatibility Matrix (`1.21.51` vs `1.21.50`)

> **Primary Reference:** Minecraft Bedrock Edition `1.21.51`
> **Compatibility Target:** Minecraft Bedrock Edition `1.21.50`
>
> Updated after Wave 1 research (`RES-001`–`RES-009`). Unverified items remain explicitly flagged.

| Subsystem | Aspect | `1.21.50` | `1.21.51` | Status / Confidence | Verification Test |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Protocol | Protocol Version Number | **`766`** | **`766`** | `[VERIFIED]` | `bol-core` + handshake test |
| Protocol | RakNet Version | **`11`** (`0x0B`) | **`11`** (`0x0B`) | `[VERIFIED]` / `[STRONG]` | `bol-raknet` OpenConnection1 test |
| Protocol | Framing & Compression | `0xFE` + (`0x00`/`0x01`/`0xFF`) | Same | `[VERIFIED]` (raw deflate vs zlib: `[UNKNOWN]`) | `bol-codec` + BDS capture (`UNK-001`) |
| Protocol | Encryption Cipher | `AES-256-CTR` + ECDH P-384 + 8B SHA-256 | Same | `[VERIFIED]` (checksum scope: `[STRONG]`) | Crypto vector + BDS test (`UNK-003`) |
| Protocol | `ResourcePacksInfo` (`0x06`) | Removed `behaviorPackEntries` & `forceServerPacks` | Same | `[VERIFIED]` | Golden `766` roundtrip |
| Protocol | `ItemRegistry` vs `StartGame` | `ItemData` stays inside `StartGame` (`0x0B`); split is `1.21.60` (`776`) | Same | `[VERIFIED]` | `StartGame` codec test |
| Protocol | Client Version String | `1.21.50` (`1.21.50.07`/`.10`) | `1.21.51` (`1.21.51.01`/`.02`) | `[STRONG]` | MOTD & `Login` JWT test |
| Protocol | `FullContainerName.dynamicId` | Optional in `766` | Same | `[VERIFIED]` | `ItemStackRequest` roundtrip |
| Gameplay | Jump / Bounce Rule | `vy = max(vy, jump_vel)` fix | Same | `[VERIFIED]` | `bol-core` physics unit test |
| Gameplay | Creaking Heart Spawn Rate | Baseline *The Garden Awakens* | Increased (`MCPE-187337`) | `[VERIFIED]` (changelog) | World gen parity test |
| Gameplay | Shaped Recipe Parsing / Block Render Layer / Magma Cube RP Override | Baseline `1.21.50` | Hotfix fixes | `[VERIFIED]` (changelog) / `[UNKNOWN]` (wire) | Recipe & asset test (`UNK-002`) |
| Registries | Block / Item / Biome Hash Diff | Baseline `766` (`pale_garden` = `193` `[STRONG]`) | Hotfix `766` — confirm zero ID drift | `[UNKNOWN]` (`UNK-002`) | BDS `1.21.50` vs `1.21.51` dump |
| Auth | Login JWT Envelope | Legacy Mojang P-384 JWT `chain` + `clientData` (`1.21.90+` adds OpenID) | Same | `[VERIFIED]` | JWT chain verification test |
| UI | Play Screen / Audio Settings | Trial Mode Ore UI, Sleep Screen redesign | New Play Screen UI, Audio Settings Ore UI updates | `[VERIFIED]` / `[STRONG]` | Clean-room UI screen checklist |
