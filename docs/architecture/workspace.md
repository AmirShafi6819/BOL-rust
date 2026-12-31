# BOL-rust Workspace Architecture

## Layering Model (Enforced by `tools/check_layers.py`)

Higher layers may depend on lower layers; cycles, upward edges, and
dependencies missing from `tools/layers.json` are forbidden in CI. The table
below reflects the current registry (`tools/layers.json`); `IMPL-012`
registered `bol-render` (`L4`) -> `bol-mesh` (`L3`) and `IMPL-013` added
`bol-render` (`L4`) -> `bol-assets` (`L0`); `IMPL-014` added `bol-client`
(`L5`, allowed deps `bol-render`, `bol-mesh`, `bol-world`, `bol-assets`,
`bol-core`); `IMPL-017` added external `flate2` (pure-Rust `rust_backend`, already in the lockfile via `bol-protocol`) to `bol-assets` for bounded PNG inflate with no layer change. `M1-002` / ADR-0008 allows `bol-protocol` packet codecs (full `StartGame` NBT) to reuse `bol-nbt`, promoting `bol-protocol` to L2 (`bol-codec`, `bol-nbt`) and `bol-session` to L3. `M1-003` adds `sha2 = 0.11` (already in the lockfile) to `bol-session` for resource-pack integrity verification; no layer change. `M1-004` / ADR-0009 adds `bol-session` to `bol-client`'s allowed workspace dependencies (client remains L5; session remains L3) so the client can drive the headless session on a background worker thread; a `test-support` feature on `bol-session` exposes only the loopback fake server to client integration tests. `M1-007` adds `sha2 = 0.11` (already in the lockfile) to `bol-assets` for content-addressed SHA-256 verification of the bounded on-disk resource-pack cache; no layer change. `M1-005` adds external auth dependencies to `bol-auth`: `ureq` (rustls/`webpki-roots`, HTTPS-only), `p256` (P-256 ProofKey), `form_urlencoded`, and `keyring` with pure-Rust `async-secret-service`/`async-io`/`crypto-rust` for Linux Secret Service credential persistence; `bol-session::online_auth` exposes the production authenticator to `bol-client` without a direct `bol-client` -> `bol-auth` edge, so no layer change.

| Layer | Crate | Allowed workspace dependencies |
| :--- | :--- | :--- |
| 0 | `bol-core`, `bol-codec`, `bol-text`, `bol-assets` | none |
| 1 | `bol-nbt` | `bol-core`, `bol-codec` |
| 1 | `bol-raknet` | `bol-codec` |
| 1 | `bol-auth` | `bol-core` |
| 1 | `bol-physics` | `bol-core` |
| 2 | `bol-protocol` | `bol-codec`, `bol-nbt` |
| 2 | `bol-world` | `bol-core`, `bol-codec`, `bol-nbt` |
| 3 | `bol-game` | `bol-protocol` |
| 3 | `bol-session` | `bol-core`, `bol-codec`, `bol-raknet`, `bol-protocol`, `bol-auth` |
| 3 | `bol-mesh` | `bol-world` |
| 3 | `bol-cli` | `bol-core`, `bol-raknet` |
| 4 | `bol-render` | `bol-core`, `bol-mesh`, `bol-assets` |
| 5 | `bol-client` | `bol-render`, `bol-mesh`, `bol-world`, `bol-assets`, `bol-core`, `bol-session`, `bol-physics`, `bol-protocol`, `bol-nbt` (+ `serde_json` external, ADR-0010) |

Planned crates not yet in the registry: `bol-audio`, `bol-ui` (future platform
layers). `bol-game` (layer 3) hosts server-authoritative gameplay state
(inventory/item-stack execution, grid crafting, creative catalog; `IMPL-035`/
`IMPL-036`). `bol-client` is the application layer above `bol-render`
(persistent main-thread winit run loop + camera input, `IMPL-014`).

## Headless vs Platform Separation

- **Layers 0–2 (`bol-core`, `bol-codec`, `bol-text`, `bol-assets`, `bol-nbt`,
  `bol-raknet`, `bol-auth`, `bol-physics`, `bol-protocol`, `bol-world`) and
  headless Layer 3 (`bol-session`, `bol-mesh`, `bol-cli`):** zero GUI,
  audio, windowing, or GPU dependencies. Compile and run unit/fuzz tests
  rapidly on low-RAM Linux hosts (`4.8 GiB`) and headless CI runners.
- **Layer 4 (`bol-render`):** the GPU/windowing platform crate (`wgpu 31` +
  `winit 0.30`), isolated so changes in protocol/world/physics never recompile
  `wgpu`/`winit`.
- **Layer 5 (`bol-client`):** depends on `bol-render`, `bol-mesh`,
  `bol-world`, `bol-assets`, (since ADR-0009) `bol-session`, and (since
  ADR-0010) `bol-physics`, `bol-protocol`, `bol-nbt`, plus `serde_json` for
  modal forms, to host the persistent main-thread winit run loop while
  networking runs on a background worker, with client-side movement/collision
  queries and gameplay state (HUD/chat/inventory/forms state is not yet
  rendered natively).

## Low-RAM Build Strategy

See `.cargo/config.toml` and root `Cargo.toml`:
- `build.jobs = 2` (prevents OOM on 4-core / `4.8 GiB` host).
- `codegen-units = 16`, `debug = "line-tables-only"` in dev profile.
- `[profile.dev.package."*"] opt-level = 2, debug = false`.
