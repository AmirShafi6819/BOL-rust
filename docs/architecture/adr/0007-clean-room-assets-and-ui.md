# ADR-0007: Clean-Room Assets, Native Rust UI & Audio Stack

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`RES-006` and `RES-009` confirmed that Mojang assets (`bedrock-samples`, textures, `Mojangles.ttf`, sounds) are Minecraft EULA proprietary IP, and Bedrock Ore UI uses proprietary Coherent Gameface HTML/CSS/JS middleware.

## Decision
1. Never commit proprietary assets, binaries, or fonts into Git (enforced by `tools/check_public_tree.py`). Load user-supplied legitimate resource packs at runtime with clean-room procedural/debug fallback assets when absent.
2. Do **not** embed a browser/WebView engine. Implement native clean-room Rust screen state machines + compact GPU glyph/quad rendering (`egui` optional for debug/dev overlays).
3. Use permissively licensed audio crates (`kira` + `cpal` + `lewton` MIT/Apache-2.0) to avoid MPL-2.0 complexity unless multi-format decoding is later required.
