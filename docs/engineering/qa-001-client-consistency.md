# Client consistency and regression report

Baseline `d2fcdd4`. Tested source `9929384`. Linux x86_64, Rust 1.101.0, protocol 766, Xvfb with Mesa llvmpipe OpenGL. The server in the automated tests is the repository's loopback fixture.

## Reproduction

Run in a graphical Linux session with an active DISPLAY or WAYLAND_DISPLAY.

```sh
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1
tools/verify.sh
cargo test --locked -p bol-session --example check_session
BOL_PACKAGE_PROFILE=dev tools/package-local.sh /tmp/bol-local-build
```

[VERIFIED] The workspace run covers 16 crates. The 11 stages include strict Clippy for all targets, LevelDB checks, builds and a five-frame client run. For the verification script the local Cargo configuration used opt-level 0 for development dependencies to reduce compile time. The separate package build used the repository's dev profile. No Cargo settings were changed in Git.

| Run | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| Baseline workspace | 488 | 0 | 5 |
| Updated workspace | 535 | 0 | 5 |
| World with leveldb-storage | 72 | 0 | 0 |
| Session example | 2 | 0 | 0 |

World feature tests overlap workspace tests. The five opt-in tests require local game data for the terrain atlas, connected models, fixtures, fluids and other non-cube shapes. The baseline documentation tests were rerun separately after two builds shared a target directory.

## Evidence and limits

| Area | Observed locally | Remaining acceptance work |
| --- | --- | --- |
| M1 | [VERIFIED] The UDP loopback in `bol-session/tests/live_connection.rs` reaches encryption, login, pack handling, StartGame and spawn. The new example tests cover a streamed chunk packet and disconnect. | [UNKNOWN] Official BDS, a real Microsoft account and live pack differences. |
| M2 | [VERIFIED] Client server-scene tests cover palette replacement, cache accounting, shallow water, raycasts and mesh rendering. Lighting tests cover all six faces. | [UNKNOWN] Complete runtime registry parity, real game data and lighting beyond adjacent sections. |
| M3 | [VERIFIED] Controller and movement tests cover floor contact during descent, invalid rotations, relocation and replay. | [UNKNOWN] Live authority corrections, queue saturation under load and timing against a physical device. |
| M4 | [VERIFIED] Client and game tests cover network stack IDs, sparse grids, wildcard selection, form validation, HUD state and tick rollover. | [UNKNOWN] Full visual inventory, interactive crafting, container transactions and form UI on a live server. |
| M5 | [VERIFIED] Actor, audio and particle checks exercise packet fields. World tests check stored actor identities. | [UNKNOWN] End-to-end presentation, combat, vehicle behavior, weather, audio playback and mob simulation. |
| M6 | [VERIFIED] Input tests include large deltas and endpoint parsing. Storage tests distinguish dimension keys. | [UNKNOWN] Full menu navigation, controller support, dimension transitions and respawn. |
| M7 | [VERIFIED] [ADR 0011](../architecture/adr/0011-local-world-authority.md) compares local authority options. The existing storage adapter passes create, save and reopen tests. | [UNKNOWN] Integrated singleplayer, generation, redstone and AI. |
| M8 | [VERIFIED] Unpacked the local dev package, verified SHA256SUMS, ran the CLI and captured the last frame of a 120-frame demo. | [UNKNOWN] Release packaging, native GPU performance and soak stability. |

[VERIFIED] The packaged 960 × 600 demo drew 18 of 27 mesh buckets in frame one. The final center and corner brightness sums were both 281, yet 510,910 pixels differed in RGB from the corner. The updated smoke test rejects a flat clear color. The 120 frames took 11.140 seconds under concurrent CPU work. This software-rendered sample cannot predict native GPU frame rates.

## Live acceptance procedure

Use an authorized protocol-766 test endpoint configured for offline clients. The example makes a single connection, requires encryption, the login and pack events, StartGame, spawn and at least one chunk packet, then checks continuous play for 30 seconds from entering Playing. A packet count alone does not establish that chunk content renders correctly.

```sh
cargo run --locked -p bol-session --example check_session -- "$BDS_OFFLINE" BolTester
cargo run --locked -p bol-client -- --server "$BDS_OFFLINE" --username BolTester --game-dir "$BOL_GAME_DATA_DIR"
cargo run --locked -p bol-client -- --server "$BDS_ONLINE" --online --game-dir "$BOL_GAME_DATA_DIR"
```

Run the online check separately with the account holder present. Keep prompts, session data and credentials out of logs and issue reports. Record the server version, elapsed play time, chunk count and disconnect outcome. Neither live check was run here.
