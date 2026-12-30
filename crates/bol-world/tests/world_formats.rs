//! Integration tests for the `Data3D` codec and chunk-column assembly
//! (`IMPL-027`): wire golden bytes, signed subchunk Y keying (`-4..=19`),
//! full column roundtrips, legacy/corrupt rejection, and storage failures.

use bol_core::{ChunkPos, DimensionId};
use bol_nbt::Tag;
use bol_world::subchunk::{PaletteEntry, PalettedStorage, SubChunk};
use bol_world::{
    BIOME_SECTION_COUNT, BIOME_SECTION_INHERIT_HEADER, BIOME_SENTINEL_BPB, BiomeSection,
    CHUNK_VERSION_1_18_30, CHUNK_VERSION_1_21_40, ChunkColumn, ChunkError, ChunkKeyTag,
    ChunkRecordError, ChunkRecordStore, Data3D, LevelDbKey, MAX_BIOME_SECTIONS, MAX_SUBCHUNK_Y,
    MIN_SUBCHUNK_Y, SUBCHUNK_SECTION_COUNT, SUBCHUNK_VOLUME, SubChunkError, delete_chunk,
    encode_chunk_key, load_chunk, store_chunk, yzx_index,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct MemRecords {
    records: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl ChunkRecordStore for MemRecords {
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
        Ok(self.records.get(key).cloned())
    }

    fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError> {
        self.records.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_record(&mut self, key: &[u8]) -> Result<(), ChunkRecordError> {
        self.records.remove(key);
        Ok(())
    }
}

struct FailingStore {
    fail_get: bool,
    fail_put: bool,
    fail_delete: bool,
}

impl FailingStore {
    fn new(fail_get: bool, fail_put: bool, fail_delete: bool) -> Self {
        Self {
            fail_get,
            fail_put,
            fail_delete,
        }
    }
}

impl ChunkRecordStore for FailingStore {
    fn get_record(&mut self, _key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
        if self.fail_get {
            Err(ChunkRecordError::new("simulated get failure"))
        } else {
            Ok(None)
        }
    }

    fn put_record(&mut self, _key: &[u8], _value: &[u8]) -> Result<(), ChunkRecordError> {
        if self.fail_put {
            Err(ChunkRecordError::new("simulated put failure"))
        } else {
            Ok(())
        }
    }

    fn delete_record(&mut self, _key: &[u8]) -> Result<(), ChunkRecordError> {
        if self.fail_delete {
            Err(ChunkRecordError::new("simulated delete failure"))
        } else {
            Ok(())
        }
    }
}

fn record_key(
    pos: ChunkPos,
    dimension: DimensionId,
    tag: ChunkKeyTag,
    subchunk_y: Option<i8>,
) -> Vec<u8> {
    encode_chunk_key(LevelDbKey {
        chunk: pos,
        dimension,
        tag: tag as u8,
        subchunk_y,
    })
}

fn persistent_entry(name: &str) -> PaletteEntry {
    let mut block = BTreeMap::new();
    block.insert("name".into(), Tag::String(name.into()));
    block.insert("version".into(), Tag::Int(18_103_703));
    PaletteEntry::Persistent(block)
}

fn uniform_subchunk(version: u8, section_y: i8, name: &str) -> SubChunk {
    SubChunk {
        version,
        subchunk_y: (version == 9).then_some(section_y),
        layers: vec![PalettedStorage {
            is_runtime: false,
            bits_per_block: 0,
            palette: vec![persistent_entry(name)],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }],
    }
}

fn sample_data3d() -> Data3D {
    let mut heightmap = [0i16; 256];
    heightmap[0] = -64;
    heightmap[(5 << 4) | 3] = 128;
    heightmap[255] = 319;

    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(2, 4, 9)] = 2;
    indices[yzx_index(15, 15, 15)] = 1;

    let mut biome_sections = vec![BiomeSection::Inherit; BIOME_SECTION_COUNT];
    biome_sections[0] = BiomeSection::uniform(1);
    biome_sections[1] = BiomeSection::Paletted {
        bits_per_block: 2,
        palette: vec![1, 4, 42],
        indices,
    };
    biome_sections[2] = BiomeSection::Inherit;
    biome_sections[3] = BiomeSection::uniform(193);
    biome_sections[23] = BiomeSection::uniform(7);

    Data3D {
        heightmap,
        biome_sections,
    }
}

fn sample_column() -> ChunkColumn {
    let mut column = ChunkColumn::new(
        CHUNK_VERSION_1_21_40,
        ChunkPos::new(-3, 7),
        DimensionId::Overworld,
    )
    .expect("version 41 is supported");
    column.data3d = Some(sample_data3d());

    // Signed section -4: v9 payload with matching embedded Y, stone.
    column
        .set_subchunk(
            MIN_SUBCHUNK_Y,
            uniform_subchunk(9, MIN_SUBCHUNK_Y, "minecraft:stone"),
        )
        .expect("section -4 fits");

    // Signed section 0: v8 non-uniform 1-bpb layer with air + stone.
    let mut section_zero = PalettedStorage {
        is_runtime: false,
        bits_per_block: 1,
        palette: vec![
            persistent_entry("minecraft:air"),
            persistent_entry("minecraft:stone"),
        ],
        indices: vec![0u16; SUBCHUNK_VOLUME],
    };
    section_zero.indices[yzx_index(5, 6, 7)] = 1;
    column
        .set_subchunk(
            0,
            SubChunk {
                version: 8,
                subchunk_y: None,
                layers: vec![section_zero],
            },
        )
        .expect("section 0 fits");

    // Signed section 19 (top overworld section): v8 uniform air.
    column
        .set_subchunk(
            MAX_SUBCHUNK_Y,
            uniform_subchunk(8, MAX_SUBCHUNK_Y, "minecraft:air"),
        )
        .expect("section 19 fits");
    column
}

#[test]
fn data3d_roundtrip_golden_headers_and_queries() {
    assert_eq!(BIOME_SECTION_COUNT, 24);
    assert_eq!(BIOME_SENTINEL_BPB, 127);

    let data = sample_data3d();
    let bytes = data.encode().expect("encode sample");
    let decoded = Data3D::decode(&bytes).expect("decode sample");
    assert_eq!(decoded, data);

    // Heightmap occupies bytes 0..512 exactly as 256 little-endian i16s.
    assert_eq!(&bytes[0..2], &(-64i16).to_le_bytes());
    assert_eq!(
        &bytes[((5 << 4) | 3) * 2..((5 << 4) | 3) * 2 + 2],
        &128i16.to_le_bytes()
    );
    // Section 0 is uniform header 0x00 + i32 LE biome 1 (5 bytes).
    assert_eq!(&bytes[512..517], &[0x00, 0x01, 0x00, 0x00, 0x00]);
    // Section 1 is bpb 2 encoded as header `2 << 1 = 0x04`.
    assert_eq!(bytes[517], 0x04);

    assert_eq!(decoded.height_at(3, 5), Some(128));
    assert_eq!(decoded.height_at(0, 0), Some(-64));
    assert_eq!(decoded.height_at(15, 15), Some(319));
    assert_eq!(decoded.height_at(16, 0), None);
    assert_eq!(decoded.height_at(0, 16), None);

    assert_eq!(decoded.biome_at(0, 0, 0, 0), Some(1));
    assert_eq!(decoded.biome_at(1, 2, 4, 9), Some(42));
    assert_eq!(decoded.biome_at(2, 2, 4, 9), Some(42), "inherit section 1");
    assert_eq!(decoded.biome_at(3, 0, 0, 0), Some(193));
    assert_eq!(decoded.biome_at(23, 15, 15, 15), Some(7));
    assert_eq!(decoded.biome_at(24, 0, 0, 0), None);
    assert_eq!(decoded.biome_at(0, 16, 0, 0), None);
    assert_eq!(decoded.biome_at(0, 0, 16, 0), None);
    assert_eq!(decoded.biome_at(0, 0, 0, 16), None);
}

#[test]
fn data3d_golden_uniform_inherit_and_fe_sentinel() {
    let data = Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![BiomeSection::uniform(1), BiomeSection::Inherit],
    };
    let bytes = data.encode().expect("encode");
    assert_eq!(bytes.len(), 512 + 5 + 1);
    assert!(bytes[..512].iter().all(|&b| b == 0));
    assert_eq!(
        &bytes[512..],
        &[0x00, 0x01, 0x00, 0x00, 0x00, BIOME_SECTION_INHERIT_HEADER]
    );

    // PMMP decodes `header >> 1 == 127`, so 0xFE is accepted as inherit too.
    let mut sentinel_fe = vec![0u8; 512];
    sentinel_fe.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00, 0xFE]);
    let decoded = Data3D::decode(&sentinel_fe).expect("0xFE inherit accepted");
    assert_eq!(
        decoded.biome_sections,
        vec![BiomeSection::uniform(1), BiomeSection::Inherit]
    );
    assert_eq!(decoded.encode().expect("re-encode")[517], 0xFF);
}

#[test]
fn data3d_non_power_of_two_bpb_roundtrips() {
    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(0, 0, 0)] = 5;
    indices[yzx_index(15, 15, 15)] = 3;
    let data = Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![
            BiomeSection::Paletted {
                bits_per_block: 3,
                palette: vec![1, 2, 3, 4, 5, 6],
                indices,
            },
            BiomeSection::Inherit,
        ],
    };
    let decoded = Data3D::decode(&data.encode().expect("encode")).expect("decode");
    assert_eq!(decoded, data);
    assert_eq!(decoded.biome_at(0, 0, 0, 0), Some(6));
    assert_eq!(decoded.biome_at(0, 15, 15, 15), Some(4));
    assert_eq!(decoded.biome_at(1, 0, 0, 0), Some(6));
    assert_eq!(decoded.biome_at(1, 15, 15, 15), Some(4));
}

#[test]
fn data3d_rejects_malformed_payloads() {
    assert_eq!(
        Data3D::decode(&[0u8; 511]),
        Err(SubChunkError::TruncatedHeightmap)
    );

    // 33 sections: one explicit + 32 inherit sentinels.
    let mut too_many = vec![0u8; 512];
    too_many.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00]);
    too_many.extend(std::iter::repeat_n(
        BIOME_SECTION_INHERIT_HEADER,
        MAX_BIOME_SECTIONS,
    ));
    assert_eq!(
        Data3D::decode(&too_many),
        Err(SubChunkError::TooManyBiomeSections(33))
    );

    // Invalid bpb 7 (header `7 << 1 = 14`).
    let mut bad_bpb = vec![0u8; 512];
    bad_bpb.push(7 << 1);
    assert_eq!(
        Data3D::decode(&bad_bpb),
        Err(SubChunkError::InvalidBitsPerBlock(7))
    );

    // Leading inherit sentinel has no previous section.
    let mut leading_inherit = vec![0u8; 512];
    leading_inherit.push(BIOME_SECTION_INHERIT_HEADER);
    assert_eq!(
        Data3D::decode(&leading_inherit),
        Err(SubChunkError::InvalidBiomeHeader(0xFF))
    );
    let mut leading_inherit_fe = vec![0u8; 512];
    leading_inherit_fe.push(0xFE);
    assert_eq!(
        Data3D::decode(&leading_inherit_fe),
        Err(SubChunkError::InvalidBiomeHeader(0xFF))
    );

    // Truncated bpb 2 section reports a codec error, not a panic.
    let mut truncated = vec![0u8; 512];
    truncated.push(2 << 1);
    assert!(matches!(
        Data3D::decode(&truncated),
        Err(SubChunkError::Codec(_))
    ));

    // bpb 1 with first index 1 but palette length 1 -> out-of-bounds index.
    let mut bad_palette_idx = vec![0u8; 512];
    bad_palette_idx.push(1 << 1);
    bad_palette_idx.extend_from_slice(&1u32.to_le_bytes());
    for _ in 1..128 {
        bad_palette_idx.extend_from_slice(&0u32.to_le_bytes());
    }
    bad_palette_idx.extend_from_slice(&1u32.to_le_bytes());
    bad_palette_idx.extend_from_slice(&1i32.to_le_bytes());
    assert_eq!(
        Data3D::decode(&bad_palette_idx),
        Err(SubChunkError::InvalidPaletteIndex {
            index: 1,
            palette_len: 1,
        })
    );

    // Encode-side invariant checks.
    let bad_bpb0 = BiomeSection::Paletted {
        bits_per_block: 0,
        palette: vec![1],
        indices: {
            let mut v = vec![0u16; SUBCHUNK_VOLUME];
            v[10] = 1;
            v
        },
    };
    assert_eq!(
        bad_bpb0.encode(&mut bol_codec::ByteWriter::new()),
        Err(SubChunkError::InvalidPaletteIndex {
            index: 1,
            palette_len: 1,
        })
    );
    let bad_bpb2 = BiomeSection::Paletted {
        bits_per_block: 2,
        palette: vec![1],
        indices: {
            let mut v = vec![0u16; SUBCHUNK_VOLUME];
            v[0] = 2;
            v
        },
    };
    assert_eq!(
        bad_bpb2.encode(&mut bol_codec::ByteWriter::new()),
        Err(SubChunkError::InvalidPaletteIndex {
            index: 2,
            palette_len: 1,
        })
    );
    assert_eq!(
        BiomeSection::Paletted {
            bits_per_block: 7,
            palette: vec![1],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }
        .encode(&mut bol_codec::ByteWriter::new()),
        Err(SubChunkError::InvalidBitsPerBlock(7))
    );
    let mut too_many_sections = vec![BiomeSection::uniform(1); MAX_BIOME_SECTIONS + 1];
    too_many_sections[0] = BiomeSection::uniform(1);
    assert_eq!(
        Data3D {
            heightmap: [0i16; 256],
            biome_sections: too_many_sections,
        }
        .encode(),
        Err(SubChunkError::TooManyBiomeSections(MAX_BIOME_SECTIONS + 1))
    );
}

#[test]
fn signed_section_y_keys_golden_bytes_and_boundaries() {
    assert_eq!(SUBCHUNK_SECTION_COUNT, 24);
    assert_eq!(MIN_SUBCHUNK_Y, -4);
    assert_eq!(MAX_SUBCHUNK_Y, 19);

    assert_eq!(ChunkColumn::section_y_for_world_y(-64), Some(-4));
    assert_eq!(ChunkColumn::section_y_for_world_y(-49), Some(-4));
    assert_eq!(ChunkColumn::section_y_for_world_y(-48), Some(-3));
    assert_eq!(ChunkColumn::section_y_for_world_y(-1), Some(-1));
    assert_eq!(ChunkColumn::section_y_for_world_y(0), Some(0));
    assert_eq!(ChunkColumn::section_y_for_world_y(319), Some(19));
    assert_eq!(ChunkColumn::section_y_for_world_y(-65), None);
    assert_eq!(ChunkColumn::section_y_for_world_y(320), None);
    assert_eq!(ChunkColumn::section_y_for_world_y(i32::MIN), None);
    assert_eq!(ChunkColumn::section_y_for_world_y(i32::MAX), None);

    // Overworld key: x i32 LE, z i32 LE, tag 0x2F, signed y i8.
    let key = record_key(
        ChunkPos::new(-3, 7),
        DimensionId::Overworld,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4),
    );
    let mut expected = Vec::new();
    expected.extend_from_slice(&(-3i32).to_le_bytes());
    expected.extend_from_slice(&7i32.to_le_bytes());
    expected.push(0x2F);
    expected.push(0xFC);
    assert_eq!(key, expected);
    assert_eq!(key.len(), 10);

    // Nether key carries dimension i32 before tag + signed y.
    let nether = record_key(
        ChunkPos::new(1, -2),
        DimensionId::Nether,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4),
    );
    assert_eq!(nether.len(), 14);
    assert_eq!(&nether[8..12], &1i32.to_le_bytes());
    assert_eq!(nether[12], 0x2F);
    assert_eq!(nether[13], 0xFC);

    // Store boundary sections at -4 and 19 and prove raw keys are signed Y,
    // not slot indices 0..24.
    let mut store = MemRecords::default();
    let column = sample_column();
    store_chunk(&mut store, &column).expect("store column");

    let key_neg4 = record_key(
        column.pos,
        column.dimension,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4),
    );
    let key_pos19 = record_key(
        column.pos,
        column.dimension,
        ChunkKeyTag::SubChunkPrefix,
        Some(19),
    );
    assert!(store.records.contains_key(&key_neg4));
    assert!(store.records.contains_key(&key_pos19));
    // sample_column also has section 0, which legitimately keys as 0; the
    // top section must key as signed 19, never as slot index 23.
    assert!(store.records.contains_key(&record_key(
        column.pos,
        column.dimension,
        ChunkKeyTag::SubChunkPrefix,
        Some(0),
    )));
    assert!(
        !store.records.contains_key(&record_key(
            column.pos,
            column.dimension,
            ChunkKeyTag::SubChunkPrefix,
            Some(23),
        )),
        "section 19 must not be keyed as slot 23"
    );

    // Minimal column with only section -4 proves it is not re-keyed as slot 0.
    let mut only_neg4 = ChunkColumn::new(
        CHUNK_VERSION_1_21_40,
        ChunkPos::new(8, 8),
        DimensionId::Overworld,
    )
    .expect("column");
    only_neg4
        .set_subchunk(-4, uniform_subchunk(9, -4, "minecraft:stone"))
        .expect("section -4");
    let mut store_neg4 = MemRecords::default();
    store_chunk(&mut store_neg4, &only_neg4).expect("store -4 only");
    assert!(store_neg4.records.contains_key(&record_key(
        only_neg4.pos,
        only_neg4.dimension,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4),
    )));
    assert!(!store_neg4.records.contains_key(&record_key(
        only_neg4.pos,
        only_neg4.dimension,
        ChunkKeyTag::SubChunkPrefix,
        Some(0),
    )));
    assert_eq!(
        load_chunk(&mut store_neg4, only_neg4.pos, only_neg4.dimension),
        Ok(Some(only_neg4))
    );

    assert_eq!(
        load_chunk(&mut store, column.pos, column.dimension),
        Ok(Some(column))
    );
}

#[test]
fn full_column_roundtrip_queries_and_mixed_sections() {
    let mut store = MemRecords::default();
    let column = sample_column();
    store_chunk(&mut store, &column).expect("store column");
    let loaded = load_chunk(&mut store, column.pos, column.dimension)
        .expect("load")
        .expect("column present");
    assert_eq!(loaded, column);
    assert_eq!(
        loaded.subchunks.keys().copied().collect::<Vec<_>>(),
        vec![MIN_SUBCHUNK_Y, 0, MAX_SUBCHUNK_Y]
    );

    // Block queries across signed-Y sections and inside a 1-bpb palette.
    let stone = loaded.block(0, -64, 0).expect("section -4 stone");
    let PaletteEntry::Persistent(map) = stone else {
        panic!("expected persistent stone entry");
    };
    assert_eq!(
        map.get("name"),
        Some(&Tag::String("minecraft:stone".into()))
    );
    assert!(
        loaded.block(5, 6, 7).is_some(),
        "paletted stone at local y 6"
    );
    assert!(loaded.block(5, 7, 7).is_some(), "air entry still resolves");
    let air_entry = loaded.block(5, 7, 7).expect("air entry");
    let PaletteEntry::Persistent(map) = air_entry else {
        panic!("expected persistent air entry");
    };
    assert_eq!(map.get("name"), Some(&Tag::String("minecraft:air".into())));
    assert!(loaded.block(0, 304, 0).is_some(), "section 19 air present");
    assert_eq!(loaded.block(0, 64, 0), None, "absent section 4");
    assert_eq!(loaded.block(0, 320, 0), None);
    assert_eq!(loaded.block(0, -65, 0), None);
    assert_eq!(loaded.block(16, 0, 0), None);
    assert_eq!(loaded.block(0, 0, 16), None);

    // Biome queries map world Y to Data3D index via signed section Y.
    assert_eq!(loaded.biome(0, -64, 0), Some(1));
    assert_eq!(loaded.biome(2, -44, 9), Some(42), "section -3 index 1");
    assert_eq!(loaded.biome(2, -28, 9), Some(42), "inherit section -2");
    assert_eq!(loaded.biome(0, -16, 0), Some(193), "section -1 index 3");
    assert_eq!(loaded.biome(0, 319, 0), Some(7), "section 19 index 23");
    assert_eq!(loaded.biome(0, 320, 0), None);
    assert_eq!(loaded.biome(16, 0, 0), None);
    assert_eq!(loaded.biome(0, 0, 16), None);
    assert_eq!(loaded.heightmap().map(|h| h[(5 << 4) | 3]), Some(128));

    // Version 40 shares the exact same modern layout and works too.
    let mut v40 = ChunkColumn::new(
        CHUNK_VERSION_1_18_30,
        ChunkPos::new(9, -11),
        DimensionId::Overworld,
    )
    .expect("v40");
    v40.data3d = Some(sample_data3d());
    v40.set_subchunk(0, uniform_subchunk(8, 0, "minecraft:stone"))
        .expect("section 0");
    let mut store40 = MemRecords::default();
    store_chunk(&mut store40, &v40).expect("store v40");
    assert_eq!(
        load_chunk(&mut store40, v40.pos, v40.dimension),
        Ok(Some(v40))
    );
}

#[test]
fn dimensions_use_independent_columns_and_bounds() {
    let mut store = MemRecords::default();
    let pos = ChunkPos::new(-1, -1);
    let mut overworld =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("overworld");
    overworld
        .set_subchunk(-4, uniform_subchunk(9, -4, "minecraft:stone"))
        .expect("overworld -4");

    let mut nether =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Nether).expect("nether");
    nether
        .set_subchunk(0, uniform_subchunk(9, 0, "minecraft:netherrack"))
        .expect("nether 0");
    nether
        .set_subchunk(7, uniform_subchunk(9, 7, "minecraft:lava"))
        .expect("nether 7");

    let mut end = ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::End).expect("end");
    end.set_subchunk(15, uniform_subchunk(9, 15, "minecraft:end_stone"))
        .expect("end 15");

    store_chunk(&mut store, &overworld).expect("store overworld");
    store_chunk(&mut store, &nether).expect("store nether");
    store_chunk(&mut store, &end).expect("store end");

    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Ok(Some(overworld))
    );
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Nether),
        Ok(Some(nether))
    );
    assert_eq!(load_chunk(&mut store, pos, DimensionId::End), Ok(Some(end)));

    let nether_loaded = load_chunk(&mut store, pos, DimensionId::Nether)
        .expect("load nether")
        .expect("present");
    assert_eq!(nether_loaded.block(0, -1, 0), None);
    assert!(nether_loaded.block(0, 0, 0).is_some());
    assert!(nether_loaded.block(0, 127, 0).is_some());
    assert_eq!(nether_loaded.block(0, 128, 0), None);

    let end_loaded = load_chunk(&mut store, pos, DimensionId::End)
        .expect("load end")
        .expect("present");
    assert!(end_loaded.block(0, 255, 0).is_some());
    assert_eq!(end_loaded.block(0, 256, 0), None);
}

#[test]
fn empty_and_version_only_columns_roundtrip() {
    let mut store = MemRecords::default();
    let pos = ChunkPos::new(0, 0);
    let empty = ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld)
        .expect("valid empty column");
    assert!(empty.data3d.is_none());
    assert!(empty.subchunks.is_empty());
    assert_eq!(empty.block(0, 0, 0), None);
    assert_eq!(empty.biome(0, 0, 0), None);
    assert!(empty.heightmap().is_none());

    store_chunk(&mut store, &empty).expect("store empty");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Ok(Some(empty))
    );

    // A version-only record (no Data3D, no subchunks) loads as an empty column.
    let version_only_pos = ChunkPos::new(4, 4);
    store
        .put_record(
            &record_key(
                version_only_pos,
                DimensionId::Overworld,
                ChunkKeyTag::Version,
                None,
            ),
            &[CHUNK_VERSION_1_21_40],
        )
        .expect("put version");
    let loaded = load_chunk(&mut store, version_only_pos, DimensionId::Overworld)
        .expect("load version-only")
        .expect("present");
    assert!(loaded.data3d.is_none());
    assert!(loaded.subchunks.is_empty());

    // Without a version record the chunk does not exist, even if stale
    // Data3D/subchunk bytes happen to be present.
    let stale_pos = ChunkPos::new(7, 7);
    store
        .put_record(
            &record_key(stale_pos, DimensionId::Overworld, ChunkKeyTag::Data3D, None),
            &[0u8; 100],
        )
        .expect("put stale");
    assert_eq!(
        load_chunk(&mut store, stale_pos, DimensionId::Overworld),
        Ok(None)
    );
}

#[test]
fn rejects_bad_and_legacy_version_records() {
    let pos = ChunkPos::new(1, 2);
    let version_key = record_key(pos, DimensionId::Overworld, ChunkKeyTag::Version, None);
    let legacy_key = record_key(
        pos,
        DimensionId::Overworld,
        ChunkKeyTag::VersionLegacy,
        None,
    );

    let mut store = MemRecords::default();
    store.put_record(&version_key, &[]).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::MalformedVersionRecord)
    );

    // Version record with trailing bytes is malformed (must be exactly 1 byte).
    store.put_record(&version_key, &[41, 0]).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::MalformedVersionRecord)
    );

    for bad in [22u8, 39, 42] {
        store.put_record(&version_key, &[bad]).expect("put");
        assert_eq!(
            load_chunk(&mut store, pos, DimensionId::Overworld),
            Err(ChunkError::UnsupportedChunkVersion(bad))
        );
    }

    // Legacy 0x76 record with a pre-1.18 byte surfaces the version error, not
    // "missing".
    store.delete_record(&version_key).expect("delete");
    store.put_record(&legacy_key, &[7]).expect("put legacy");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::UnsupportedChunkVersion(7))
    );
    store
        .put_record(&legacy_key, &[])
        .expect("put empty legacy");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::MalformedVersionRecord)
    );

    // A legacy Data2D record alongside a modern version is rejected.
    store.delete_record(&legacy_key).expect("delete legacy");
    store.put_record(&version_key, &[41]).expect("put version");
    store
        .put_record(
            &record_key(pos, DimensionId::Overworld, ChunkKeyTag::Data2D, None),
            &[0u8; 4],
        )
        .expect("put data2d");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::LegacyData2D)
    );
}

#[test]
fn rejects_corrupt_data3d_and_subchunk_records() {
    let pos = ChunkPos::new(4, 4);
    let mut store = MemRecords::default();
    store
        .put_record(
            &record_key(pos, DimensionId::Overworld, ChunkKeyTag::Version, None),
            &[CHUNK_VERSION_1_21_40],
        )
        .expect("put version");
    let data3d_key = record_key(pos, DimensionId::Overworld, ChunkKeyTag::Data3D, None);

    // Truncated Data3D.
    store.put_record(&data3d_key, &[0u8; 10]).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::Data3D(SubChunkError::TruncatedHeightmap))
    );

    // Valid standalone Data3D with 2 sections is wrong for a chunk column.
    let two_sections = Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![BiomeSection::uniform(1), BiomeSection::uniform(2)],
    }
    .encode()
    .expect("encode");
    store.put_record(&data3d_key, &two_sections).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::InvalidBiomeSectionCount {
            actual: 2,
            expected: 24
        })
    );

    // Heightmap-only Data3D has zero sections -> rejected by chunk layer.
    store.put_record(&data3d_key, &[0u8; 512]).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::InvalidBiomeSectionCount {
            actual: 0,
            expected: 24
        })
    );

    // Leading inherit and invalid bpb propagate as Data3D codec errors.
    let mut leading = vec![0u8; 512];
    leading.push(0xFF);
    store.put_record(&data3d_key, &leading).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::Data3D(SubChunkError::InvalidBiomeHeader(0xFF)))
    );
    let mut bad_bpb = vec![0u8; 512];
    bad_bpb.push(14);
    store.put_record(&data3d_key, &bad_bpb).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::Data3D(SubChunkError::InvalidBitsPerBlock(7)))
    );

    // Remove Data3D, then corrupt a subchunk record.
    store.delete_record(&data3d_key).expect("delete data3d");
    let neg4_key = record_key(
        pos,
        DimensionId::Overworld,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4),
    );
    store
        .put_record(&neg4_key, &[7, 1, 0])
        .expect("put subchunk");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::SubChunk(SubChunkError::UnsupportedVersion(7)))
    );

    // Truncated v9 subchunk returns a codec error instead of panicking.
    store.put_record(&neg4_key, &[9, 1]).expect("put truncated");
    assert!(matches!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::SubChunk(_))
    ));

    // v9 payload embedded Y disagrees with its signed key (-4).
    let mismatched = SubChunk {
        version: 9,
        subchunk_y: Some(3),
        layers: vec![PalettedStorage {
            is_runtime: false,
            bits_per_block: 0,
            palette: vec![persistent_entry("minecraft:stone")],
            indices: vec![0u16; SUBCHUNK_VOLUME],
        }],
    }
    .encode()
    .expect("encode mismatch");
    store.put_record(&neg4_key, &mismatched).expect("put");
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Err(ChunkError::SubChunkYMetadataMismatch {
            section_y: -4,
            embedded: Some(3)
        })
    );
}

#[test]
fn store_validates_before_writing_and_deletes_absent_records() {
    let pos = ChunkPos::new(2, 2);
    let key = |tag, y| record_key(pos, DimensionId::Overworld, tag, y);

    // Out-of-range subchunk map key is rejected before any store write.
    let mut bad_range =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    bad_range
        .subchunks
        .insert(20, uniform_subchunk(8, 20, "minecraft:stone"));
    let mut store = MemRecords::default();
    assert_eq!(
        store_chunk(&mut store, &bad_range),
        Err(ChunkError::SubChunkYOutOfRange(20))
    );
    assert!(store.records.is_empty(), "validation error must not write");

    // v9 embedded Y mismatch injected through the public map is rejected.
    let mut bad_v9 =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    bad_v9
        .subchunks
        .insert(0, uniform_subchunk(9, 1, "minecraft:stone"));
    assert_eq!(
        store_chunk(&mut store, &bad_v9),
        Err(ChunkError::SubChunkYMetadataMismatch {
            section_y: 0,
            embedded: Some(1)
        })
    );
    assert!(store.records.is_empty());

    // v8 with an embedded Y is not representable on disk -> rejected.
    let mut bad_v8 =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    let mut v8_with_y = uniform_subchunk(8, 0, "minecraft:stone");
    v8_with_y.subchunk_y = Some(5);
    bad_v8.subchunks.insert(0, v8_with_y);
    assert_eq!(
        store_chunk(&mut store, &bad_v8),
        Err(ChunkError::SubChunkYMetadataMismatch {
            section_y: 0,
            embedded: Some(5)
        })
    );
    assert!(store.records.is_empty());

    // Data3D wrong section count rejected before writing version.
    let mut bad_data =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    bad_data.data3d = Some(Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![BiomeSection::uniform(1)],
    });
    assert_eq!(
        store_chunk(&mut store, &bad_data),
        Err(ChunkError::InvalidBiomeSectionCount {
            actual: 1,
            expected: 24
        })
    );
    assert!(store.records.is_empty());

    // A subchunk payload that fails encode also prevents all writes.
    let mut bad_payload =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    let mut invalid_storage = uniform_subchunk(8, 0, "minecraft:stone");
    invalid_storage.layers[0].bits_per_block = 7;
    bad_payload.subchunks.insert(0, invalid_storage);
    assert!(matches!(
        store_chunk(&mut store, &bad_payload),
        Err(ChunkError::SubChunk(SubChunkError::InvalidBitsPerBlock(7)))
    ));
    assert!(store.records.is_empty());

    // Storing a reduced column deletes absent Data3D/subchunk records.
    let mut full = sample_column();
    full.pos = pos;
    store_chunk(&mut store, &full).expect("store full");
    assert!(store.records.contains_key(&key(ChunkKeyTag::Data3D, None)));
    assert!(
        store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(-4)))
    );
    assert!(
        store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(0)))
    );
    assert!(
        store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(19)))
    );

    let mut reduced =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, full.pos, full.dimension).expect("column");
    reduced
        .set_subchunk(19, uniform_subchunk(8, 19, "minecraft:air"))
        .expect("section 19");
    store_chunk(&mut store, &reduced).expect("store reduced");
    assert!(!store.records.contains_key(&key(ChunkKeyTag::Data3D, None)));
    assert!(
        !store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(-4)))
    );
    assert!(
        !store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(0)))
    );
    assert!(
        store
            .records
            .contains_key(&key(ChunkKeyTag::SubChunkPrefix, Some(19)))
    );
    assert_eq!(
        load_chunk(&mut store, full.pos, full.dimension),
        Ok(Some(reduced))
    );

    // Storing over a legacy column clears stale 0x2D / 0x76 records so the
    // modern column reloads cleanly.
    let mut legacy_store = MemRecords::default();
    legacy_store
        .put_record(&key(ChunkKeyTag::VersionLegacy, None), &[7])
        .expect("put legacy version");
    legacy_store
        .put_record(&key(ChunkKeyTag::Data2D, None), &[0u8; 4])
        .expect("put data2d");
    let modern =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");
    store_chunk(&mut legacy_store, &modern).expect("modern store over legacy");
    assert!(
        !legacy_store
            .records
            .contains_key(&key(ChunkKeyTag::VersionLegacy, None))
    );
    assert!(
        !legacy_store
            .records
            .contains_key(&key(ChunkKeyTag::Data2D, None))
    );
    assert_eq!(
        load_chunk(&mut legacy_store, pos, DimensionId::Overworld),
        Ok(Some(modern))
    );
}

#[test]
fn delete_chunk_removes_records_for_only_the_target_column() {
    let mut store = MemRecords::default();
    let pos = ChunkPos::new(-2, 5);
    let other_pos = ChunkPos::new(-2, 6);
    let mut overworld = sample_column();
    overworld.pos = pos;
    let mut nether =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Nether).expect("nether");
    nether
        .set_subchunk(0, uniform_subchunk(9, 0, "minecraft:netherrack"))
        .expect("nether 0");
    let mut other =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, other_pos, DimensionId::Overworld).expect("other");
    other
        .set_subchunk(1, uniform_subchunk(8, 1, "minecraft:dirt"))
        .expect("other 1");
    store_chunk(&mut store, &overworld).expect("store overworld");
    store_chunk(&mut store, &nether).expect("store nether");
    store_chunk(&mut store, &other).expect("store other");

    assert!(delete_chunk(&mut store, pos, DimensionId::Overworld).expect("delete"));
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Overworld),
        Ok(None)
    );
    assert_eq!(
        load_chunk(&mut store, pos, DimensionId::Nether),
        Ok(Some(nether))
    );
    assert_eq!(
        load_chunk(&mut store, other_pos, DimensionId::Overworld),
        Ok(Some(other))
    );
    // All records for the deleted overworld column are gone.
    assert!(!store.records.contains_key(&record_key(
        pos,
        DimensionId::Overworld,
        ChunkKeyTag::Version,
        None
    )));
    assert!(!store.records.contains_key(&record_key(
        pos,
        DimensionId::Overworld,
        ChunkKeyTag::Data3D,
        None
    )));
    assert!(!store.records.contains_key(&record_key(
        pos,
        DimensionId::Overworld,
        ChunkKeyTag::SubChunkPrefix,
        Some(-4)
    )));
    // Deleting again reports false but still succeeds.
    assert!(!delete_chunk(&mut store, pos, DimensionId::Overworld).expect("delete again"));
}

#[test]
fn record_store_failures_propagate() {
    let pos = ChunkPos::new(0, 0);
    let column =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, DimensionId::Overworld).expect("column");

    let mut fail_get = FailingStore::new(true, false, false);
    assert_eq!(
        load_chunk(&mut fail_get, pos, DimensionId::Overworld),
        Err(ChunkError::Record(ChunkRecordError::new(
            "simulated get failure"
        )))
    );
    assert_eq!(
        delete_chunk(&mut fail_get, pos, DimensionId::Overworld),
        Err(ChunkError::Record(ChunkRecordError::new(
            "simulated get failure"
        )))
    );

    let mut fail_put = FailingStore::new(false, true, false);
    assert_eq!(
        store_chunk(&mut fail_put, &column),
        Err(ChunkError::Record(ChunkRecordError::new(
            "simulated put failure"
        )))
    );

    // Version put succeeds, then the first absent-record delete fails.
    let mut fail_delete = FailingStore::new(false, false, true);
    assert_eq!(
        store_chunk(&mut fail_delete, &column),
        Err(ChunkError::Record(ChunkRecordError::new(
            "simulated delete failure"
        )))
    );

    // Error display includes useful context.
    assert_eq!(
        ChunkError::SubChunkYOutOfRange(20).to_string(),
        "subchunk section Y 20 outside -4..=19"
    );
    assert_eq!(
        ChunkError::InvalidBiomeSectionCount {
            actual: 2,
            expected: 24
        }
        .to_string(),
        "Data3D has 2 biome section(s), expected 24"
    );
}
