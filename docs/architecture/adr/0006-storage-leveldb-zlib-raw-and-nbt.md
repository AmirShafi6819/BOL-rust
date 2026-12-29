# ADR-0006: Storage (`leveldb-mcpe` Type 4) & Dual Bedrock NBT

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`RES-005` verified that Bedrock LevelDB uses custom SSTable block compression trailer byte `4` (zlib-raw / RFC 1951), incompatible with stock Google LevelDB and `rusty-leveldb`, and that Bedrock uses both Disk Little-Endian NBT and Network Little-Endian (VarInt/ZigZag) NBT.

## Decision
1. Build a clean-room `bol-nbt` crate supporting both Disk LE and Network LE modes with `BTreeMap`-sorted compound keys (required for canonical FNV-1a 32-bit block-state hashing) and `level.dat` 8-byte header handling.
2. Build `bol-world` with exact Bedrock chunk key encoding (Overworld 9/10B, Nether/End 13/14B, `SubChunkPrefix` `0x2F` signed `i8` Y, `digp`/`actorprefix`), SubChunk v8/v9 YZX paletted storage, and `Data3D` parsing.
3. For persistent disk `.ldb` access in the next milestone, evaluate/integrate pure-Rust `bedrock-crustaceans/leveldb` (supports trailer bytes `0`/`1`/`2`/`4`) to avoid CMake/`libclang` build bloat.
