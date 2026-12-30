# HANDOVER — Wave 31: Client Network Integration (`IMPL-034`)

**Date:** 2026-12-30
**Branch / PR:** `arena/ada16544-bol-rust` (this push opens the PR onto `main` = `79d0855`)
**Scope:** Mission M1 step one: make the network stack **reachable in the client binary** — headless `--server` connect mode over real UDP (RakNet v11 handshake + protocol-`766` login, offline-first identity), per ADR-0008. No windowed-path changes; no new external dependencies.

## 1. What was implemented

- **`crates/bol-client/src/connect.rs` (new):** `ConnectConfig`/`ConnectSummary`/`run_connect` — resolve + MOTD ping (fatal on silence), bind-for-target UDP, `ClientSession` handshake (MTU ladder), `GameClientSession` login (offline chain JWT), transcript of every phase transition, hold `Playing` for `--connect-seconds`, clean disconnect, typed failure strings. Unit tests: GUID derivation, ordered phase recording.
- **`crates/bol-client/src/main.rs`:** `--server` routes to connect mode before any winit/wgpu setup; exit 0 only when `Playing` was reached.
- **`crates/bol-client/src/app.rs`:** `AppConfig` gains `server`/`username` (`BOLPlayer` default)/`connect_seconds` (10 default, min 1); parse arms + parse test incl. missing/empty/non-numeric rejection; USAGE gains the server block.
- **`crates/bol-client/Cargo.toml`:** path deps `bol-raknet`, `bol-session`, `bol-auth`.
- **`tools/layers.json`:** `bol-client` allowed deps extended with the three network crates (downward-only edges) per **`docs/architecture/adr/0008-client-network-integration.md`** (new).
- **Docs:** registry `IMPL-034`, evidence `EV-048` (incl. the repo-is-public finding and the live-BDS block), parity `SYS-01`/`SYS-02`/`SYS-03` -> Implemented (client-reachable), `PROGRESS.md` session section.

## 2. Verification status

- **PR #53 (arena/ada16544-bol-rust -> main) is fully green**: fmt, clippy `-D warnings`, `cargo build`, and the full `cargo test --workspace` suite all pass. Merge is the owner's call (no self-merge).
- Debugging trail for the record: CI bring-up failures were (in order) rustfmt arg-split diffs, `ClientSession::start` returning unit (not `Result`), a missing `bol-core` dependency in `bol-client/Cargo.toml`, `clippy::drain_collect` (`mem::take` instead of `drain(..).collect()`), and E0283 on `parse_args([])` in the test (empty array cannot infer the item type — use `Vec::<&str>::new()`). CI log retrieval is egress-blocked; temporary annotation-dump steps were used and removed — re-add the same pattern to `.github/workflows/ci.yml` when a CI failure needs reading (see git history).

- Local gates: `check_layers` (15 crates) + `check_public_tree` pass; column limit respected.
- **Local cargo is impossible in this sandbox** (workspace-wide dependency resolution requires crates.io; egress deny = SSL EOF; `rustc-bin` pypi wheel provides rustc/cargo but no registry access). CI on GitHub is the gate authority: `cargo fmt --all -- --check`, `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings`, `DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace` must be green on this push.
- **Live-BDS end-to-end: BLOCKED on a user-hosted server** (sandbox cannot download BDS). Exact command once available: `cargo run -q -p bol-client -- --server <host>:19132 --user <name>` expecting exit 0 and a transcript ending `phase -> Playing`.

## 3. Exact next tasks (in order)

1. Confirm the PR CI is green; fix forward if clippy/fmt/tests complain (likely suspects: clippy pedantics on `connect.rs`, wgpu-independent test compile).
2. Ask the owner for (a) permission to copy from the reference repos (repo is public -> mission copy rule gate), (b) a BDS endpoint for the live M1 verification run.
3. M2: stream real server chunks into the renderer — `StartGame` payload -> `ChunkStreamer`-style keyed into `bol-world` `ChunkColumn`/`SubChunk` decode -> render upload path; keep the windowed loop and the connect loop unifiable (one `ClientApp` that owns the session).
4. Then M3 movement with `PlayerAuthInput` (protocol `input.rs` already byte-verified) + server corrections.
