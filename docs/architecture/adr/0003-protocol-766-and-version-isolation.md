# ADR-0003: Protocol `766` & Isolated Version Compatibility

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`RES-002` and `RES-005` verified that Minecraft Bedrock `1.21.50` and `1.21.51` share **protocol version `766`**. `1.21.60` shifts to `776` (moving `ItemData` to `ItemRegistryPacket`), and `1.21.90` shifts auth to OpenID/PlayFab.

## Decision
1. Represent supported targets explicitly via `bol_core::TargetVersion` (`V1_21_50`, `V1_21_51`) in a dedicated version layer.
2. Keep protocol `766` codecs isolated inside `bol-protocol` rather than scattering version checks across gameplay/UI.
3. Validate framing (`0xFE`, compression header `0x00`/`0x01`/`0xFF`), `AES-256-CTR` + ECDH P-384 + 8B SHA-256 checksum, and `1.21.50` vs `1.21.51` registry diffs against golden vectors (`Sandertv/gophertunnel` MIT oracle / BDS captures when available).

## Consequences
- Prevents accidental contamination from `1.21.60` (`776`) or `1.21.90+` (`818+`) docs.
- Isolates any future discovered `1.21.50` vs `1.21.51` delta to one module.
