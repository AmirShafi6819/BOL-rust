# BOL-rust Workspace Architecture

## Layering Model (Enforced by `tools/check_layers.py`)

Higher layers may depend on lower layers; cycles, upward edges, and
dependencies missing from `tools/layers.json` are forbidden in CI. The table
below reflects the current registry (`tools/layers.json`); `IMPL-012`
registered `bol-render` (`L4`) -> `bol-mesh` (`L3`) and `IMPL-013` added
`bol-render` (`L4`) -> `bol-assets` (`L0`).

| Layer | Crate | Allowed workspace dependencies |
| :--- | :--- | :--- |
| 0 | `bol-core`, `bol-codec`, `bol-text`, `bol-assets` | none |
| 1 | `bol-nbt` | `bol-core`, `bol-codec` |
| 1 | `bol-raknet` | `bol-codec` |
| 1 | `bol-protocol` | `bol-codec` |
| 1 | `bol-auth` | `bol-core` |
| 1 | `bol-physics` | `bol-core` |
| 2 | `bol-world` | `bol-core`, `bol-codec`, `bol-nbt` |
| 2 | `bol-session` | `bol-core`, `bol-codec`, `bol-raknet`, `bol-protocol`, `bol-auth` |
| 3 | `bol-mesh` | `bol-world` |
| 3 | `bol-cli` | `bol-core`, `bol-raknet` |
| 4 | `bol-render` | `bol-core`, `bol-mesh`, `bol-assets` |

Planned crates not yet in the registry: `bol-game`, `bol-audio`, `bol-ui`
(future platform layers), `bol-client` (application layer above `bol-render`).

## Headless vs Platform Separation

- **Layers 0–2 (`bol-core`, `bol-codec`, `bol-text`, `bol-assets`, `bol-nbt`,
  `bol-raknet`, `bol-protocol`, `bol-auth`, `bol-physics`, `bol-world`,
  `bol-session`) and headless Layer 3 (`bol-mesh`, `bol-cli`):** zero GUI,
  audio, windowing, or GPU dependencies. Compile and run unit/fuzz tests
  rapidly on low-RAM Linux hosts (`4.8 GiB`) and headless CI runners.
- **Layer 4 (`bol-render`):** the GPU/windowing platform crate (`wgpu 31` +
  `winit 0.30`), isolated so changes in protocol/world/physics never recompile
  `wgpu`/`winit`.
- **`bol-client` (planned):** will depend on `bol-render`, world/game state,
  and session/networking to host the persistent main-thread run loop.

## Low-RAM Build Strategy

See `.cargo/config.toml` and root `Cargo.toml`:
- `build.jobs = 2` (prevents OOM on 4-core / `4.8 GiB` host).
- `codegen-units = 16`, `debug = "line-tables-only"` in dev profile.
- `[profile.dev.package."*"] opt-level = 2, debug = false`.
