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

use crate::level_dat::{LEVEL_DAT_FILE_NAME, LevelDat, LevelDatFileError};
use leveldb::engine::{Engine, Input, OpId, Output, Request, Response, Time};
use leveldb::{Error, ErrorKind, Options, ReadOptions, WriteOptions};
use leveldb_files::{Files, Handles, MemFiles, StdFiles};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Subdirectory name for the Bedrock LevelDB database inside a world directory.
pub const WORLD_DB_DIR_NAME: &str = "db";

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

/// Errors from opening or operating on a [`WorldDirectory`].
#[derive(Debug)]
pub enum WorldDirectoryError {
    /// LevelDB storage failure.
    Storage(StorageError),
    /// `level.dat` file or codec failure.
    LevelDat(LevelDatFileError),
    /// Filesystem failure while creating the world directory layout.
    Io(std::io::Error),
}

impl std::fmt::Display for WorldDirectoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(e) => write!(f, "world storage error: {e}"),
            Self::LevelDat(e) => write!(f, "world metadata error: {e}"),
            Self::Io(e) => write!(f, "world directory I/O error: {e}"),
        }
    }
}

impl std::error::Error for WorldDirectoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(e) => Some(e),
            Self::LevelDat(e) => Some(e),
            Self::Io(e) => Some(e),
        }
    }
}

impl From<StorageError> for WorldDirectoryError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl From<LevelDatFileError> for WorldDirectoryError {
    fn from(value: LevelDatFileError) -> Self {
        Self::LevelDat(value)
    }
}

impl From<std::io::Error> for WorldDirectoryError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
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

/// On-disk Bedrock world directory combining `level.dat` metadata with the
/// `db/` LevelDB [`WorldStore`] (`IMPL-028`).
///
/// `WorldDirectory::open(root, true)` creates `root/db` and opens a fresh
/// database; callers then write metadata with [`WorldDirectory::write_level_dat`].
/// Reopening an existing world uses `WorldDirectory::open(root, false)` and
/// validates both components through [`is_valid_world_dir`] / metadata I/O.
pub struct WorldDirectory {
    root: PathBuf,
    store: WorldStore<StdFiles>,
}

impl WorldDirectory {
    /// Opens or creates a world directory rooted at `root` (`db/` holds LevelDB).
    ///
    /// When `create_if_missing` is true, missing `root/db` directories are
    /// created; otherwise the existing database must already be present.
    /// This never implicitly creates `level.dat`; use [`Self::write_level_dat`].
    pub fn open(
        root: impl AsRef<Path>,
        create_if_missing: bool,
    ) -> Result<Self, WorldDirectoryError> {
        let root = root.as_ref().to_path_buf();
        let db_dir = root.join(WORLD_DB_DIR_NAME);
        if create_if_missing {
            std::fs::create_dir_all(&db_dir)?;
        }
        let store = WorldStore::open_on_disk(&db_dir, create_if_missing)?;
        Ok(Self { root, store })
    }

    /// Returns the world root directory path.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the canonical `root/level.dat` path.
    #[must_use]
    pub fn level_dat_path(&self) -> PathBuf {
        self.root.join(LEVEL_DAT_FILE_NAME)
    }

    /// Returns the canonical `root/db` LevelDB directory path.
    #[must_use]
    pub fn db_dir(&self) -> PathBuf {
        self.root.join(WORLD_DB_DIR_NAME)
    }

    /// Reads and decodes `root/level.dat` through the bounded file codec.
    pub fn read_level_dat(&self) -> Result<LevelDat, WorldDirectoryError> {
        Ok(LevelDat::read_from_file(self.level_dat_path())?)
    }

    /// Encodes and atomically writes `root/level.dat`.
    pub fn write_level_dat(&self, dat: &LevelDat) -> Result<(), WorldDirectoryError> {
        Ok(dat.write_to_file(self.level_dat_path())?)
    }

    /// Mutably borrows the underlying LevelDB store.
    pub fn store_mut(&mut self) -> &mut WorldStore<StdFiles> {
        &mut self.store
    }

    /// Closes the world database, optionally flushing the memtable first.
    pub fn close(self, flush: bool) -> Result<(), WorldDirectoryError> {
        self.store.close(flush)?;
        Ok(())
    }
}

/// Returns whether `root` has both a `level.dat` file and a `db/` directory
/// (mirrors pinned PMMP `LevelDB::isValid`).
#[must_use]
pub fn is_valid_world_dir(root: impl AsRef<Path>) -> bool {
    let root = root.as_ref();
    root.join(LEVEL_DAT_FILE_NAME).is_file() && root.join(WORLD_DB_DIR_NAME).is_dir()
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

    fn temp_world_root(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("bol-world-dir-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sample_level_dat(level_name: &str) -> crate::level_dat::LevelDat {
        use crate::level_dat::LEVEL_DAT_VERSION_MODERN;
        use bol_nbt::Tag;
        use std::collections::BTreeMap;

        let mut data = BTreeMap::new();
        data.insert("LevelName".to_owned(), Tag::String(level_name.to_owned()));
        data.insert("StorageVersion".to_owned(), Tag::Int(10));
        data.insert("NetworkVersion".to_owned(), Tag::Int(766));
        data.insert("RandomSeed".to_owned(), Tag::Long(987_654_321));
        data.insert("SpawnX".to_owned(), Tag::Int(0));
        data.insert("SpawnY".to_owned(), Tag::Int(64));
        data.insert("SpawnZ".to_owned(), Tag::Int(0));
        crate::level_dat::LevelDat {
            format_version: LEVEL_DAT_VERSION_MODERN,
            data,
        }
    }

    #[test]
    fn world_directory_roundtrips_level_dat_and_records_on_disk() {
        use crate::keys::{ChunkKeyTag, LevelDbKey, encode_actor_key, encode_chunk_key};
        use bol_core::{ActorUniqueId, ChunkPos, DimensionId};
        use bol_nbt::Tag;

        let root = temp_world_root("roundtrip");
        assert!(!root.exists());

        let mut world = WorldDirectory::open(&root, true).expect("create world directory and db");
        assert_eq!(world.root(), root.as_path());
        assert_eq!(world.db_dir(), root.join(WORLD_DB_DIR_NAME));
        assert!(world.db_dir().is_dir());
        assert!(!world.level_dat_path().exists());
        assert!(
            !is_valid_world_dir(&root),
            "world without level.dat must not validate"
        );
        match world.read_level_dat() {
            Err(WorldDirectoryError::LevelDat(LevelDatFileError::Io(err))) => {
                assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("missing level.dat must fail with I/O NotFound, got {other:?}"),
        }

        let dat = sample_level_dat("BOL Directory World");
        world.write_level_dat(&dat).expect("write level.dat");
        assert!(is_valid_world_dir(&root));
        assert_eq!(world.read_level_dat().expect("read level.dat"), dat);

        let chunk_key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(-4, 9),
            dimension: DimensionId::Overworld,
            tag: ChunkKeyTag::FinalizedState as u8,
            subchunk_y: None,
        });
        let chunk_value = vec![1, 0, 0, 0];
        let actor_key = encode_actor_key(ActorUniqueId(77));
        world
            .store_mut()
            .put(&chunk_key, &chunk_value)
            .expect("put chunk record");
        world
            .store_mut()
            .put(&actor_key, b"actor-nbt")
            .expect("put actor record");
        world.close(true).expect("close world");

        assert!(root.join(crate::level_dat::LEVEL_DAT_FILE_NAME).is_file());
        assert!(root.join(WORLD_DB_DIR_NAME).is_dir());

        // Process-like reopen: metadata and LevelDB records persist together.
        let mut reopened = WorldDirectory::open(&root, false).expect("reopen world");
        assert_eq!(reopened.read_level_dat().expect("reread metadata"), dat);
        assert_eq!(
            reopened.store_mut().get(&chunk_key).expect("get chunk"),
            Some(chunk_value.clone())
        );
        assert_eq!(
            reopened.store_mut().get(&actor_key).expect("get actor"),
            Some(b"actor-nbt".to_vec())
        );

        // Metadata rewrite plus another record, then another reopen.
        let mut renamed = dat.clone();
        renamed
            .data
            .insert("LevelName".to_owned(), Tag::String("Renamed World".into()));
        reopened
            .write_level_dat(&renamed)
            .expect("rewrite metadata");
        let second_key = encode_chunk_key(LevelDbKey {
            chunk: ChunkPos::new(12, -34),
            dimension: DimensionId::Nether,
            tag: ChunkKeyTag::Data3D as u8,
            subchunk_y: None,
        });
        reopened
            .store_mut()
            .put(&second_key, b"data3d")
            .expect("put second chunk record");
        reopened.close(true).expect("close rewritten world");

        let mut final_open = WorldDirectory::open(&root, false).expect("final reopen");
        let metadata = final_open.read_level_dat().expect("read renamed metadata");
        assert_eq!(metadata.level_name(), Some("Renamed World"));
        assert_eq!(
            final_open.store_mut().get(&chunk_key).expect("get chunk"),
            Some(chunk_value)
        );
        assert_eq!(
            final_open.store_mut().get(&second_key).expect("get second"),
            Some(b"data3d".to_vec())
        );
        final_open.close(true).expect("close final open");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn world_directory_open_without_create_rejects_missing_world() {
        let root = temp_world_root("missing");
        assert!(!is_valid_world_dir(&root));
        match WorldDirectory::open(&root, false) {
            Err(WorldDirectoryError::Storage(_)) => {}
            Err(other) => panic!("missing world without create must fail in storage, got {other}"),
            Ok(_) => panic!("missing world without create must not open"),
        }

        std::fs::create_dir_all(&root).expect("create empty root");
        assert!(!is_valid_world_dir(&root));
        std::fs::create_dir_all(root.join(WORLD_DB_DIR_NAME)).expect("create empty db dir");
        assert!(
            !is_valid_world_dir(&root),
            "db without level.dat is invalid"
        );
        std::fs::write(root.join(crate::level_dat::LEVEL_DAT_FILE_NAME), b"x")
            .expect("create level.dat placeholder");
        assert!(
            is_valid_world_dir(&root),
            "level.dat file + db dir matches PMMP isValid layout"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
