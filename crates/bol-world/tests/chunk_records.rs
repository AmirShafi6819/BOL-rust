//! Integration tests for `Data3D` and signed-Y chunk column record assembly
//! (`IMPL-033`), including feature-gated on-disk `WorldDirectory` persistence.

use bol_core::{ChunkPos, DimensionId};
use bol_nbt::Tag;
use bol_world::subchunk::PaletteEntry;
use bol_world::{
    BIOME_SECTION_COUNT, BiomeSection, CHUNK_VERSION_1_21_40, ChunkColumn, ChunkError,
    ChunkFinalization, ChunkRecordError, ChunkRecordStore, ChunkRecordWrite, Data3D, Data3DError,
    MAX_SUBCHUNK_Y, MIN_SUBCHUNK_Y, PalettedStorage, SUBCHUNK_VOLUME, SubChunk, delete_chunk,
    encode_chunk_key, load_chunk, store_chunk, yzx_index,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct MapStore(BTreeMap<Vec<u8>, Vec<u8>>);

impl ChunkRecordStore for MapStore {
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
        Ok(self.0.get(key).cloned())
    }
    fn apply_chunk_writes(&mut self, writes: &[ChunkRecordWrite]) -> Result<(), ChunkRecordError> {
        for write in writes {
            match write {
                ChunkRecordWrite::Put { key, value } => {
                    self.0.insert(key.clone(), value.clone());
                }
                ChunkRecordWrite::Delete { key } => {
                    self.0.remove(key);
                }
            }
        }
        Ok(())
    }
}

fn block(name: &str) -> BTreeMap<String, Tag> {
    let mut map = BTreeMap::new();
    map.insert("name".into(), Tag::String(name.into()));
    map.insert("version".into(), Tag::Int(18_100_000));
    map
}

fn sample_column(pos: ChunkPos, dimension: DimensionId) -> ChunkColumn {
    let mut column =
        ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, dimension).expect("version 41 supported");
    let mut heightmap = [0i16; 256];
    heightmap[0] = -64;
    heightmap[255] = 319;
    let mut sections = vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT];
    sections[0] = BiomeSection {
        bits_per_block: 1,
        palette: vec![1, 193],
        indices: {
            let mut indices = vec![0u16; SUBCHUNK_VOLUME];
            indices[yzx_index(15, 15, 15)] = 1;
            indices
        },
    };
    sections[23] = BiomeSection::uniform(42);
    column.data3d = Some(Data3D {
        heightmap,
        sections,
    });
    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(1, 0, 2)] = 1;
    column
        .set_subchunk(
            MIN_SUBCHUNK_Y,
            SubChunk {
                version: 9,
                subchunk_y: Some(MIN_SUBCHUNK_Y),
                layers: vec![PalettedStorage {
                    is_runtime: false,
                    bits_per_block: 1,
                    palette: vec![
                        PaletteEntry::Persistent(block("minecraft:air")),
                        PaletteEntry::Persistent(block("minecraft:bedrock")),
                    ],
                    indices,
                }],
            },
        )
        .expect("section -4");
    column
        .set_subchunk(
            MAX_SUBCHUNK_Y,
            SubChunk {
                version: 8,
                subchunk_y: None,
                layers: vec![PalettedStorage {
                    is_runtime: false,
                    bits_per_block: 0,
                    palette: vec![PaletteEntry::Persistent(block("minecraft:stone"))],
                    indices: vec![0; SUBCHUNK_VOLUME],
                }],
            },
        )
        .expect("section 19");
    column.finalization = ChunkFinalization::NeedsPopulation;
    let mut sign = BTreeMap::new();
    sign.insert("id".into(), Tag::String("minecraft:oak_sign".into()));
    sign.insert("x".into(), Tag::Int(3));
    sign.insert("y".into(), Tag::Int(-63));
    sign.insert("z".into(), Tag::Int(5));
    column.block_entities = vec![sign];
    column
}

#[test]
fn data3d_and_signed_y_chunk_column_roundtrip_through_record_store() {
    let pos = ChunkPos::new(-7, 11);
    let dim = DimensionId::Overworld;
    let column = sample_column(pos, dim);
    let mut store = MapStore::default();
    store_chunk(&mut store, &column).expect("store column");

    // Signed section Y `-4` is encoded as `0xFC`, never as slot index `0`.
    let minus_four = encode_chunk_key(bol_world::LevelDbKey {
        chunk: pos,
        dimension: dim,
        tag: bol_world::ChunkKeyTag::SubChunkPrefix as u8,
        subchunk_y: Some(-4),
    });
    assert_eq!(minus_four.len(), 10);
    assert_eq!(minus_four[9], 0xFC);
    assert!(store.0.contains_key(&minus_four));

    let loaded = load_chunk(&mut store, pos, dim)
        .expect("load column")
        .expect("column present");
    assert_eq!(loaded, column);
    assert_eq!(loaded.biome(15, -49, 15), Some(193));
    assert_eq!(loaded.biome(0, 319, 0), Some(42));
    assert!(matches!(
        loaded.block(1, -64, 2),
        Some(PaletteEntry::Persistent(map)) if map.get("name") == Some(&Tag::String("minecraft:bedrock".into()))
    ));
    assert_eq!(loaded.heightmap().unwrap()[0], -64);

    // Rejections stay typed.
    assert_eq!(
        ChunkColumn::new(42, pos, dim),
        Err(ChunkError::UnsupportedChunkVersion(42))
    );
    assert_eq!(
        Data3D::decode(&[0u8; 511]),
        Err(Data3DError::TruncatedHeightmap)
    );
    let mut bad_column = column.clone();
    bad_column.data3d.as_mut().unwrap().sections.pop();
    let before = store.0.clone();
    assert!(matches!(
        store_chunk(&mut store, &bad_column),
        Err(ChunkError::Data3D(Data3DError::WrongSectionCount {
            expected: 24,
            actual: 23
        }))
    ));
    assert_eq!(store.0, before, "failed store must not write records");
    let mut invalid = column.clone();
    invalid.subchunks.clear();
    invalid.block_entities.push(BTreeMap::from([(
        "mixed".into(),
        Tag::List(vec![Tag::Long(2), Tag::Byte(1)]),
    )]));
    assert!(matches!(
        store_chunk(&mut store, &invalid),
        Err(ChunkError::Nbt(bol_nbt::NbtError::MixedList { .. }))
    ));
    assert_eq!(
        store.0, before,
        "a malformed second record must preserve all keys and values"
    );

    assert!(delete_chunk(&mut store, pos, dim).expect("delete column"));
    assert!(store.0.is_empty());
    assert_eq!(load_chunk(&mut store, pos, dim).unwrap(), None);
}

#[cfg(feature = "leveldb-storage")]
#[test]
fn world_directory_persists_and_deletes_chunk_column_across_reopen() {
    use bol_world::level_dat::WorldCreationOptions;
    use bol_world::storage::WorldDirectory;
    use bol_world::{ActorRecord, encode_actor_storage_key};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bol-world-chunk-records-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    let parent = temp_dir("reopen");
    let root = parent.join("ChunkWorld");
    let mut world = WorldDirectory::create(
        &root,
        &WorldCreationOptions::new("Chunk World", 17).with_last_played(0),
    )
    .expect("create world");

    let pos = ChunkPos::new(12, -34);
    let dim = DimensionId::Overworld;
    let column = sample_column(pos, dim);

    // Store the chunk column and a modern actor in the same world/database.
    let mut cow = ActorRecord::new();
    cow.insert("Identifier", Tag::String("minecraft:cow".into()));
    let cow_key = cow.stamp_new_actor(77).unwrap();
    {
        let store = world.store_mut();
        store_chunk(store, &column).expect("store column");
        store.add_actor(pos, dim, cow_key, &cow).expect("add actor");
    }
    world.close(true).expect("close world");

    let mut reopened = WorldDirectory::open(&root, false).expect("reopen world");
    let loaded = load_chunk(reopened.store_mut(), pos, dim)
        .expect("load column")
        .expect("column persisted");
    assert_eq!(loaded, column);
    let actors = reopened
        .store_mut()
        .load_chunk_actors(pos, dim)
        .expect("load actors");
    assert_eq!(actors.present, vec![(cow_key, cow.clone())]);
    assert!(actors.missing.is_empty());

    // Deleting the chunk column leaves global actor storage intact.
    assert!(delete_chunk(reopened.store_mut(), pos, dim).expect("delete column"));
    let actors_after = reopened
        .store_mut()
        .load_chunk_actors(pos, dim)
        .expect("load actors after chunk delete");
    assert_eq!(actors_after.present, vec![(cow_key, cow)]);
    reopened.close(true).expect("close deleted world");

    let mut final_open = WorldDirectory::open(&root, false).expect("final reopen");
    assert_eq!(load_chunk(final_open.store_mut(), pos, dim).unwrap(), None);
    assert!(
        final_open
            .store_mut()
            .get(&encode_actor_storage_key(cow_key))
            .unwrap()
            .is_some()
    );
    final_open.close(true).expect("close final world");

    let _ = fs::remove_dir_all(&parent);
}
