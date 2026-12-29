# ADR-0005: Legacy P-384 JWT Auth & Explicit Offline Separation

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`RES-004` verified that protocol `766` (`1.21.50`/`1.21.51`) uses legacy Mojang-signed P-384 (`ES384`, 120B SPKI DER, raw `r||s` 96B) JWT chains via `multiplayer.minecraft.net/authentication` (OpenID/PlayFab arrived in `1.21.90+`).

## Decision
1. Implement legitimate Microsoft Live Connect device-code -> Xbox Live (P-256 `ProofKey` + `FILETIME` `Signature`) -> SISU/XSTS -> `multiplayer.minecraft.net/authentication` flows behind an abstract auth provider trait in `bol-auth`.
2. Support explicit offline username-based mode **strictly for `online-mode=false` servers**, never silently falling back from failed online auth.
3. Store secrets via Linux Secret Service (`keyring`) and `secrecy`/`zeroize`; never write plaintext tokens or log headers.
