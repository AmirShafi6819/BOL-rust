# AGENTS.md — BOL-rust Autonomous Engineering Rules

## Identity

**BOL-rust (Bedrock on Linux)** — Independent native Linux reimplementation of the Minecraft Bedrock Edition client (`1.21.51` primary, `1.21.50` compatibility target) in Rust.

## Non-Negotiable Constraints

1. **Linux-only, Rust-first, clean-room client.** No wrappers, no proprietary assets/binaries in Git, no DRM/auth bypasses.
2. **Evidence-driven engineering.** Tag every important technical finding as `[VERIFIED]`, `[STRONG]`, `[HYPOTHESIS]`, or `[UNKNOWN]` with source citations.
3. **No fake implementations.** Never use mocks/hardcoded data as production behavior, never hide errors, never declare a subsystem complete without verified acceptance criteria.
4. **Version isolation.** Isolate `1.21.50` vs `1.21.51` deltas in dedicated compatibility layers rather than scattering version checks.
5. **Safe Rust first.** Any `unsafe` block must be isolated, justified, documented with safety invariants, independently reviewed, and tested.
6. **Hardware awareness.** Development host has 4 CPU cores and ~4.8 GiB RAM. Avoid runaway parallel builds (`CARGO_BUILD_JOBS=2` for heavy crates) and keep dev debuginfo lean.
7. **Git discipline.** Never work directly on `main` post-bootstrap. Own your assigned files/branch. Never run destructive git commands or leak secrets. Every meaningful milestone must be committed, pushed, and verified.

## Verification Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Task Registry & Shared Knowledge

- System taxonomy: `docs/research/system-taxonomy.md`
- Evidence ledger: `docs/research/evidence-ledger.md`
- Version compatibility matrix: `docs/compatibility/version-matrix.md`
- Behavioral parity matrix: `docs/compatibility/parity-matrix.md`
- Task registry: `docs/project/task-registry.md`
- Agent registry: `docs/project/agent-registry.md`
- Risk register: `docs/project/risk-register.md`
- Architecture decisions: `docs/architecture/adr/`
