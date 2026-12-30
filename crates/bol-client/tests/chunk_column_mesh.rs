//! End-to-end chunk column -> mesher smoke test (`IMPL-027`): stores a
//! column with a signed-Y (`-4`) subchunk, loads it back through the raw
//! record interface, and meshes the decoded `PalettedStorage` into opaque
//! quads without touching storage internals.

use bol_core::{ChunkPos, DimensionId};
use bol_mesh::{BlockRenderInfo, BlockRenderLayer, SubChunkNeighbors, mesh_subchunk};
use bol_world::subchunk::{PaletteEntry, PalettedStorage, SubChunk};
use bol_world::{
    CHUNK_VERSION_1_21_40, ChunkColumn, ChunkKeyTag, ChunkRecordError, ChunkRecordStore,
    LevelDbKey, SUBCHUNK_VOLUME, SubChunkError, encode_chunk_key, load_chunk, store_chunk,
    yzx_index,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct MemRecords(BTreeMap<Vec<u8>, Vec<u8>>);

impl ChunkRecordStore for MemRecords {
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
        Ok(self.0.get(key).cloned())
    }

    fn put_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), ChunkRecordError> {
        self.0.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_record(&mut self, key: &[u8]) -> Result<(), ChunkRecordError> {
        self.0.remove(key);
        Ok(())
    }
}

fn runtime_id(entry: &PaletteEntry) -> Option<i32> {
    match entry {
        PaletteEntry::Runtime(id) => Some(*id),
        PaletteEntry::Persistent(_) => None,
    }
}

#[test]
fn loaded_signed_y_subchunk_meshes_into_opaque_quads() {
    // One isolated opaque block (runtime palette id 42) at local (5, 6, 7)
    // inside signed section Y -4.
    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(5, 6, 7)] = 1;
    let subchunk = SubChunk {
        version: 9,
        subchunk_y: Some(-4),
        layers: vec![PalettedStorage {
            is_runtime: true,
            bits_per_block: 1,
            palette: vec![PaletteEntry::Runtime(0), PaletteEntry::Runtime(42)],
            indices,
        }],
    };

    let mut column = ChunkColumn::new(
        CHUNK_VERSION_1_21_40,
        ChunkPos::new(-3, 7),
        DimensionId::Overworld,
    )
    .expect("version 41");
    column
        .set_subchunk(-4, subchunk)
        .expect("signed section -4");

    let mut store = MemRecords::default();
    store_chunk(&mut store, &column).expect("store column");
    let key = encode_chunk_key(LevelDbKey {
        chunk: column.pos,
        dimension: column.dimension,
        tag: ChunkKeyTag::SubChunkPrefix as u8,
        subchunk_y: Some(-4),
    });
    assert_eq!(key[9], 0xFC, "subchunk record uses signed Y -4");
    assert!(store.0.contains_key(&key));

    let loaded = load_chunk(&mut store, column.pos, column.dimension)
        .expect("load column")
        .expect("column present");
    let loaded_subchunk = loaded.subchunk(-4).expect("section -4 loaded");
    assert_eq!(loaded_subchunk.subchunk_y, Some(-4));
    let storage = &loaded_subchunk.layers[0];
    assert_eq!(
        runtime_id(storage.get(5, 6, 7).expect("block present")),
        Some(42)
    );
    assert_eq!(
        runtime_id(storage.get(0, 0, 0).expect("air present")),
        Some(0)
    );

    let mesh = mesh_subchunk(storage, SubChunkNeighbors::default(), |entry| {
        if runtime_id(entry) == Some(42) {
            BlockRenderInfo::uniform(BlockRenderLayer::Opaque, 1, [255, 255, 255], false, 0)
        } else {
            BlockRenderInfo::AIR
        }
    });

    // One isolated opaque cube emits 6 quads = 24 vertices, 36 indices.
    assert_eq!(mesh.opaque.vertices.len(), 24);
    assert_eq!(mesh.opaque.indices.len(), 36);
    assert_eq!(mesh.quad_count(), 6);
    assert!(mesh.cutout.vertices.is_empty());
    assert!(mesh.translucent.vertices.is_empty());

    // Corrupt subchunk records still surface as typed errors.
    assert!(matches!(
        SubChunk::decode(&[7, 1, 0]),
        Err(SubChunkError::UnsupportedVersion(7))
    ));
}
