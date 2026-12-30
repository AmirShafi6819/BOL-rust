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

use crate::level_dat::{
    LEVEL_DAT_FILE_NAME, LevelDat, LevelDatError, LevelDatFileError, WorldCreationOptions,
};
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

/// Errors from opening, creating, saving, or deleting a [`WorldDirectory`].
#[derive(Debug)]
pub enum WorldDirectoryError {
    /// LevelDB storage failure.
    Storage(StorageError),
    /// `level.dat` file or codec failure.
    LevelDat(LevelDatFileError),
    /// Inline `level.dat` world metadata failed validation.
    Metadata(LevelDatError),
    /// Target directory is non-empty, a file/symlink, or already contains a world.
    AlreadyExists(PathBuf),
    /// Target directory does not have the required `level.dat` + `db/` layout.
    NotAWorld(PathBuf),
    /// Filesystem failure while creating, saving, or deleting the world layout.
    Io(std::io::Error),
}

impl std::fmt::Display for WorldDirectoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(e) => write!(f, "world storage error: {e}"),
            Self::LevelDat(e) => write!(f, "world metadata error: {e}"),
            Self::Metadata(e) => write!(f, "world metadata validation error: {e}"),
            Self::AlreadyExists(path) => {
                write!(
                    f,
                    "world target already exists or is not empty: {}",
                    path.display()
                )
            }
            Self::NotAWorld(path) => {
                write!(f, "directory is not a Bedrock world: {}", path.display())
            }
            Self::Io(e) => write!(f, "world directory I/O error: {e}"),
        }
    }
}

impl std::error::Error for WorldDirectoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(e) => Some(e),
            Self::LevelDat(e) => Some(e),
            Self::Metadata(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::AlreadyExists(_) | Self::NotAWorld(_) => None,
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

impl From<LevelDatError> for WorldDirectoryError {
    fn from(value: LevelDatError) -> Self {
        Self::Metadata(value)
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

    /// Creates a fresh Bedrock world directory: `db/` (LevelDB) plus generated
    /// `level.dat` metadata via [`LevelDat::new_world`].
    ///
    /// The target must be absent, an empty directory, or a directory with none
    /// of `level.dat` / `db`; otherwise [`WorldDirectoryError::AlreadyExists`]
    /// is returned without modifying existing data. Partial directories created
    /// here are rolled back if opening or writing metadata fails.
    pub fn create(
        root: impl AsRef<Path>,
        options: &WorldCreationOptions,
    ) -> Result<Self, WorldDirectoryError> {
        let root = root.as_ref().to_path_buf();
        let db_dir = root.join(WORLD_DB_DIR_NAME);
        let mut created_root = false;
        match std::fs::symlink_metadata(&root) {
            Ok(meta) => {
                if !meta.file_type().is_dir()
                    || root.join(LEVEL_DAT_FILE_NAME).exists()
                    || db_dir.exists()
                {
                    return Err(WorldDirectoryError::AlreadyExists(root));
                }
                if std::fs::read_dir(&root)?.next().is_some() {
                    return Err(WorldDirectoryError::AlreadyExists(root));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&root)?;
                created_root = true;
            }
            Err(err) => return Err(WorldDirectoryError::Io(err)),
        }

        std::fs::create_dir(&db_dir)?;
        let rollback = || {
            let _ = std::fs::remove_dir_all(&db_dir);
            if created_root {
                let _ = std::fs::remove_dir(&root);
            }
        };

        let store = match WorldStore::open_on_disk(&db_dir, true) {
            Ok(store) => store,
            Err(err) => {
                rollback();
                return Err(err.into());
            }
        };
        let metadata = LevelDat::new_world(options);
        if let Err(err) = metadata.write_to_file(root.join(LEVEL_DAT_FILE_NAME)) {
            let _ = store.close(false);
            rollback();
            return Err(err.into());
        }
        Ok(Self { root, store })
    }

    /// Opens an existing valid Bedrock world directory, decoding and validating
    /// `level.dat` before locking/opening the `db/` LevelDB store.
    pub fn open_existing(root: impl AsRef<Path>) -> Result<Self, WorldDirectoryError> {
        let root = root.as_ref().to_path_buf();
        if !is_valid_world_dir(&root) {
            return Err(WorldDirectoryError::NotAWorld(root));
        }
        let metadata = LevelDat::read_from_file(root.join(LEVEL_DAT_FILE_NAME))?;
        metadata.validate_world_metadata()?;
        let store = WorldStore::open_on_disk(root.join(WORLD_DB_DIR_NAME), false)?;
        Ok(Self { root, store })
    }

    /// Flushes the LevelDB memtable, then atomically rewrites `root/level.dat`
    /// after validating required inline metadata.
    pub fn save(&mut self, dat: &LevelDat) -> Result<(), WorldDirectoryError> {
        dat.validate_world_metadata()?;
        self.store.flush()?;
        self.write_level_dat(dat)?;
        Ok(())
    }

    /// Deletes a world directory only when it has a real `level.dat` file and
    /// `db/` directory (no symlink markers/root). Returns `Ok(false)` if the
    /// path does not exist and [`WorldDirectoryError::NotAWorld`] if it exists
    /// but is not a world layout, leaving non-world data untouched.
    pub fn delete(root: impl AsRef<Path>) -> Result<bool, WorldDirectoryError> {
        let root = root.as_ref();
        match std::fs::symlink_metadata(root) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => return Err(WorldDirectoryError::NotAWorld(root.to_path_buf())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(WorldDirectoryError::Io(err)),
        }
        let level = std::fs::symlink_metadata(root.join(LEVEL_DAT_FILE_NAME));
        let db = std::fs::symlink_metadata(root.join(WORLD_DB_DIR_NAME));
        match (level, db) {
            (Ok(level), Ok(db)) if level.file_type().is_file() && db.file_type().is_dir() => {}
            _ => return Err(WorldDirectoryError::NotAWorld(root.to_path_buf())),
        }
        std::fs::remove_dir_all(root)?;
        Ok(true)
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

/// A valid discoverable world returned by [`list_worlds`].
#[derive(Debug, Clone, PartialEq)]
pub struct WorldInfo {
    /// World root directory containing `level.dat` and `db/`.
    pub root: PathBuf,
    /// Decoded and validated `level.dat` metadata.
    pub metadata: LevelDat,
}

impl WorldInfo {
    /// Convenience accessor for the world's `LevelName`.
    #[must_use]
    pub fn level_name(&self) -> Option<&str> {
        self.metadata.level_name()
    }
}

/// A world-directory candidate that failed discovery validation.
#[derive(Debug)]
pub struct SkippedWorld {
    /// Candidate directory path.
    pub path: PathBuf,
    /// Why this candidate was skipped.
    pub error: WorldDirectoryError,
}

/// Result of scanning a worlds root with [`list_worlds`].
#[derive(Debug, Default)]
pub struct WorldList {
    /// Valid worlds sorted newest `LastPlayed` first, then `LevelName`, then path.
    pub worlds: Vec<WorldInfo>,
    /// Invalid world-directory candidates sorted by path.
    pub skipped: Vec<SkippedWorld>,
}

/// Scans `worlds_root` for Bedrock world directories.
///
/// Only real directories are considered (regular files and symlinks are ignored).
/// Each candidate must have the `level.dat` file + `db/` directory layout and
/// metadata that decodes and passes [`LevelDat::validate_world_metadata`]; invalid
/// candidates are reported in [`WorldList::skipped`] without failing the scan.
/// Returns an I/O error if `worlds_root` itself cannot be read.
pub fn list_worlds(worlds_root: impl AsRef<Path>) -> Result<WorldList, WorldDirectoryError> {
    let mut directories = Vec::new();
    for entry in std::fs::read_dir(worlds_root.as_ref())? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            directories.push(entry.path());
        }
    }
    directories.sort();

    let mut worlds = Vec::new();
    let mut skipped = Vec::new();
    for path in directories {
        if !is_valid_world_dir(&path) {
            skipped.push(SkippedWorld {
                path: path.clone(),
                error: WorldDirectoryError::NotAWorld(path),
            });
            continue;
        }
        let metadata = match LevelDat::read_from_file(path.join(LEVEL_DAT_FILE_NAME)) {
            Ok(metadata) => metadata,
            Err(err) => {
                skipped.push(SkippedWorld {
                    path,
                    error: WorldDirectoryError::LevelDat(err),
                });
                continue;
            }
        };
        if let Err(err) = metadata.validate_world_metadata() {
            skipped.push(SkippedWorld {
                path,
                error: WorldDirectoryError::Metadata(err),
            });
            continue;
        }
        worlds.push(WorldInfo {
            root: path,
            metadata,
        });
    }

    worlds.sort_by(|a, b| {
        let a_played = a.metadata.last_played().unwrap_or(i64::MIN);
        let b_played = b.metadata.last_played().unwrap_or(i64::MIN);
        b_played
            .cmp(&a_played)
            .then_with(|| {
                a.metadata
                    .level_name()
                    .unwrap_or("")
                    .cmp(b.metadata.level_name().unwrap_or(""))
            })
            .then_with(|| a.root.cmp(&b.root))
    });
    Ok(WorldList { worlds, skipped })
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
    fn lifecycle_create_open_save_delete_roundtrips_world() {
        use crate::level_dat::{WorldCreationOptions, WorldGenerator};
        use bol_core::TargetVersion;
        use bol_nbt::Tag;

        let root = temp_world_root("lifecycle");
        let options = WorldCreationOptions::new("BOL Lifecycle World", 42)
            .with_difficulty(3)
            .with_generator(WorldGenerator::Flat)
            .with_generator_options("2;7,2x3,2;1")
            .with_spawn([11, 72, -33])
            .with_last_played(1_700_000_000)
            .with_target(TargetVersion::V1_21_51);

        let mut world = WorldDirectory::create(&root, &options).expect("create world");
        assert_eq!(world.root(), root.as_path());
        assert!(is_valid_world_dir(&root));
        assert!(root.join(LEVEL_DAT_FILE_NAME).is_file());
        assert!(root.join(WORLD_DB_DIR_NAME).is_dir());

        let dat = world.read_level_dat().expect("read created metadata");
        assert_eq!(dat.level_name(), Some("BOL Lifecycle World"));
        assert_eq!(dat.difficulty(), Some(3));
        assert_eq!(dat.generator(), Some(crate::level_dat::GENERATOR_FLAT));
        assert_eq!(dat.generator_name(), Some("flat"));
        assert_eq!(dat.generator_options(), Some("2;7,2x3,2;1"));
        assert_eq!(dat.random_seed(), Some(42));
        assert_eq!(dat.spawn_position(), Some([11, 72, -33]));
        assert_eq!(dat.last_played(), Some(1_700_000_000));
        assert_eq!(
            dat.storage_version(),
            Some(crate::level_dat::LEVEL_DAT_VERSION_MODERN)
        );
        assert_eq!(dat.network_version(), Some(766));
        assert_eq!(dat.last_opened_with_version(), Some(vec![1, 21, 51, 0, 0]));
        dat.validate_world_metadata()
            .expect("valid created metadata");

        let key = crate::keys::encode_actor_key(bol_core::ActorUniqueId(7));
        world
            .store_mut()
            .put(&key, b"life-record")
            .expect("put record into created world");
        world.close(true).expect("close created world");

        let mut reopened = WorldDirectory::open_existing(&root).expect("reopen created world");
        let metadata = reopened.read_level_dat().expect("read reopened metadata");
        assert_eq!(metadata, dat);
        assert_eq!(
            reopened.store_mut().get(&key).expect("get reopened record"),
            Some(b"life-record".to_vec())
        );

        let mut updated = metadata.clone();
        updated.data.insert("Time".to_owned(), Tag::Long(12345));
        updated.data.insert(
            "LevelName".to_owned(),
            Tag::String("Renamed Lifecycle".to_owned()),
        );
        updated.mark_saved(TargetVersion::V1_21_50);
        reopened.save(&updated).expect("save updated world");
        assert_eq!(
            reopened.read_level_dat().expect("read saved metadata"),
            updated
        );

        // Saving invalid metadata must fail without touching the saved file.
        let mut invalid = updated.clone();
        invalid.data.remove("NetworkVersion");
        assert!(matches!(
            reopened.save(&invalid),
            Err(WorldDirectoryError::Metadata(
                LevelDatError::MissingRequiredTag("NetworkVersion")
            ))
        ));
        assert_eq!(reopened.read_level_dat().expect("metadata intact"), updated);
        reopened
            .store_mut()
            .put(&key, b"updated-life-record")
            .expect("put updated record");
        reopened.close(true).expect("close reopened world");

        let mut final_open = WorldDirectory::open_existing(&root).expect("final reopen");
        let final_metadata = final_open.read_level_dat().expect("read final metadata");
        assert_eq!(final_metadata.level_name(), Some("Renamed Lifecycle"));
        assert_eq!(final_metadata.time(), Some(12345));
        assert_eq!(
            final_metadata.last_opened_with_version(),
            Some(vec![1, 21, 50, 0, 0])
        );
        assert_eq!(
            final_open
                .store_mut()
                .get(&key)
                .expect("get updated record"),
            Some(b"updated-life-record".to_vec())
        );
        final_open.close(true).expect("close final world");

        assert!(WorldDirectory::delete(&root).expect("delete world"));
        assert!(!root.exists());
        assert!(!is_valid_world_dir(&root));
        assert!(!WorldDirectory::delete(&root).expect("delete missing world"));
    }

    #[test]
    fn lifecycle_create_rejects_non_empty_or_non_directory_targets() {
        use crate::level_dat::WorldCreationOptions;

        let options = WorldCreationOptions::new("Rejected", 1).with_last_played(0);
        let root = temp_world_root("lifecycle-reject");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("keep.txt"), b"keep").unwrap();
        assert!(matches!(
            WorldDirectory::create(&root, &options),
            Err(WorldDirectoryError::AlreadyExists(_))
        ));
        assert_eq!(std::fs::read(root.join("keep.txt")).unwrap(), b"keep");
        assert!(!root.join(WORLD_DB_DIR_NAME).exists());
        assert!(!root.join(LEVEL_DAT_FILE_NAME).exists());

        let file_target = root.join("file-target");
        std::fs::write(&file_target, b"not a directory").unwrap();
        assert!(matches!(
            WorldDirectory::create(&file_target, &options),
            Err(WorldDirectoryError::AlreadyExists(_))
        ));
        assert_eq!(std::fs::read(&file_target).unwrap(), b"not a directory");
        assert!(matches!(
            WorldDirectory::create(file_target.join("child"), &options),
            Err(WorldDirectoryError::Io(_))
        ));

        // An existing empty directory is allowed; once created it cannot be recreated.
        let empty = temp_world_root("lifecycle-empty");
        std::fs::create_dir_all(&empty).unwrap();
        let world = WorldDirectory::create(&empty, &options).expect("create in empty dir");
        assert!(is_valid_world_dir(&empty));
        world.close(false).expect("close world in empty dir");
        assert!(matches!(
            WorldDirectory::create(&empty, &options),
            Err(WorldDirectoryError::AlreadyExists(_))
        ));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn lifecycle_open_existing_checks_layout_metadata_and_delete_safety() {
        use crate::level_dat::WorldCreationOptions;
        use bol_nbt::Tag;

        let root = temp_world_root("lifecycle-bad");
        assert!(matches!(
            WorldDirectory::open_existing(&root),
            Err(WorldDirectoryError::NotAWorld(_))
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(LEVEL_DAT_FILE_NAME), b"not nbt").unwrap();
        assert!(matches!(
            WorldDirectory::open_existing(&root),
            Err(WorldDirectoryError::NotAWorld(_))
        ));
        assert!(matches!(
            WorldDirectory::delete(&root),
            Err(WorldDirectoryError::NotAWorld(_))
        ));
        assert_eq!(
            std::fs::read(root.join(LEVEL_DAT_FILE_NAME)).unwrap(),
            b"not nbt"
        );

        std::fs::create_dir_all(root.join(WORLD_DB_DIR_NAME)).unwrap();
        assert!(matches!(
            WorldDirectory::open_existing(&root),
            Err(WorldDirectoryError::LevelDat(LevelDatFileError::Codec(
                LevelDatError::TruncatedHeader
            )))
        ));

        let options = WorldCreationOptions::new("Bad Metadata", 5).with_last_played(0);
        let mut missing_storage = LevelDat::new_world(&options);
        missing_storage.data.remove("StorageVersion");
        missing_storage
            .write_to_file(root.join(LEVEL_DAT_FILE_NAME))
            .unwrap();
        assert!(matches!(
            WorldDirectory::open_existing(&root),
            Err(WorldDirectoryError::Metadata(
                LevelDatError::MissingRequiredTag("StorageVersion")
            ))
        ));

        let mut future_network = LevelDat::new_world(&options);
        future_network
            .data
            .insert("NetworkVersion".to_owned(), Tag::Int(767));
        future_network
            .write_to_file(root.join(LEVEL_DAT_FILE_NAME))
            .unwrap();
        assert!(matches!(
            WorldDirectory::open_existing(&root),
            Err(WorldDirectoryError::Metadata(
                LevelDatError::UnsupportedNetworkVersion {
                    found: 767,
                    supported: 766
                }
            ))
        ));

        // Symlinked root and symlinked level.dat marker are rejected without deleting data.
        let link_root = temp_world_root("lifecycle-link");
        std::os::unix::fs::symlink(&root, &link_root).unwrap();
        assert!(matches!(
            WorldDirectory::delete(&link_root),
            Err(WorldDirectoryError::NotAWorld(_))
        ));
        assert!(root.exists());
        std::fs::remove_file(&link_root).unwrap();

        let real_metadata = root.join("real-level.dat");
        let valid = LevelDat::new_world(&options);
        valid.write_to_file(&real_metadata).unwrap();
        std::fs::remove_file(root.join(LEVEL_DAT_FILE_NAME)).unwrap();
        std::os::unix::fs::symlink(&real_metadata, root.join(LEVEL_DAT_FILE_NAME)).unwrap();
        assert!(matches!(
            WorldDirectory::delete(&root),
            Err(WorldDirectoryError::NotAWorld(_))
        ));
        assert!(real_metadata.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_worlds_sorts_valid_worlds_and_reports_skipped_candidates() {
        use crate::level_dat::WorldCreationOptions;

        let base = temp_world_root("listing");
        let worlds_root = base.join("worlds");
        std::fs::create_dir_all(&worlds_root).unwrap();
        let create_world = |dir: &str, name: &str, last_played: i64| {
            let options = WorldCreationOptions::new(name, 1)
                .with_last_played(last_played)
                .with_spawn([1, 64, 1]);
            let world = WorldDirectory::create(worlds_root.join(dir), &options)
                .expect("create listing world");
            world.close(false).expect("close listing world");
        };
        create_world("older", "Older", 100);
        create_world("newest", "Newest", 300);
        create_world("middle", "Middle", 200);
        create_world("tie-alpha", "Alpha", 200);
        create_world("twin-a", "Twin", 50);
        create_world("twin-b", "Twin", 50);

        // Invalid candidates: missing db dir, malformed level.dat, invalid metadata.
        std::fs::create_dir_all(worlds_root.join("layout-only")).unwrap();
        let malformed = worlds_root.join("malformed");
        std::fs::create_dir_all(malformed.join(WORLD_DB_DIR_NAME)).unwrap();
        std::fs::write(malformed.join(LEVEL_DAT_FILE_NAME), b"bad").unwrap();
        let bad_metadata = worlds_root.join("bad-metadata");
        std::fs::create_dir_all(bad_metadata.join(WORLD_DB_DIR_NAME)).unwrap();
        let options = WorldCreationOptions::new("Bad", 1).with_last_played(0);
        let mut dat = LevelDat::new_world(&options);
        dat.data.remove("NetworkVersion");
        dat.write_to_file(bad_metadata.join(LEVEL_DAT_FILE_NAME))
            .unwrap();

        // Non-directories are ignored: a regular file and a symlink to a world.
        std::fs::write(worlds_root.join("notes.txt"), b"not a world").unwrap();
        std::os::unix::fs::symlink(
            worlds_root.join("newest"),
            worlds_root.join("link-to-newest"),
        )
        .unwrap();

        let list = list_worlds(&worlds_root).expect("list worlds");
        let names: Vec<_> = list
            .worlds
            .iter()
            .map(|world| world.level_name().expect("world name"))
            .collect();
        assert_eq!(
            names,
            ["Newest", "Alpha", "Middle", "Older", "Twin", "Twin"]
        );
        assert_eq!(list.worlds[0].root, worlds_root.join("newest"));
        assert_eq!(list.worlds[4].root, worlds_root.join("twin-a"));
        assert_eq!(list.worlds[5].root, worlds_root.join("twin-b"));
        assert_eq!(list.worlds[0].metadata.last_played(), Some(300));

        assert_eq!(list.skipped.len(), 3);
        let skipped: Vec<_> = list
            .skipped
            .iter()
            .map(|entry| (entry.path.clone(), &entry.error))
            .collect();
        assert_eq!(skipped[0].0, worlds_root.join("bad-metadata"));
        assert!(matches!(
            skipped[0].1,
            WorldDirectoryError::Metadata(LevelDatError::MissingRequiredTag("NetworkVersion"))
        ));
        assert_eq!(skipped[1].0, worlds_root.join("layout-only"));
        assert!(matches!(skipped[1].1, WorldDirectoryError::NotAWorld(_)));
        assert_eq!(skipped[2].0, worlds_root.join("malformed"));
        assert!(matches!(
            skipped[2].1,
            WorldDirectoryError::LevelDat(LevelDatFileError::Codec(LevelDatError::TruncatedHeader))
        ));

        assert!(matches!(
            list_worlds(base.join("missing")),
            Err(WorldDirectoryError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound
        ));
        let file_root = base.join("file-root");
        std::fs::write(&file_root, b"x").unwrap();
        assert!(matches!(
            list_worlds(&file_root),
            Err(WorldDirectoryError::Io(_))
        ));

        // An empty worlds root is a successful empty listing.
        let empty_root = base.join("empty-worlds");
        std::fs::create_dir_all(&empty_root).unwrap();
        let empty = list_worlds(&empty_root).expect("list empty worlds root");
        assert!(empty.worlds.is_empty());
        assert!(empty.skipped.is_empty());

        let _ = std::fs::remove_dir_all(&base);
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
