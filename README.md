# BOL-rust — Bedrock on Linux

**BOL-rust** is an independent, native Linux reimplementation of the **Minecraft Bedrock Edition** client, written primarily in Rust.

> **Repository Status:** Private engineering foundation (Phase 0–1 active).
> No proprietary Minecraft binaries, assets, or captured account data are stored in this repository.

## Project Targets

| Parameter | Value |
| :--- | :--- |
| Primary Reference Version | Minecraft Bedrock Edition `1.21.51` |
| Compatibility Target | Minecraft Bedrock Edition `1.21.50` |
| Platform | Linux (native, x86_64) |
| Language | Rust (`1.101.0` toolchain verified) |
| Repository Visibility | **Private** |

## Non-Goals

- Not a Minecraft clone or simplified voxel demo.
- Not a Bedrock dedicated server.
- Not a launcher/wrapper around the original Minecraft binary.
- No DRM/licensing/authentication bypasses and no redistribution of proprietary game assets or binaries.
- External services such as Marketplace are documented but not mandatory for core client parity.

## Documentation Map

- [Architecture](docs/architecture/) — System boundaries, ADRs, lifecycle, and interface contracts.
- [Research](docs/research/) — Living system taxonomy, evidence ledger, protocol/format/binary research, unknowns.
- [Compatibility](docs/compatibility/) — Version delta matrix (`1.21.50` vs `1.21.51`) and behavioral parity matrix.
- [Performance](docs/performance/) — Benchmark methodology, profiles, bottlenecks, optimization records.
- [Engineering](docs/engineering/) — Development standards, testing strategy, security model, dependency decisions.
- [Project Management](docs/project/) — Roadmap, task registry, agent registry, risk register, recovery runbook.

## Building & Checking

For a full local check, run `bash tools/verify.sh` from a graphical Linux session.
It runs the repository guards, formatting, Clippy, tests and development builds
for the workspace and optional storage backend, then a five-frame smoke test.
Stages run sequentially and stop at the first error. The defaults are two Cargo
jobs and one test thread. Use `CARGO_BUILD_JOBS=1 bash tools/verify.sh` to
reduce build concurrency further. The script keeps Cargo's existing build cache.

For individual workspace checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Legal Notice

Minecraft is a trademark of Mojang AB / Microsoft Corporation. BOL-rust is an independent clean-room engineering project and is not affiliated with, endorsed by, or sponsored by Mojang AB or Microsoft Corporation.
