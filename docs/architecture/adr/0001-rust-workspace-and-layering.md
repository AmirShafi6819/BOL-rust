# ADR-0001: Modular Cargo Workspace & Automated Layer Enforcement

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
BOL-rust spans networking, crypto, persistence, physics, assets, GPU rendering, audio, and UI, and is developed on a 4-core / `4.8 GiB` RAM Linux host. We need fast incremental builds, clean dependency boundaries, and zero accidental coupling between headless core crates and GUI/GPU crates.

## Decision
1. Split BOL-rust into focused crates across layers 0–5 (`bol-core` at Layer 0, up to `bol-client` at Layer 5).
2. Enforce allowed dependencies automatically using `tools/layers.json` and `tools/check_layers.py` (modeled on `horizon-rust/horizon`).
3. Enforce clean-room repo hygiene with `tools/check_public_tree.py`.
4. Cap dev builds at `jobs = 2` with `debug = "line-tables-only"` to prevent OOM.

## Consequences
- Headless crates compile and test in seconds with minimal RAM.
- Any upward/cyclic dependency fails CI immediately.
