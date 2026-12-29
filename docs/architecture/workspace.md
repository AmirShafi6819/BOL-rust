# BOL-rust Workspace Architecture

## Layering Model (Enforced by `tools/check_layers.py`)

Higher layers may depend on lower layers; cycles and upward edges are forbidden in CI.

```mermaid
flowchart TD
    L0["Layer 0: bol-core"]
    L1a["Layer 1: bol-codec"]
    L1b["Layer 1: bol-nbt"]
    L1c["Layer 1: bol-raknet"]
    L1d["Layer 1: bol-text"]
    L2a["Layer 2: bol-protocol (planned)"]
    L2b["Layer 2: bol-auth (planned)"]
    L2c["Layer 2: bol-world"]
    L3a["Layer 3: bol-physics / bol-game (planned)"]
    L3b["Layer 3: bol-assets (planned)"]
    L4a["Layer 4: bol-render (planned)"]
    L4b["Layer 4: bol-audio / bol-ui (planned)"]
    L5["Layer 5: bol-client (planned)"]

    L0 --> L1a
    L0 --> L1b
    L0 --> L1c
    L0 --> L1d
    L1a --> L1b
    L1a --> L1c
    L1a --> L2a
    L1b --> L2a
    L1a --> L2c
    L1b --> L2c
    L0 --> L2b
    L2c --> L3a
    L1d --> L3b
    L2c --> L4a
    L3b --> L4a
    L3a --> L4b
    L4a --> L4b
    L4b --> L5
```

## Headless vs Platform Separation

- **Layers 0–2 (`bol-core`, `bol-codec`, `bol-nbt`, `bol-raknet`, `bol-text`, `bol-world`, `bol-protocol`, `bol-auth`):** Zero GUI, audio, windowing, or GPU dependencies. Compile and run unit/fuzz tests rapidly on low-RAM Linux hosts (`4.8 GiB`) and headless CI runners.
- **Layers 3–5:** Platform crates isolated so changes in protocol/world/physics never recompile `wgpu`/`winit`.

## Low-RAM Build Strategy

See `.cargo/config.toml` and root `Cargo.toml`:
- `build.jobs = 2` (prevents OOM on 4-core / `4.8 GiB` host).
- `codegen-units = 16`, `debug = "line-tables-only"` in dev profile.
- `[profile.dev.package."*"] opt-level = 2, debug = false`.
