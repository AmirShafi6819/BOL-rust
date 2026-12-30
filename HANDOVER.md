# HANDOVER — Wave 32: Recipe/Creative/Container Codecs & Grid Crafting (`IMPL-036`)

**Date:** 2026-12-30
**Branch / PR:** `test/low-memory-verification` (direct commits, no new PR)
**Base:** `64e8641` (`game: add protocol-766 inventory codecs and authoritative inventory executor`), stacked on unmerged PR #52 and earlier stacked PRs
**Scope:** Protocol-766 recipe/creative/container codecs in `bol-protocol` plus data-driven grid crafting, creative catalog, and creative/crafting `ItemStackRequest` execution in `bol-game`. No new dependencies, no `unsafe`.

## 1. What was implemented

- **`crates/bol-protocol/src/recipes.rs` (new):**
  - `CraftingData` (`0x34`) and `CreativeContent` (`0x91`) with strict bounds, trailing-byte rejection, and typed errors.
  - All recipe families: shaped (`1`/`7`), shapeless (`0`/`5`/`6`), furnace (`2`/`3`), multi/UUID (`4`), smithing transform (`8`), and smithing trim (`9`), plus potion type/container and material-reducer tables and `clean_recipes`.
  - `CreativeContentEntry` with network entry ID + item stack; UUID wire halves reversed on encode/decode; recipe/creative caps (`4096` recipes/entries, `64` outputs, `3` shaped grid dimension, bounded aux tables/Molang strings/etc.).
- **`crates/bol-protocol/src/containers.rs` (new):**
  - `ContainerOpen` (`0x2E`), `ContainerClose` (`0x2F`), `ContainerSetData` (`0x33`), `BlockPosition` (signed `VarInt` X/Z, unsigned `VarUInt` Y bit-pattern), furnace/brewing property constants, block/entity open constructors, strict trailing-byte/header validation.
- **`crates/bol-game/src/crafting.rs` (new):**
  - `RecipeBook` with `4096`-recipe cap, duplicate rejection, arbitrary explicit network IDs, `register_wire_recipe`/`from_crafting_data` selecting shaped/shapeless grid recipes and skipping non-grid entries.
  - `CraftingGrid`, `Ingredient::{Exact, WildcardMeta}` (`IntIdMeta` `0x7fff` wildcard), shaped trimmed/mirrored matching, shapeless greedy matching with 2x2 grid and max-9 gameplay ingredients, shaped precedence, deterministic recipe selection, output scaling with overflow checks.
  - Staged `craft_from_inventory` helper with rollback on full inventory/errors.
- **`crates/bol-game/src/creative.rs` (new):**
  - Bounded `CreativeCatalog` (`4096` entries) preserving arbitrary/sparse network entry IDs and insertion order, rejecting duplicate IDs, air entries, malformed stacks, and stack-limit violations; iterates and converts back to `CreativeContent`.
- **`crates/bol-game/src/inventory.rs` (updated):**
  - Inventory state now carries a `RecipeBook`, `CreativeCatalog`, and `creative_mode`.
  - Re-pinned gameplay semantics to `pmmp/PocketMine-MP@5.24.0` (protocol-766 target; zero-based recipe network IDs), replacing the Wave 31 `5.44.3` citation.
  - `Destroy` requires creative mode; `CreativeCreate` requires creative mode + catalog entry and stages the catalog stack in the virtual `CREATED_OUTPUT` container (UI ID `60`, UI slot `50`, no response entry).
  - Implemented `CraftRecipe`, `CraftRecipeAuto` (uses `repetitions`, ignores `repetitions2`/ingredients), `CraftingConsumeInput` (requires active crafting; may read virtual created output), `CraftingCreateSpecificResult` for multi-output recipes, and `DeprecatedCraftingResults` as a no-op.
  - End-of-request settlement validates pending creative/crafted output take-up, consumed-input ingredient matching (PMMP packed stack sorting/greedy allocation), and exact recipe output totals; every failure rolls back the staged inventory state.

## 2. Tests

- `bol-protocol`: 27 unit tests total (19 across inventory/recipes/containers: 7 new recipe/creative tests, 4 new container tests, 8 inventory tests). New coverage includes exact UUID-shaped bytes, all recipe families + aux tables, canonical empty/golden `CraftingData`, creative bounds, malformed/limit rejection, block-position negative Y, open/close/set-data roundtrips and bad header/trailing rejection.
- `bol-game`: 30 unit tests total (9 crafting, 3 creative, 18 inventory). New inventory integration tests cover creative-only Destroy, CreativeCreate gating/unknown IDs/pending output/virtual slot/dynamic container rejection/happy path, `CraftRecipe`/`CraftRecipeAuto` scaling, multi-output `CraftingCreateSpecificResult`, crafting precondition errors, and atomic transaction mismatch rollback.

## 3. Gates

- Targeted: `cargo fmt --all -- --check`, `cargo clippy -p bol-protocol -p bol-game --all-targets -- -D warnings`, `cargo test -p bol-protocol --lib` (27/27), `cargo test -p bol-game` (30/30) — all pass.
- Full `bash tools/verify.sh` local result: **all 11 stages passed in 88s** (`/tmp/opencode/bol-verify-crafting.log`), with `DISPLAY=:0.0`, `CARGO_BUILD_JOBS=2`, `RUST_TEST_THREADS=1`; 261 workspace tests and 61 `bol-world --features leveldb-storage` tests passed, zero failed/ignored; both Clippy runs, dev builds, `git diff --check`, public-tree guard, layer guard, `cargo fmt --check`, and five-frame hardware GL `bol-client` smoke (radeonsi, 27 buckets, 18 drawn/9 culled) passed.
- GitHub Actions CI for this commit: pending push/check.

## 4. Deferred / known limits

- No live BDS/client packet capture; schema is pinned to `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` (`c4d62581`), gameplay semantics to `pmmp/PocketMine-MP@5.24.0`, plus local exact-byte/roundtrip tests.
- Recipe gameplay is limited to shaped/shapeless grid recipes with `IntIdMeta` ingredients; item tags, string IDs, Molang, complex aliases, furnace/smoking/blasting, smithing, potion brewing, material reducer, and recipe unlocking are decoded by the protocol layer but not executed.
- No vanilla item/creative/recipe registries, exact max-stack/component/NBT tables, custom names, or durability correction; catalogs/recipes must be supplied by the caller.
- Crafting validation is modeled as consumed-input inventory actions + virtual created-output transfers rather than PMMP's generic `InventoryTransaction` action graph; no `CraftItem` event is emitted. Creative creation has no separate `CreateItemAction`/world event.
- Container open/close/set-data packets are codec-only; no open-container session state, legacy `InventoryTransaction` (`0x1E`), non-player/dynamic containers, or UI slot translation for arbitrary container types.
- Prior inventory/storage work remains on this branch with local verification; this wave does not regress those subsystems.

## 5. Evidence and docs

- `EV-048`, `UNK-008`, `IMPL-036`, parity `SYS-11`, taxonomy `BOL.05.08`, workspace architecture, `PROGRESS.md`.
- Pinned sources: `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50` (`c4d62581cb62d29ec426914c6b4d7e0ff835da9c`), `pmmp/PocketMine-MP@5.24.0` (`CraftingDataCache`, `CraftingDataPacket`, `CreativeContentPacket`, `CraftingManager`, `ShapedRecipe`, `ShapelessRecipe`, `CreativeInventory`, `CreativeInventoryCache`, `ItemStackRequestExecutor`, `CraftingTransaction`, `ItemStackResponseBuilder`).
