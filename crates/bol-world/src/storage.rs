//! LevelDB persistence adapter (IMPL-005): drives the sans-I/O `leveldb::engine::Engine`
//! by hand against a `leveldb_files::Files` backend (`StdFiles` on disk, `MemFiles` for
//! hermetic tests).
//!
//! The driver loop mirrors `bedrock-crustaceans/leveldb`'s own
//! `examples/sans-io-engine/src/main.rs` (studied directly from its source on the `main`
//! branch, 2026-12-29): one synchronous loop feeding `Engine::handle`/`poll` to completion
//! for each request, with a `Handles` table executing the file I/O the engine asks for.
//! This keeps `bol-world` consistent with ADR-0002's no-async-runtime-coupling principle
//! (no `tokio`, unlike the crate's `leveldb-tokio` host).

use leveldb::engine::{Engine, Input, OpId, Output, Request, Response, Time};
use leveldb::{Error, ErrorKind, Options, ReadOptions, WriteOptions};
use leveldb_files::{Files, Handles, MemFiles, StdFiles};
use std::path::Path;
use std::time::Instant;

/// Errors from the LevelDB storage adapter.
#[derive(Debug)]
pub enum StorageError {
    /// The underlying LevelDB engine or file I/O failed.
    LevelDb(Error),
    /// The engine answered with a response shape that does not match the request issued.
    UnexpectedResponse,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LevelDb(e) => write!(f, "leveldb error: {e}"),
            Self::UnexpectedResponse => write!(f, "unexpected leveldb response for request"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<Error> for StorageError {
    fn from(e: Error) -> Self {
        Self::LevelDb(e)
    }
}

/// A synchronous LevelDB key/value store, generic over the [`Files`] backend.
///
/// Use [`WorldStore::open_on_disk`] for real persistence (`StdFiles`) or
/// [`WorldStore::open_in_memory`] for hermetic tests (`MemFiles`).
pub struct WorldStore<F: Files> {
    engine: Engine,
    files: F,
    handles: Handles<F::Handle, F::Lock>,
    started: Instant,
    next_op: u64,
}

impl<F: Files> WorldStore<F> {
    /// Opens (or creates, per `options`) a database backed by `files`.
    pub fn open(files: F, options: Options) -> Result<Self, StorageError> {
        let started = Instant::now();
        let engine = Engine::open(options, Time::ZERO)?;
        let mut store = Self {
            engine,
            files,
            handles: Handles::new(),
            started,
            next_op: 0,
        };
        store.drive_open()?;
        Ok(store)
    }

    fn now(&self) -> Time {
        Time::from_duration(self.started.elapsed())
    }

    /// Drives the engine through its open sequence (locking, listing, reading
    /// `CURRENT`/`MANIFEST`, replaying the log) until it signals readiness via
    /// `Output::Ready`, surfacing a failed open (e.g. a missing database without
    /// `create_if_missing`) as a real error instead of deferring it to the first
    /// request, where it would otherwise be silently dropped.
    fn drive_open(&mut self) -> Result<(), StorageError> {
        loop {
            let Some(output) = self.engine.poll() else {
                self.wait_for_deadline()?;
                continue;
            };
            let now = self.now();
            match output {
                Output::Io(id, request, _class) => {
                    let result = self.handles.execute(&self.files, request);
                    self.engine.handle(now, Input::Completed(id, result));
                }
                Output::Work(id, job) => self.engine.handle(now, Input::Work(id, job.run())),
                Output::Continue => self.engine.handle(now, Input::Continue),
                Output::Ready(result) => return Ok(result?),
                Output::Done(..) | Output::Abandon(_) => {}
            }
        }
    }

    /// Issues `request` and drives the engine until it answers.
    fn call(&mut self, request: Request) -> Result<Response, StorageError> {
        self.next_op += 1;
        let op = OpId(self.next_op);
        self.engine.handle(self.now(), Input::Request(op, request));
        self.run_until_done(op)
    }

    fn run_until_done(&mut self, wanted: OpId) -> Result<Response, StorageError> {
        loop {
            let Some(output) = self.engine.poll() else {
                self.wait_for_deadline()?;
                continue;
            };
            let now = self.now();
            match output {
                Output::Io(id, request, _class) => {
                    let result = self.handles.execute(&self.files, request);
                    self.engine.handle(now, Input::Completed(id, result));
                }
                Output::Work(id, job) => self.engine.handle(now, Input::Work(id, job.run())),
                Output::Continue => self.engine.handle(now, Input::Continue),
                Output::Done(op, result) if op == wanted => return Ok(result?),
                Output::Done(..) | Output::Abandon(_) | Output::Ready(_) => {}
            }
        }
    }

    fn wait_for_deadline(&mut self) -> Result<(), StorageError> {
        let Some(deadline) = self.engine.deadline() else {
            return Err(StorageError::LevelDb(Error::new(
                ErrorKind::Internal,
                "the engine went quiet without answering",
            )));
        };
        std::thread::sleep(deadline.saturating_since(self.now()));
        self.engine.handle(self.now(), Input::Tick);
        Ok(())
    }

    /// Reads the value stored at `key`, or `None` if it is absent.
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, StorageError> {
        match self.call(Request::get(key, None, ReadOptions::default()))? {
            Response::Value(value) => Ok(value),
            _ => Err(StorageError::UnexpectedResponse),
        }
    }

    /// Writes `value` at `key`, replacing any existing value.
    pub fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        self.call(Request::put(key, value, WriteOptions::default()))?;
        Ok(())
    }

    /// Removes `key`, if present.
    pub fn delete(&mut self, key: &[u8]) -> Result<(), StorageError> {
        self.call(Request::delete(key, WriteOptions::default()))?;
        Ok(())
    }

    /// Flushes the active memtable to a table file.
    pub fn flush(&mut self) -> Result<(), StorageError> {
        self.call(Request::Flush)?;
        Ok(())
    }

    /// Closes the database, optionally flushing the memtable first.
    pub fn close(mut self, flush: bool) -> Result<(), StorageError> {
        self.call(Request::Close { flush })?;
        Ok(())
    }
}

impl WorldStore<StdFiles> {
    /// Opens a world's LevelDB database on disk at `dir`.
    pub fn open_on_disk(
        dir: impl AsRef<Path>,
        create_if_missing: bool,
    ) -> Result<Self, StorageError> {
        let options = Options::default().create_if_missing(create_if_missing);
        Self::open(StdFiles::new(dir.as_ref().to_path_buf()), options)
    }
}

/// Bridges [`WorldStore`] into the raw record access chunk assembly needs
/// (`IMPL-027`), so [`crate::chunk::load_chunk`]/[`crate::chunk::store_chunk`]/
/// [`crate::chunk::delete_chunk`] work directly against a real LevelDB world.
impl<F: Files> crate::chunk::ChunkRecordStore for WorldStore<F> {
    fn get_record(
        &mut self,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, crate::chunk::ChunkRecordError> {
        self.get(key)
            .map_err(|error| crate::chunk::ChunkRecordError::new(error.to_string()))
    }

    fn put_record(
        &mut self,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), crate::chunk::ChunkRecordError> {
        self.put(key, value)
            .map_err(|error| crate::chunk::ChunkRecordError::new(error.to_string()))
    }

    fn delete_record(&mut self, key: &[u8]) -> Result<(), crate::chunk::ChunkRecordError> {
        self.delete(key)
            .map_err(|error| crate::chunk::ChunkRecordError::new(error.to_string()))
    }
}

impl WorldStore<MemFiles> {
    /// Opens a fresh in-memory database (tests only).
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let options = Options::default().create_if_missing(true);
        Self::open(MemFiles::new(), options)
    }

    /// Re-opens an existing in-memory file set, without creating a new database.
    ///
    /// Used to test close/reopen recovery: keep the same [`MemFiles`] across two
    /// [`WorldStore`] lifetimes and the data written before `close` must still be there.
    pub fn reopen_in_memory(files: MemFiles) -> Result<Self, StorageError> {
        Self::open(files, Options::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{
        ChunkKeyTag, LevelDbKey, encode_actor_key, encode_chunk_key, encode_digp_key,
    };
    use bol_core::{ActorUniqueId, ChunkPos, DimensionId};

    #[test]
    fn put_get_delete_roundtrip() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        assert_eq!(store.get(b"greeting").unwrap(), None);

        store.put(b"greeting", b"hello").unwrap();
        store.put(b"farewell", b"bye").unwrap();
        assert_eq!(store.get(b"greeting").unwrap(), Some(b"hello".to_vec()));
        assert_eq!(store.get(b"farewell").unwrap(), Some(b"bye".to_vec()));

        store.delete(b"farewell").unwrap();
        assert_eq!(store.get(b"farewell").unwrap(), None);
        // Deleting an absent key is a no-op, not an error.
        store.delete(b"farewell").unwrap();

        store.close(true).unwrap();
    }

    #[test]
    fn missing_key_returns_none_not_error() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        assert_eq!(store.get(b"does-not-exist").unwrap(), None);
        store.close(false).unwrap();
    }

    #[test]
    fn persists_across_close_and_reopen() {
        let store = WorldStore::open_in_memory().expect("open in-memory store");
        let files = reopen_after_write(store);

        let mut reopened = WorldStore::reopen_in_memory(files).expect("reopen in-memory store");
        assert_eq!(
            reopened.get(b"~local_player").unwrap(),
            Some(b"NBT data goes here".to_vec())
        );
        assert_eq!(reopened.get(b"never-written").unwrap(), None);
        reopened.close(true).unwrap();
    }

    /// Writes a key, flushes, closes, and returns the underlying [`MemFiles`] so the next
    /// store can reopen the same data (this is what a real process restart does on disk).
    fn reopen_after_write(mut store: WorldStore<MemFiles>) -> MemFiles {
        store.put(b"~local_player", b"NBT data goes here").unwrap();
        store.flush().unwrap();
        let files = store.files.clone();
        store.close(true).unwrap();
        files
    }

    #[test]
    fn integrates_with_chunk_actor_and_digp_key_codecs() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");

        let chunk_key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(3, -7),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::Data3D as u8,
            subchunk_y: None,
        });
        let digp_key = encode_digp_key(ChunkPos::new(3, -7), DimensionId::Overworld);
        let actor_key = encode_actor_key(ActorUniqueId(42));

        store
            .put(&chunk_key, b"fake-3d-biome-and-heightmap-blob")
            .unwrap();
        store.put(&digp_key, b"fake-actor-digest").unwrap();
        store.put(&actor_key, b"fake-actor-nbt").unwrap();

        assert_eq!(
            store.get(&chunk_key).unwrap(),
            Some(b"fake-3d-biome-and-heightmap-blob".to_vec())
        );
        assert_eq!(
            store.get(&digp_key).unwrap(),
            Some(b"fake-actor-digest".to_vec())
        );
        assert_eq!(
            store.get(&actor_key).unwrap(),
            Some(b"fake-actor-nbt".to_vec())
        );

        // A chunk key for a different column must not collide.
        let other_chunk_key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(3, -8),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::Data3D as u8,
            subchunk_y: None,
        });
        assert_eq!(store.get(&other_chunk_key).unwrap(), None);

        store.close(true).unwrap();
    }

    #[test]
    fn open_on_disk_without_create_if_missing_fails_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "bol-world-storage-test-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let result = WorldStore::open_on_disk(&dir, false);
        assert!(
            result.is_err(),
            "opening a missing database without create_if_missing must fail, not silently create one"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_on_disk_persists_across_process_like_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "bol-world-storage-test-disk-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let mut store = WorldStore::open_on_disk(&dir, true).expect("create on-disk store");
        store.put(b"level_name", b"My BOL World").unwrap();
        store.flush().unwrap();
        store.close(true).unwrap();

        let mut reopened = WorldStore::open_on_disk(&dir, false).expect("reopen on-disk store");
        assert_eq!(
            reopened.get(b"level_name").unwrap(),
            Some(b"My BOL World".to_vec())
        );
        reopened.close(true).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end `IMPL-027` persistence: a full typed chunk column (version
    /// `41`, `Data3D` with 24 biome sections, signed-Y subchunks at `-4` and
    /// `19`) is stored, flushed, closed, reopened from disk, reloaded
    /// byte-faithfully, then deleted and verified gone after another reopen.
    #[test]
    fn full_chunk_column_roundtrips_and_deletes_on_disk() {
        use crate::chunk::{
            self, CHUNK_VERSION_1_21_40, ChunkColumn, MAX_SUBCHUNK_Y, MIN_SUBCHUNK_Y,
        };
        use crate::data3d::{BIOME_SECTION_COUNT, BiomeSection, Data3D};
        use crate::subchunk::{PaletteEntry, PalettedStorage, SubChunk};
        use bol_core::{ChunkPos, DimensionId};
        use bol_nbt::Tag;

        fn persistent_subchunk(version: u8, section_y: i8, name: &str) -> SubChunk {
            let mut entry = std::collections::BTreeMap::new();
            entry.insert("name".into(), Tag::String(name.into()));
            entry.insert("version".into(), Tag::Int(18_103_703));
            SubChunk {
                version,
                subchunk_y: (version == 9).then_some(section_y),
                layers: vec![PalettedStorage {
                    is_runtime: false,
                    bits_per_block: 0,
                    palette: vec![PaletteEntry::Persistent(entry)],
                    indices: vec![0; crate::subchunk::SUBCHUNK_VOLUME],
                }],
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bol-world-chunk-column-disk-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let mut column = ChunkColumn::new(
            CHUNK_VERSION_1_21_40,
            ChunkPos::new(12, -34),
            DimensionId::Overworld,
        )
        .expect("version 41");
        let mut data3d = Data3D {
            heightmap: [0i16; 256],
            biome_sections: vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
        };
        data3d.heightmap[0] = -64;
        data3d.biome_sections[23] = BiomeSection::uniform(193);
        column.data3d = Some(data3d);
        // Version 9 payload with explicit signed Y `-4` under key `-4`.
        column
            .set_subchunk(
                MIN_SUBCHUNK_Y,
                persistent_subchunk(9, MIN_SUBCHUNK_Y, "minecraft:stone"),
            )
            .expect("signed section -4");
        // Version 8 payload has no embedded Y; key is signed `19`.
        column
            .set_subchunk(
                MAX_SUBCHUNK_Y,
                persistent_subchunk(8, MAX_SUBCHUNK_Y, "minecraft:air"),
            )
            .expect("signed section 19");

        let negative_key = encode_chunk_key(LevelDbKey {
            chunk: column.pos,
            dimension: column.dimension,
            tag: ChunkKeyTag::SubChunkPrefix as u8,
            subchunk_y: Some(MIN_SUBCHUNK_Y),
        });
        let bogus_slot_key = encode_chunk_key(LevelDbKey {
            chunk: column.pos,
            dimension: column.dimension,
            tag: ChunkKeyTag::SubChunkPrefix as u8,
            subchunk_y: Some(0),
        });
        assert_eq!(negative_key[9], 0xFC, "-4 must encode as signed 0xFC");

        {
            let mut store = WorldStore::open_on_disk(&dir, true).expect("create on-disk store");
            chunk::store_chunk(&mut store, &column).expect("store column");
            assert!(
                store.get(&negative_key).unwrap().is_some(),
                "negative signed-Y key must be present on disk"
            );
            assert!(
                store.get(&bogus_slot_key).unwrap().is_none(),
                "slot-indexed key 0 must not be written for section -4"
            );
            store.flush().unwrap();
            store.close(true).unwrap();
        }

        {
            let mut reopened = WorldStore::open_on_disk(&dir, false).expect("reopen on-disk store");
            let loaded = chunk::load_chunk(&mut reopened, column.pos, column.dimension)
                .expect("load column")
                .expect("column must exist after store");
            assert_eq!(loaded, column);
            let crate::subchunk::PaletteEntry::Persistent(map) =
                loaded.block(0, -64, 0).expect("stone at bottom section")
            else {
                panic!("expected persistent stone palette entry");
            };
            assert_eq!(
                map.get("name"),
                Some(&Tag::String("minecraft:stone".into()))
            );
            assert!(loaded.block(0, 304, 0).is_some(), "section 19 present");
            assert_eq!(loaded.biome(0, 319, 0), Some(193));

            assert!(
                chunk::delete_chunk(&mut reopened, column.pos, column.dimension).expect("delete")
            );
            assert!(
                chunk::load_chunk(&mut reopened, column.pos, column.dimension)
                    .expect("load deleted")
                    .is_none()
            );
            reopened.flush().unwrap();
            reopened.close(true).unwrap();
        }

        {
            let mut reopened = WorldStore::open_on_disk(&dir, false).expect("reopen after delete");
            assert!(
                chunk::load_chunk(&mut reopened, column.pos, column.dimension)
                    .expect("load after delete")
                    .is_none()
            );
            assert_eq!(
                reopened.get(&negative_key).unwrap(),
                None,
                "delete_chunk must delete signed-Y subchunk records"
            );
            assert!(
                !chunk::delete_chunk(&mut reopened, column.pos, column.dimension)
                    .expect("second delete")
            );
            reopened.close(true).unwrap();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
