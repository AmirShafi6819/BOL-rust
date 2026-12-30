# HANDOVER — Wave 24: `Data3D` Biomes + Signed-Y Chunk Column Assembly + Storage Bridge (`IMPL-027`)

**Date:** 2026-12-30
**Branch / PR:** `feat/wave24-world-data3d-chunk-assembly` (from `main@4d8d2a6`; PR #45, unmerged)
**Scope:** `bol-world` now has a complete modern chunk-column data path: the `Data3D` (`0x2B`) heightmap + 3D paletted biome codec, `ChunkColumn` assembly keyed by **signed section Y** (`-4..=19`), strict load/store/delete over raw records (`0x2C`/`0x2B`/`0x2F`), and a `ChunkRecordStore` trait implemented by `WorldStore` (`leveldb-storage`) for real on-disk persistence. A `bol-client` integration test loads a stored signed-Y column and meshes its decoded `PalettedStorage` through `bol_mesh::mesh_subchunk`. This fixes the older v4 branch's slot-indexed subchunk bug (`Vec` slots `0..24` instead of signed world section Y).

## 1. What was implemented

- **`Data3D` codec (`crates/bol-world/src/data3d.rs`, new):**
  - Ported from the verified PR #37 codec (`data3d.rs`), keeping its public shape:
    `Data3D { heightmap: [i16; 256], biome_sections: Vec<BiomeSection> }`,
    `BiomeSection::{Inherit, Paletted { bits_per_block, palette, indices }}`,
    `height_at`, `biome_at` (follows `Inherit` backwards).
  - Wire format: 512-byte `256 x i16 LE` heightmap (`(z << 4) | x`) followed by `16x16x16` biome sections (bottom-to-top, `YZX` order).
  - Header byte is `bpb << 1`; decode uses `header >> 1`. `bpb == 127` (`0xFE`/`0xFF`) is the inherit sentinel and copies the previous section with no extra bytes; canonical encode is `0xFF`; a sentinel in section `0` is rejected (`InvalidBiomeHeader`).
  - `bpb == 0` (`header 0x00`): no packed words, **no palette length**, one `i32 LE` biome ID.
  - `bpb > 0`: packed `YZX` `u32 LE` words (`word_count = 4096 / (32 / bpb)`), `u32 LE` palette length, `i32 LE` palette IDs; validates `bpb` (`VALID_BPB`: `0,1,2,3,4,5,6,8,16`), palette length/index bounds, and section count `<= MAX_BIOME_SECTIONS = 32`.
  - `BIOME_SECTION_COUNT = 24` for modern chunk versions `>= 40`; the standalone codec accepts up to 32 sections, while the chunk layer enforces exactly 24.
  - Added `SubChunkError::{InvalidBiomeHeader(u8), TooManyBiomeSections(usize)}` (+ `Display`) in `subchunk.rs`; existing `decode_data3d_heightmap` compatibility retained and re-exported from `lib.rs`.
- **Chunk column (`crates/bol-world/src/chunk.rs`, new):**
  - Constants `CHUNK_VERSION_1_18_30 = 40`, `CHUNK_VERSION_1_21_40 = 41`, `MIN_SUBCHUNK_Y = -4`, `MAX_SUBCHUNK_Y = 19`, `SUBCHUNK_SECTION_COUNT = 24`.
  - `ChunkColumn { version: u8, pos: ChunkPos, dimension: DimensionId, data3d: Option<Data3D>, subchunks: BTreeMap<i8, SubChunk> }`.
  - `ChunkColumn::new` rejects versions other than `40`/`41`; `section_y_for_world_y` uses `div_euclid(16)` and returns `None` outside `-64..=319`; `set_subchunk(section_y, subchunk)` validates signed range (`-4..=19`) and embedded metadata (`v9` must carry `Some(section_y)`, `v8` must carry `None`).
  - Queries: `subchunk(section_y)`, `block(x, world_y, z)`, `biome(x, world_y, z)` (maps signed section Y to Data3D section index `section_y + 4`), `heightmap()`. Queries enforce column-local `0..16` bounds and `DimensionId::{min_y,max_y_exclusive}`.
  - `ChunkRecordStore::{get_record, put_record, delete_record}` + `ChunkRecordError`; `load_chunk`, `store_chunk`, `delete_chunk`.
  - `load_chunk`: reads `0x2C` Version record first (falling back to legacy `0x76` so old chunks produce a clear `UnsupportedChunkVersion` rather than "missing"), requires the version record to be **exactly one byte**, returns `Ok(None)` only when no version record exists, rejects `Data2D` (`0x2D`), decodes `Data3D` and requires **exactly 24** biome sections, then reads every signed-Y `SubChunkPrefix` (`0x2F`) key from `-4` to `19` (negative Y encoded as signed `i8`, e.g. `-4 -> 0xFC`), rejecting malformed/corrupt records and v9 embedded-Y mismatches.
  - `store_chunk`: validates the version, Data3D section count, every subchunk key/meta, and **encodes every payload before the first write**; writes version + Data3D + present subchunks and deletes absent Data3D/subchunk records **plus stale legacy `Data2D` (`0x2D`) and `0x76` version records**. (Raw record interface has no transaction primitive; a mid-apply store failure returns `ChunkError::Record`.)
  - `delete_chunk`: deletes version/legacy version/Data2D/Data3D/all 24 signed subchunk keys; returns whether a modern or legacy version existed.
  - Typed errors: `ChunkError::{Record, MalformedVersionRecord, UnsupportedChunkVersion, LegacyData2D, InvalidBiomeSectionCount, Data3D, SubChunk, SubChunkYOutOfRange, SubChunkYMetadataMismatch}` + `Display`/`Error`.
- **Storage bridge (`crates/bol-world/src/storage.rs`):**
  - `impl<F: Files> ChunkRecordStore for WorldStore<F>` maps `get`/`put`/`delete` errors into `ChunkRecordError`; gated by the existing `leveldb-storage` feature.
  - New feature-gated test `full_chunk_column_roundtrips_and_deletes_on_disk`: stores a v41 column with 24 biome sections (`-64` height entry, biome 193 in section 23), a v9 subchunk at signed `-4` (`stone`) and a v8 subchunk at `19`, asserts the raw `-4` key ends in `0xFC` and no slot-indexed `0` key exists for `-4`, flushes/closes/reopens from disk with full equality, checks block/biome queries, deletes, verifies absence after another reopen, and verifies a second delete reports `false`.
- **Integration smoke (`crates/bol-client/tests/chunk_column_mesh.rs`, new; `bol-core` dev-dependency only):**
  - Stores a v41 column containing one runtime `PalettedStorage` subchunk at signed `-4` (one opaque block at local `(5,6,7)`), asserts raw key signed byte `0xFC`, reloads through `load_chunk`, and meshes the decoded layer with `bol_mesh::mesh_subchunk` -> `6` quads / `24` vertices / `36` indices, proving the stored chunk column feeds the real mesher.
- **Tests (`crates/bol-world/tests/world_formats.rs`, new):**
  - 13 integration tests: Data3D golden headers (`0x00`, `bpb<<1`, `0xFF` inherit, `0xFE` accepted, non-pow2 `bpb`), malformed payloads (truncated heightmap, >32 sections, invalid bpb, leading sentinel, truncated section, out-of-range palette index, encode-side invariants), signed-Y key golden bytes (`-4 -> 0xFC`, Nether dimension bytes, boundaries `-64/-49/-48/-1/0/319/-65/320`/`i32::MIN`/`MAX`), full column roundtrip/query/mixed sections, v40 support, dimension isolation (Overworld/Nether/End bounds), empty/version-only columns, malformed/legacy version records (empty, trailing byte, 22/39/42, `0x76`), legacy Data2D rejection, corrupt Data3D/subchunk records, validate-before-write + stale-record deletion (including legacy overwrite) + v8/v9 metadata mismatches, delete isolation, and store failure propagation.

## 2. Exact files changed

| File | Change |
|---|---|
| `crates/bol-world/src/data3d.rs` | New Data3D biome codec (ported from PR #37 verified version) |
| `crates/bol-world/src/chunk.rs` | New signed-Y chunk column assembly, record trait, load/store/delete, errors |
| `crates/bol-world/src/subchunk.rs` | `SubChunkError::{InvalidBiomeHeader,TooManyBiomeSections}` |
| `crates/bol-world/src/lib.rs` | Export `data3d`, `chunk`, re-exports, `decode_data3d_heightmap` |
| `crates/bol-world/src/storage.rs` | `ChunkRecordStore` impl for `WorldStore` + on-disk column roundtrip/delete test |
| `crates/bol-world/tests/world_formats.rs` | New 13-test integration suite |
| `crates/bol-client/tests/chunk_column_mesh.rs` | New stored column -> mesher smoke test |
| `crates/bol-client/Cargo.toml`, `Cargo.lock` | `bol-core` dev-dependency for the integration test (no new external deps) |
| `docs/project/task-registry.md` | `IMPL-027` row; `IMPL-005`/`IMPL-006` notes |
| `docs/compatibility/parity-matrix.md` | `SYS-05`/`SYS-06` status/test/reference updates |
| `docs/research/evidence-ledger.md` | `EV-040` (PMMP chunk version/section/Data3D verification + tests) |
| `docs/research/open-unknowns.md` | `UNK-005`/`UNK-006` partial resolutions |
| `HANDOVER.md`, `PROGRESS.md` | This handover + progress log |

No changes to `tools/layers.json`, root `Cargo.toml`, or existing unrelated crates.

## 3. Public API added

```rust
// bol_world::data3d (re-exported at crate root)
pub const BIOME_SECTION_COUNT: usize = 24;
pub const MAX_BIOME_SECTIONS: usize = 32;
pub const BIOME_SENTINEL_BPB: u8 = 127;
pub const BIOME_SECTION_INHERIT_HEADER: u8 = 0xFF;
pub enum BiomeSection { Inherit, Paletted { bits_per_block: u8, palette: Vec<i32>, indices: Vec<u16> } }
impl BiomeSection { pub fn uniform(biome_id: i32) -> Self; pub fn decode(&mut ByteReader<'_>) -> Result<Self, SubChunkError>; pub fn encode(&self, w: &mut ByteWriter) -> Result<(), SubChunkError>; }
pub struct Data3D { pub heightmap: [i16; 256], pub biome_sections: Vec<BiomeSection> }
impl Data3D { pub fn decode(&[u8]) -> Result<Self, SubChunkError>; pub fn encode(&self) -> Result<Vec<u8>, SubChunkError>; pub fn height_at(&self, x: usize, z: usize) -> Option<i16>; pub fn biome_at(&self, subchunk_index: usize, x: usize, y: usize, z: usize) -> Option<i32>; }

// bol_world::chunk (re-exported at crate root)
pub const CHUNK_VERSION_1_18_30: u8 = 40;
pub const CHUNK_VERSION_1_21_40: u8 = 41;
pub const MIN_SUBCHUNK_Y: i8 = -4;
pub const MAX_SUBCHUNK_Y: i8 = 19;
pub const SUBCHUNK_SECTION_COUNT: usize = 24;
pub enum ChunkError { Record(..), MalformedVersionRecord, UnsupportedChunkVersion(u8), LegacyData2D, InvalidBiomeSectionCount { actual: usize, expected: usize }, Data3D(SubChunkError), SubChunk(SubChunkError), SubChunkYOutOfRange(i8), SubChunkYMetadataMismatch { section_y: i8, embedded: Option<i8> } }
pub struct ChunkRecordError { pub message: String }
pub trait ChunkRecordStore { fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError>; fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError>; fn delete_record(&mut self, key: &[u8]) -> Result<(), ChunkRecordError>; }
pub struct ChunkColumn { pub version: u8, pub pos: ChunkPos, pub dimension: DimensionId, pub data3d: Option<Data3D>, pub subchunks: BTreeMap<i8, SubChunk> }
impl ChunkColumn { pub fn new(..) -> Result<Self, ChunkError>; pub fn section_y_for_world_y(i32) -> Option<i8>; pub fn set_subchunk(&mut self, i8, SubChunk) -> Result<(), ChunkError>; pub fn subchunk(&self, i8) -> Option<&SubChunk>; pub fn block(&self, usize, i32, usize) -> Option<&PaletteEntry>; pub fn biome(&self, usize, i32, usize) -> Option<i32>; pub fn heightmap(&self) -> Option<&[i16; 256]>; }
pub fn load_chunk(&mut impl ChunkRecordStore, ChunkPos, DimensionId) -> Result<Option<ChunkColumn>, ChunkError>;
pub fn store_chunk(&mut impl ChunkRecordStore, &ChunkColumn) -> Result<(), ChunkError>;
pub fn delete_chunk(&mut impl ChunkRecordStore, ChunkPos, DimensionId) -> Result<bool, ChunkError>;

// bol_world::storage (feature = "leveldb-storage")
impl<F: leveldb_files::Files> ChunkRecordStore for WorldStore<F>;
```

## 4. How to run

```bash
cargo test -p bol-world --lib --tests                        # 5 unit + 13 integration
cargo test -p bol-world --features leveldb-storage           # 12 unit (incl. 7 storage) + 13 integration
cargo test -p bol-client --test chunk_column_mesh            # stored column -> mesher smoke
cargo fmt --all -- --check
CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets -- -D warnings
CARGO_BUILD_JOBS=2 cargo clippy -p bol-world --features leveldb-storage --all-targets -- -D warnings
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo test --workspace
python3 tools/check_layers.py
python3 tools/check_public_tree.py
DISPLAY=:0.0 CARGO_BUILD_JOBS=2 cargo run -q -p bol-client -- --frames 5
```

## 5. Verified results

- `cargo fmt --all -- --check`: PASS.
- Workspace clippy `-D warnings`: PASS. Feature clippy `-p bol-world --features leveldb-storage --all-targets -- -D warnings`: PASS.
- `check_layers.py`: OK (15 workspace crates). `check_public_tree.py`: OK.
- `DISPLAY=:0.0 cargo test --workspace`: PASS. Counts: `bol-world` 18 default (5 unit + 13 integration); `bol-client` 29 (25 unit + 1 `chunk_column_mesh` + 3 `run_smoke`); `bol-mesh` 11; `bol-render` 50 (41 lib + 9 integration); `bol-assets` 29; all other crates unchanged and green.
- `cargo test -p bol-world --features leveldb-storage`: PASS (12 unit + 13 integration), including `storage::tests::full_chunk_column_roundtrips_and_deletes_on_disk`.
- Hardware GL smoke `bol-client --frames 5`: exit 0 on `(radeonsi, kabini, ACO)`, 27 buckets / 9 subchunks, drew 18/27, 9 culled.
- GitHub PR #45 CI: green (`build`, `check`, `check`).

## 6. Known risks / limitations

- **No live BDS save fixture yet:** format facts are verified against pinned `pmmp/PocketMine-MP@5.44.3` (`ChunkVersion.php`, `SubChunkVersion.php`, `LevelDB.php`, `Chunk.php`) and golden tests, but raw heightmap `i16` offset/signed semantics and real biome IDs still need a live `1.21.50`/`1.21.51` save (`UNK-005` residual).
- **`level.dat` not included:** `UNK-006` remaining items (`level.dat` header version `10` vs `3`, tag `0x41`, network `bpb == 0` cross-check) stay open.
- **Not wired into client runtime yet:** `bol-client` still renders its deterministic demo scene; the new test only proves a stored column can be loaded and meshed. Runtime world loading/streaming is future work.
- **No raw-record transaction:** `store_chunk` validates/encodes before writing, but a store failure mid-apply can leave a partially updated column because `ChunkRecordStore` has no batch primitive.
- **`SubChunk` metadata invariants:** `ChunkColumn::subchunks` is public; invalid direct insertions are caught by `store_chunk`/`set_subchunk`, but callers bypassing those APIs can construct an inconsistent in-memory column.

## 7. Exact next implementation task for the successor agent

**Task (`IMPL-028`): `level.dat` header + Little-Endian NBT world metadata codec in `bol-world`, with real fixture roundtrip and `WorldStore` integration.**

- Add `crates/bol-world/src/level_dat.rs` (from pinned/verified format: 8-byte header `storage_version: i32 LE` + `nbt_payload_len: i32 LE` + `i32 LE` data version? verify exact header against `RES-005`/PMMP `BedrockWorldData.php` before coding) with bounded decode/encode, malformed/truncated/oversized rejection, and typed `LevelDatError`; keep `unsafe_code = "forbid"` and no new dependencies (`bol-nbt` already present).
- Bridge `WorldStore`/raw record `level.dat` header NBT read/write if storage scope belongs there; test real on-disk `level.dat` fallback? Use a synthetic clean-room fixture only (never commit proprietary world files).
- Add golden bytes + malformed/roundtrip tests; update `UNK-006`, task-registry `IMPL-028`, parity `SYS-05`, evidence next available ID (`EV-041` after checking open branches), `HANDOVER.md`, `PROGRESS.md`; run full gates + hardware GL smoke.
- Do not commit proprietary BDS saves or touch existing PR #37/#44 branches.

## 8. Git state

- Branch `feat/wave24-world-data3d-chunk-assembly` created from `main@4d8d2a6` (PR #44 unmerged; PR #37 unmerged).
- Working tree contains the uncommitted `IMPL-027` implementation + tests + docs listed in section 2; stage only these paths, commit on the branch, push, open an unmerged PR against `main` (do not merge).
- Before starting the next task, confirm `main == origin/main` and keep the branch PR unmerged per project policy.
