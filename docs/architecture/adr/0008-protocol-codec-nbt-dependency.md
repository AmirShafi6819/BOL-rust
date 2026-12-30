# ADR-0008: Allow `bol-protocol` Packet Codecs to Depend on `bol-nbt`

- **Status:** Accepted
- **Date:** 2026-12-30

## Context

Protocol-766 packets such as `StartGame` (`0x0B`) embed **Network Little-Endian
NBT** compounds (block palette state compounds and `playerActorProperties`), and
later gameplay packets (inventory, actors, biome definitions) embed NBT as well.
`bol-nbt` already implements the bounded Disk/Network NBT codec (`IMPL-001`).

`tools/check_layers.py` currently requires every workspace dependency to have a
strictly lower layer number. `bol-protocol` and `bol-nbt` are both Layer 1, so
`bol-protocol` cannot depend on `bol-nbt`. Duplicating a second NBT parser inside
`bol-protocol` would create two codecs that can drift and double the attack
surface for untrusted network input.

## Decision

1. Add `bol-nbt` to `bol-protocol`'s allowed workspace dependencies and use the
   existing bounded NBT codec instead of duplicating NBT parsing.
2. Promote `bol-protocol` from Layer 1 to Layer 2 (`allowed_deps`:
   `bol-codec`, `bol-nbt`).
3. Promote `bol-session` from Layer 2 to Layer 3 so its dependency on
   `bol-protocol` still points strictly downward. Its dependency set and headless
   character are unchanged.
4. Keep the strict "dependency layer < dependent layer" rule in
   `tools/check_layers.py`; do not weaken the guard or introduce same-layer
   edges.
5. Update `tools/layers.json` and `docs/architecture/workspace.md` to reflect
   the new layer table.

No runtime dependency, public API removal, or platform coupling is introduced.

## Consequences

- `bol-protocol` gains a single, tested Network NBT implementation for
  `StartGame` block palette entries, player actor properties, and future packets.
- `bol-protocol` (`L2`) and `bol-session` (`L3`) remain headless crates with no
  GUI/GPU/audio dependencies; `bol-mesh`/`bol-cli` remain Layer 3, `bol-render`
  Layer 4, and `bol-client` Layer 5.
- Future protocol/version changes that touch NBT remain isolated in
  `bol-protocol` + `bol-nbt` per ADR-0003.
