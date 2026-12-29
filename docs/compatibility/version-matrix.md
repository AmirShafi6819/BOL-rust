# Version Compatibility Matrix (`1.21.51` vs `1.21.50`)

> **Primary Reference:** Minecraft Bedrock Edition `1.21.51`
> **Compatibility Target:** Minecraft Bedrock Edition `1.21.50`
>
> All entries start unverified until Wave 1 (`RES-002`, `RES-005`) returns sourced evidence. Do not invent deltas.

| Subsystem | Aspect | `1.21.50` | `1.21.51` | Status / Confidence | Verification Test |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Protocol | Protocol Version Number | TBD (`RES-002`) | TBD (`RES-002`) | `[UNKNOWN]` | Handshake test |
| Protocol | RakNet Version | TBD (`RES-003`) | TBD (`RES-003`) | `[UNKNOWN]` | OpenConnection1 test |
| Protocol | Compression & Cipher Mode | TBD (`RES-002`) | TBD (`RES-002`) | `[UNKNOWN]` | Framing & crypto vector test |
| Protocol | Packet Struct Deltas | TBD (`RES-002`) | TBD (`RES-002`) | `[UNKNOWN]` | Golden byte-vector roundtrip |
| Registries | Block / Item / Biome IDs | TBD (`RES-005`) | TBD (`RES-005`) | `[UNKNOWN]` | Registry hash test |
| World | LevelDB / SubChunk / `Data3D` | TBD (`RES-005`) | TBD (`RES-005`) | `[UNKNOWN]` | World load/save roundtrip |
| Auth | Login JWT Chain & Endpoints | TBD (`RES-004`) | TBD (`RES-004`) | `[UNKNOWN]` | JWT validation test |
| Assets | Resource Pack / UI / Molang | TBD (`RES-006`) | TBD (`RES-006`) | `[UNKNOWN]` | Asset parser test |
