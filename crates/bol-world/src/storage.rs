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

use crate::actors::{
    ACTOR_DIGEST_PREFIX, ACTOR_PREFIX, ActorDigest, ActorError, ActorRecord, ActorStorageKey,
    decode_actor_digest_version, decode_actor_storage_key, decode_legacy_actors,
    encode_actor_digest_version, encode_actor_storage_key, encode_legacy_actors,
};
use crate::chunk::{ChunkRecordError, ChunkRecordStore, ChunkRecordWrite};
use crate::keys::{ChunkKeyTag, LevelDbKey, encode_chunk_key, encode_digp_key};
use crate::level_dat::{
    LEVEL_DAT_FILE_NAME, LevelDat, LevelDatError, LevelDatFileError, WorldCreationOptions,
};
use bol_core::{ChunkPos, DimensionId};
use leveldb::cursor::Bounds;
use leveldb::engine::{
    Engine, Input, IterId, IterStep, OpId, Output, Request, Response, Snapshot, Time,
};
use leveldb::{Error, ErrorKind, Options, ReadOptions, WriteBatch, WriteOptions};
use leveldb_files::{Files, Handles, MemFiles, StdFiles};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn read_options() -> ReadOptions {
    ReadOptions::default().wait_for_pending_writes(true)
}

/// Default maximum entries returned by one bounded prefix scan.
pub const DEFAULT_SCAN_MAX_ENTRIES: usize = 1_000_000;

/// Default maximum total key+value bytes returned by one bounded prefix scan.
pub const DEFAULT_SCAN_MAX_BYTES: usize = 64 * 1024 * 1024;

/// One scanned key/value pair returned by [`WorldStore::scan_prefix`].
pub type ScanEntry = (Vec<u8>, Vec<u8>);

/// Entry and byte caps applied to a bounded storage scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    /// Maximum number of entries inspected.
    pub max_entries: usize,
    /// Maximum total key and value bytes inspected.
    pub max_bytes: usize,
}

impl ScanLimits {
    /// Creates explicit entry and byte caps.
    #[must_use]
    pub const fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries,
            max_bytes,
        }
    }
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self::new(DEFAULT_SCAN_MAX_ENTRIES, DEFAULT_SCAN_MAX_BYTES)
    }
}

struct ScanBudget {
    limits: ScanLimits,
    entries: usize,
    bytes: usize,
}

impl ScanBudget {
    fn new(limits: ScanLimits) -> Self {
        Self {
            limits,
            entries: 0,
            bytes: 0,
        }
    }

    fn account(&mut self, key_len: usize, value_len: usize) -> Result<(), StorageScanError> {
        let limit = || StorageScanError::LimitExceeded {
            max_entries: self.limits.max_entries,
            max_bytes: self.limits.max_bytes,
        };
        let entry_bytes = key_len.checked_add(value_len).ok_or_else(limit)?;
        let next_entries = self.entries.checked_add(1).ok_or_else(limit)?;
        let next_bytes = self.bytes.checked_add(entry_bytes).ok_or_else(limit)?;
        if next_entries > self.limits.max_entries || next_bytes > self.limits.max_bytes {
            return Err(limit());
        }
        self.entries = next_entries;
        self.bytes = next_bytes;
        Ok(())
    }
}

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

/// Errors from bounded prefix scans and actor orphan collection.
#[derive(Debug)]
pub enum StorageScanError {
    /// Underlying LevelDB storage failure.
    Storage(StorageError),
    /// A `digp` digest value was malformed.
    Actor(ActorError),
    /// A scan exceeded its configured entry or byte cap. No partial result
    /// is returned; for actor GC nothing is deleted.
    LimitExceeded {
        /// Configured maximum entries.
        max_entries: usize,
        /// Configured maximum total key+value bytes.
        max_bytes: usize,
    },
}

impl std::fmt::Display for StorageScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(e) => write!(f, "storage scan error: {e}"),
            Self::Actor(e) => write!(f, "actor digest error during scan: {e}"),
            Self::LimitExceeded {
                max_entries,
                max_bytes,
            } => write!(
                f,
                "storage scan exceeded limit ({max_entries} entries / {max_bytes} bytes)"
            ),
        }
    }
}

impl std::error::Error for StorageScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(e) => Some(e),
            Self::Actor(e) => Some(e),
            Self::LimitExceeded { .. } => None,
        }
    }
}

impl From<StorageError> for StorageScanError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl From<ActorError> for StorageScanError {
    fn from(value: ActorError) -> Self {
        Self::Actor(value)
    }
}

/// One mutation in an atomic [`WorldStore::write_batch`] batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreWrite {
    /// Write `value` at `key`, replacing any previous value.
    Put {
        /// Record key.
        key: Vec<u8>,
        /// Record value.
        value: Vec<u8>,
    },
    /// Delete `key`, if present.
    Delete {
        /// Record key.
        key: Vec<u8>,
    },
}

/// Summary of one [`WorldStore::gc_orphan_actor_records`] pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActorGcReport {
    /// Number of `digp` digests scanned.
    pub scanned_digests: usize,
    /// Number of `actorprefix` records scanned.
    pub scanned_actor_records: usize,
    /// Number of distinct storage keys referenced by digests.
    pub referenced_keys: usize,
    /// Orphan storage keys deleted by this pass, in ascending byte order.
    pub deleted: Vec<ActorStorageKey>,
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
    /// Closing the database or cleaning up an unsuccessful creation also failed.
    CreationCleanup {
        /// Initial creation failure, including whether metadata was published.
        original: Box<WorldDirectoryError>,
        /// Failure during close or cleanup.
        cleanup: Box<WorldDirectoryError>,
    },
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
            Self::CreationCleanup { original, cleanup } => {
                write!(f, "{original}; creation cleanup failed: {cleanup}")
            }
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
            Self::CreationCleanup { original, .. } => Some(original.as_ref()),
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
    ///
    /// Waits for writes submitted earlier through this store, so a read
    /// observes its own preceding writes.
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, StorageError> {
        let options = read_options();
        match self.call(Request::get(key, None, options))? {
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

    /// Applies every mutation in `writes`, in order, as one atomic LevelDB
    /// `WriteBatch`.
    ///
    /// Either the whole batch becomes visible or, on error, none of it does.
    /// An empty slice is a no-op. This guarantees atomic visibility, not
    /// power-loss durability; call [`Self::flush`] when durability is needed.
    pub fn write_batch(&mut self, writes: &[StoreWrite]) -> Result<(), StorageError> {
        if writes.is_empty() {
            return Ok(());
        }
        let mut batch = WriteBatch::new();
        for write in writes {
            match write {
                StoreWrite::Put { key, value } => batch.put(key, value),
                StoreWrite::Delete { key } => batch.delete(key),
            }
        }
        match self.call(Request::write(batch, WriteOptions::default()))? {
            Response::Written => Ok(()),
            _ => Err(StorageError::UnexpectedResponse),
        }
    }

    /// Scans entries whose keys start with `prefix` from one consistent
    /// snapshot, returning them in LevelDB key order.
    ///
    /// `limits` caps both the number of entries and their total key+value
    /// bytes. Exceeding a cap returns [`StorageScanError::LimitExceeded`]
    /// instead of a truncated result.
    pub fn scan_prefix(
        &mut self,
        prefix: &[u8],
        limits: ScanLimits,
    ) -> Result<Vec<ScanEntry>, StorageScanError> {
        let options = read_options();
        let snapshot = match self.call(Request::snapshot(options))? {
            Response::Snapshot(snapshot) => snapshot,
            _ => return Err(StorageError::UnexpectedResponse.into()),
        };
        let mut budget = ScanBudget::new(limits);
        let mut entries = Vec::new();
        let scan = self.scan_prefix_at(snapshot, prefix, &mut budget, |key, value| {
            entries.push((key.to_vec(), value.to_vec()));
            Ok(())
        });
        let released = self.release_snapshot(snapshot);
        match (scan, released) {
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Ok(()), Ok(())) => Ok(entries),
        }
    }

    fn scan_prefix_at(
        &mut self,
        snapshot: Snapshot,
        prefix: &[u8],
        budget: &mut ScanBudget,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<(), StorageScanError>,
    ) -> Result<(), StorageScanError> {
        let options = read_options();
        let iterator = match self.call(Request::new_bounded_iterator(
            Some(snapshot),
            Bounds::prefix(prefix),
            options,
        ))? {
            Response::Iterator(iterator) => iterator,
            _ => return Err(StorageError::UnexpectedResponse.into()),
        };
        let result = self.scan_iterator(iterator, budget, &mut visit);
        let closed = self.close_iterator(iterator);
        match (result, closed) {
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn scan_iterator(
        &mut self,
        iterator: IterId,
        budget: &mut ScanBudget,
        visit: &mut impl FnMut(&[u8], &[u8]) -> Result<(), StorageScanError>,
    ) -> Result<(), StorageScanError> {
        let first = match self.call(Request::step(iterator, IterStep::SeekFirst))? {
            Response::Entry(entry) => entry,
            _ => return Err(StorageError::UnexpectedResponse.into()),
        };
        if let Some((key, value)) = first {
            budget.account(key.len(), value.len())?;
            visit(&key, &value)?;
        } else {
            return Ok(());
        }
        loop {
            let page = match self.call(Request::step(
                iterator,
                IterStep::Next {
                    max_entries: 64,
                    max_bytes: 256 * 1024,
                },
            ))? {
                Response::Entries(page) => page,
                _ => return Err(StorageError::UnexpectedResponse.into()),
            };
            if page.is_empty() {
                if page.exhausted {
                    return Ok(());
                }
                return Err(StorageError::UnexpectedResponse.into());
            }
            for (key, value) in page.iter() {
                budget.account(key.len(), value.len())?;
                visit(key, value)?;
            }
            if page.exhausted {
                return Ok(());
            }
        }
    }

    fn release_snapshot(&mut self, snapshot: Snapshot) -> Result<(), StorageError> {
        match self.call(Request::ReleaseSnapshot(snapshot))? {
            Response::Released => Ok(()),
            _ => Err(StorageError::UnexpectedResponse),
        }
    }

    fn close_iterator(&mut self, iterator: IterId) -> Result<(), StorageError> {
        match self.call(Request::CloseIterator(iterator))? {
            Response::Closed => Ok(()),
            _ => Err(StorageError::UnexpectedResponse),
        }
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

/// Errors from loading or saving modern actor storage in a [`WorldStore`].
#[derive(Debug)]
pub enum ActorStoreError {
    /// Underlying LevelDB storage failure.
    Storage(StorageError),
    /// Actor digest/record codec failure.
    Codec(ActorError),
    /// [`WorldStore::add_actor`] was asked to add a key already in the chunk digest.
    AlreadyInChunk {
        /// Target chunk.
        chunk: ChunkPos,
        /// Target dimension.
        dimension: DimensionId,
        /// Storage key already referenced by the chunk digest.
        key: ActorStorageKey,
    },
}

impl std::fmt::Display for ActorStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(e) => write!(f, "actor storage error: {e}"),
            Self::Codec(e) => write!(f, "actor codec error: {e}"),
            Self::AlreadyInChunk {
                chunk,
                dimension,
                key,
            } => write!(
                f,
                "actor {key:?} is already in chunk ({}, {}) {}",
                chunk.x,
                chunk.z,
                dimension.as_i32()
            ),
        }
    }
}

impl std::error::Error for ActorStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(e) => Some(e),
            Self::Codec(e) => Some(e),
            Self::AlreadyInChunk { .. } => None,
        }
    }
}

impl From<StorageError> for ActorStoreError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

impl From<ActorError> for ActorStoreError {
    fn from(value: ActorError) -> Self {
        Self::Codec(value)
    }
}

/// Resolution of one chunk's `digp` digest against its `actorprefix` records.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChunkActors {
    /// Digest entries resolved to decoded actor records, in digest order.
    pub present: Vec<(ActorStorageKey, ActorRecord)>,
    /// Digest entries whose `actorprefix` record is absent (dangling digest).
    pub missing: Vec<ActorStorageKey>,
    /// Legacy inline chunk `0x32` entity compounds, in on-disk order.
    pub legacy: Vec<ActorRecord>,
}

fn actor_digest_version_key(chunk: ChunkPos, dimension: DimensionId) -> Vec<u8> {
    encode_chunk_key(LevelDbKey {
        chunk,
        dimension,
        tag: ChunkKeyTag::ActorDigestVersion as u8,
        subchunk_y: None,
    })
}

fn chunk_entity_key(chunk: ChunkPos, dimension: DimensionId) -> Vec<u8> {
    encode_chunk_key(LevelDbKey {
        chunk,
        dimension,
        tag: ChunkKeyTag::Entity as u8,
        subchunk_y: None,
    })
}

impl<F: Files> WorldStore<F> {
    /// Loads and validates a chunk's `digp` digest; a missing key yields an
    /// empty digest.
    pub fn load_actor_digest(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
    ) -> Result<ActorDigest, ActorStoreError> {
        let key = encode_digp_key(chunk, dimension);
        match self.get(&key)? {
            Some(bytes) => Ok(ActorDigest::decode(&bytes)?),
            None => Ok(ActorDigest::new()),
        }
    }

    /// Encodes and writes a chunk's `digp` digest.
    pub fn save_actor_digest(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
        digest: &ActorDigest,
    ) -> Result<(), ActorStoreError> {
        let key = encode_digp_key(chunk, dimension);
        let value = digest.encode()?;
        self.put(&key, &value)?;
        Ok(())
    }

    /// Loads and decodes an `actorprefix` record, or `None` if absent.
    pub fn load_actor_record(
        &mut self,
        key: ActorStorageKey,
    ) -> Result<Option<ActorRecord>, ActorStoreError> {
        let db_key = encode_actor_storage_key(key);
        match self.get(&db_key)? {
            Some(bytes) => Ok(Some(ActorRecord::decode(&bytes)?)),
            None => Ok(None),
        }
    }

    /// Encodes and writes an `actorprefix` record.
    pub fn save_actor_record(
        &mut self,
        key: ActorStorageKey,
        record: &ActorRecord,
    ) -> Result<(), ActorStoreError> {
        let db_key = encode_actor_storage_key(key);
        let value = record.encode()?;
        self.put(&db_key, &value)?;
        Ok(())
    }

    /// Deletes an `actorprefix` record, returning whether it existed.
    pub fn delete_actor_record(&mut self, key: ActorStorageKey) -> Result<bool, ActorStoreError> {
        let db_key = encode_actor_storage_key(key);
        let existed = self.get(&db_key)?.is_some();
        if existed {
            self.delete(&db_key)?;
        }
        Ok(existed)
    }

    /// Adds `record` under `key` and appends the key to the chunk's digest
    /// in one atomic LevelDB batch.
    ///
    /// Fails with [`ActorStoreError::AlreadyInChunk`] (without modifying the
    /// record or digest) when the digest already lists `key`. Both the record
    /// and digest encode and validate before the batch is submitted, so a
    /// full digest or codec failure cannot leave an orphan record behind,
    /// and a failed batch leaves neither change visible.
    pub fn add_actor(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
        key: ActorStorageKey,
        record: &ActorRecord,
    ) -> Result<(), ActorStoreError> {
        let mut digest = self.load_actor_digest(chunk, dimension)?;
        if digest.contains(&key) {
            return Err(ActorStoreError::AlreadyInChunk {
                chunk,
                dimension,
                key,
            });
        }
        digest.insert(key);
        // Validate both payloads before submitting the atomic batch so a full
        // digest or bad record never leaves an orphan unindexed actor record.
        let digest_bytes = digest.encode()?;
        let record_bytes = record.encode()?;
        let digest_key = encode_digp_key(chunk, dimension);
        let actor_key = encode_actor_storage_key(key);
        self.write_batch(&[
            StoreWrite::Put {
                key: actor_key,
                value: record_bytes,
            },
            StoreWrite::Put {
                key: digest_key,
                value: digest_bytes,
            },
        ])?;
        Ok(())
    }

    /// Removes `key` from the chunk digest and deletes its `actorprefix`
    /// record in one atomic LevelDB batch, returning `false` (without
    /// touching the record) if the digest did not reference it.
    ///
    /// Both changes commit together, so a failure never leaves a digest
    /// entry pointing at a removed record or a record absent from a digest
    /// that still lists it.
    pub fn remove_actor(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
        key: ActorStorageKey,
    ) -> Result<bool, ActorStoreError> {
        let mut digest = self.load_actor_digest(chunk, dimension)?;
        if !digest.remove(&key) {
            return Ok(false);
        }
        let digest_bytes = digest.encode()?;
        let digest_key = encode_digp_key(chunk, dimension);
        let actor_key = encode_actor_storage_key(key);
        self.write_batch(&[
            StoreWrite::Put {
                key: digest_key,
                value: digest_bytes,
            },
            StoreWrite::Delete { key: actor_key },
        ])?;
        Ok(true)
    }

    /// Resolves every `digp` entry for `chunk`/`dimension` into either a
    /// decoded actor record ([`ChunkActors::present`]) or a missing record
    /// marker ([`ChunkActors::missing`]). Malformed digests/records are errors.
    pub fn load_chunk_actors(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
    ) -> Result<ChunkActors, ActorStoreError> {
        let digest = self.load_actor_digest(chunk, dimension)?;
        let mut actors = ChunkActors::default();
        for key in digest.keys() {
            match self.load_actor_record(*key)? {
                Some(record) => actors.present.push((*key, record)),
                None => actors.missing.push(*key),
            }
        }
        actors.legacy = self.load_legacy_chunk_actors(chunk, dimension)?;
        Ok(actors)
    }

    /// Loads a chunk's legacy inline `0x32` entity list; a missing record
    /// yields an empty list, while malformed/oversized payloads are typed
    /// codec errors.
    pub fn load_legacy_chunk_actors(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
    ) -> Result<Vec<ActorRecord>, ActorStoreError> {
        let key = chunk_entity_key(chunk, dimension);
        match self.get(&key)? {
            Some(bytes) => Ok(decode_legacy_actors(&bytes)?),
            None => Ok(Vec::new()),
        }
    }

    /// Encodes and writes a chunk's legacy inline `0x32` entity list.
    /// An empty slice deletes the record so empty legacy lists leave no key.
    pub fn save_legacy_chunk_actors(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
        records: &[ActorRecord],
    ) -> Result<(), ActorStoreError> {
        let key = chunk_entity_key(chunk, dimension);
        if records.is_empty() {
            self.delete(&key)?;
            return Ok(());
        }
        let bytes = encode_legacy_actors(records)?;
        self.put(&key, &bytes)?;
        Ok(())
    }

    /// Loads the optional `0x41` digest-version byte for a chunk, or `None`
    /// if the record is absent.
    pub fn load_actor_digest_version(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
    ) -> Result<Option<u8>, ActorStoreError> {
        let key = actor_digest_version_key(chunk, dimension);
        match self.get(&key)? {
            Some(bytes) => Ok(Some(decode_actor_digest_version(&bytes)?)),
            None => Ok(None),
        }
    }

    /// Writes the one-byte `0x41` digest-version record for a chunk.
    pub fn save_actor_digest_version(
        &mut self,
        chunk: ChunkPos,
        dimension: DimensionId,
        version: u8,
    ) -> Result<(), ActorStoreError> {
        let key = actor_digest_version_key(chunk, dimension);
        self.put(&key, &encode_actor_digest_version(version))?;
        Ok(())
    }

    /// Collects `actorprefix` storage keys that no `digp` digest references,
    /// without modifying the database.
    ///
    /// Both prefixes are scanned as of one snapshot, and `limits` caps the
    /// combined entries and key+value bytes inspected across both scans.
    /// Malformed digest values and exceeded caps fail before returning any
    /// key. Keys under `actorprefix` that are not exactly the 19-byte
    /// `actorprefix` + 8-byte storage-key shape are ignored, and keys under
    /// `digp` that are not canonical 12-byte Overworld or 16-byte
    /// non-Overworld digest keys are ignored.
    pub fn collect_orphan_actor_keys(
        &mut self,
        limits: ScanLimits,
    ) -> Result<Vec<ActorStorageKey>, StorageScanError> {
        Ok(self.scan_actor_storage(limits)?.orphans)
    }

    /// Deletes every `actorprefix` record not referenced by any `digp`
    /// digest in one atomic batch.
    ///
    /// The scan uses one snapshot under `limits` (see
    /// [`Self::collect_orphan_actor_keys`]). If the scan fails, including a
    /// malformed digest or exceeded limit, nothing is deleted. Callers must
    /// be the sole writer between the snapshot scan and this batch; a
    /// concurrent writer could otherwise add a digest reference to a key
    /// this pass deletes.
    pub fn gc_orphan_actor_records(
        &mut self,
        limits: ScanLimits,
    ) -> Result<ActorGcReport, StorageScanError> {
        let scan = self.scan_actor_storage(limits)?;
        let writes: Vec<StoreWrite> = scan
            .orphans
            .iter()
            .map(|key| StoreWrite::Delete {
                key: encode_actor_storage_key(*key),
            })
            .collect();
        if !writes.is_empty() {
            self.write_batch(&writes)?;
        }
        Ok(ActorGcReport {
            scanned_digests: scan.scanned_digests,
            scanned_actor_records: scan.scanned_actor_records,
            referenced_keys: scan.referenced_keys,
            deleted: scan.orphans,
        })
    }

    fn scan_actor_storage(
        &mut self,
        limits: ScanLimits,
    ) -> Result<ActorStorageScan, StorageScanError> {
        let options = read_options();
        let snapshot = match self.call(Request::snapshot(options))? {
            Response::Snapshot(snapshot) => snapshot,
            _ => return Err(StorageError::UnexpectedResponse.into()),
        };
        let mut budget = ScanBudget::new(limits);
        let result = (|| -> Result<ActorStorageScan, StorageScanError> {
            let mut referenced: BTreeSet<ActorStorageKey> = BTreeSet::new();
            let mut scanned_digests = 0usize;
            self.scan_prefix_at(snapshot, ACTOR_DIGEST_PREFIX, &mut budget, |key, value| {
                if !is_canonical_digp_key(key) {
                    return Ok(());
                }
                let digest = ActorDigest::decode(value)?;
                scanned_digests += 1;
                referenced.extend(digest.keys().iter().copied());
                Ok(())
            })?;
            let mut scanned_actor_records = 0usize;
            let mut orphans = Vec::new();
            self.scan_prefix_at(snapshot, ACTOR_PREFIX, &mut budget, |key, _value| {
                let Some(storage_key) = decode_actor_storage_key(key) else {
                    return Ok(());
                };
                scanned_actor_records += 1;
                if !referenced.contains(&storage_key) {
                    orphans.push(storage_key);
                }
                Ok(())
            })?;
            Ok(ActorStorageScan {
                scanned_digests,
                scanned_actor_records,
                referenced_keys: referenced.len(),
                orphans,
            })
        })();
        let released = self.release_snapshot(snapshot);
        match (result, released) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Ok(scan), Ok(())) => Ok(scan),
        }
    }
}

struct ActorStorageScan {
    scanned_digests: usize,
    scanned_actor_records: usize,
    referenced_keys: usize,
    orphans: Vec<ActorStorageKey>,
}

fn is_canonical_digp_key(key: &[u8]) -> bool {
    let Some(rest) = key.strip_prefix(ACTOR_DIGEST_PREFIX) else {
        return false;
    };
    match rest.len() {
        8 => true,
        12 => {
            let dimension = i32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]);
            DimensionId::from_i32(dimension).is_some_and(|dim| dim != DimensionId::Overworld)
        }
        _ => false,
    }
}

impl<F: Files> ChunkRecordStore for WorldStore<F> {
    fn get_record(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, ChunkRecordError> {
        self.get(key)
            .map_err(|e| ChunkRecordError::new(e.to_string()))
    }

    fn apply_chunk_writes(&mut self, writes: &[ChunkRecordWrite]) -> Result<(), ChunkRecordError> {
        let batch: Vec<StoreWrite> = writes
            .iter()
            .map(|write| match write {
                ChunkRecordWrite::Put { key, value } => StoreWrite::Put {
                    key: key.clone(),
                    value: value.clone(),
                },
                ChunkRecordWrite::Delete { key } => StoreWrite::Delete { key: key.clone() },
            })
            .collect();
        self.write_batch(&batch)
            .map_err(|e| ChunkRecordError::new(e.to_string()))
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
    /// is returned without modifying existing data. Pre-publication failures
    /// roll back newly created data. A directory sync failure after rename
    /// leaves the complete layout in place for inspection and reopening.
    pub fn create(
        root: impl AsRef<Path>,
        options: &WorldCreationOptions,
    ) -> Result<Self, WorldDirectoryError> {
        Self::create_with_sync(root.as_ref(), options, std::fs::File::sync_all)
    }

    fn create_with_sync(
        root: &Path,
        options: &WorldCreationOptions,
        sync_directory: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
    ) -> Result<Self, WorldDirectoryError> {
        let root = root.to_path_buf();
        let db_dir = root.join(WORLD_DB_DIR_NAME);
        let created_root = match std::fs::symlink_metadata(&root) {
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
                false
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(err) => return Err(WorldDirectoryError::Io(err)),
        };
        let bytes = LevelDat::new_world(options)
            .encode()
            .map_err(LevelDatFileError::Codec)?;
        if created_root {
            if let Some(parent) = root.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::create_dir(&root)?;
        }

        let rollback = |original: WorldDirectoryError, remove_db: bool| {
            let cleanup = || -> std::io::Result<()> {
                if remove_db {
                    std::fs::remove_dir_all(&db_dir)?;
                }
                if created_root {
                    std::fs::remove_dir(&root)?;
                }
                Ok(())
            };
            match cleanup() {
                Ok(()) => original,
                Err(err) => WorldDirectoryError::CreationCleanup {
                    original: Box::new(original),
                    cleanup: Box::new(err.into()),
                },
            }
        };
        std::fs::create_dir(&db_dir).map_err(|err| rollback(err.into(), false))?;
        let store =
            WorldStore::open_on_disk(&db_dir, true).map_err(|err| rollback(err.into(), true))?;
        if let Err(err) = crate::level_dat::write_file_atomic(
            &root.join(LEVEL_DAT_FILE_NAME),
            &bytes,
            sync_directory,
        ) {
            let published = matches!(err, LevelDatFileError::DirectorySync(_));
            if let Err(close) = store.close(false) {
                return Err(WorldDirectoryError::CreationCleanup {
                    original: Box::new(err.into()),
                    cleanup: Box::new(close.into()),
                });
            }
            return Err(if published {
                err.into()
            } else {
                rollback(err.into(), true)
            });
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
        let bytes = dat.encode().map_err(LevelDatFileError::Codec)?;
        self.store.flush()?;
        crate::level_dat::write_file_atomic(
            &self.level_dat_path(),
            &bytes,
            std::fs::File::sync_all,
        )?;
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
    fn creation_sync_error_preserves_published_database_and_metadata() {
        use std::os::unix::fs::MetadataExt;
        let root = temp_world_root("sync-error");
        let options = WorldCreationOptions::new("Sync failure", 47).with_last_played(100);
        let expected = LevelDat::new_world(&options);
        let result = WorldDirectory::create_with_sync(&root, &options, |directory| {
            let actual = directory.metadata().unwrap();
            let target = std::fs::metadata(&root).unwrap();
            assert_eq!((actual.dev(), actual.ino()), (target.dev(), target.ino()));
            assert_eq!(
                LevelDat::read_from_file(root.join(LEVEL_DAT_FILE_NAME)).unwrap(),
                expected
            );
            assert!(root.join(WORLD_DB_DIR_NAME).is_dir());
            Err(std::io::Error::other("injected directory sync failure"))
        });
        assert!(matches!(
            result,
            Err(WorldDirectoryError::LevelDat(
                LevelDatFileError::DirectorySync(_)
            ))
        ));
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        let world = WorldDirectory::open_existing(&root).unwrap();
        assert_eq!(world.read_level_dat().unwrap(), expected);
        world.close(false).unwrap();
        assert!(WorldDirectory::delete(&root).unwrap());
    }

    #[test]
    fn invalid_metadata_creates_no_layout_and_preserves_empty_directory() {
        let root = temp_world_root("preflight");
        let options = WorldCreationOptions::new("x".repeat(bol_nbt::DEFAULT_MAX_STRING_LEN + 1), 1);
        for exists in [false, true] {
            if exists {
                std::fs::create_dir(&root).unwrap();
            }
            assert!(matches!(
                WorldDirectory::create(&root, &options),
                Err(WorldDirectoryError::LevelDat(LevelDatFileError::Codec(
                    LevelDatError::Nbt(_)
                )))
            ));
            assert_eq!(root.exists(), exists);
            if exists {
                assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
                std::fs::remove_dir(&root).unwrap();
            }
        }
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
    fn actor_storage_persists_digests_records_and_versions_across_world_reopen() {
        use crate::actors::{
            ACTOR_DIGEST_PREFIX, ActorError, ActorStorageKey, derive_actor_storage_key,
            encode_actor_storage_key,
        };
        use crate::level_dat::WorldCreationOptions;
        use bol_nbt::Tag;
        use std::collections::BTreeMap;

        let root = temp_world_root("actor-storage");
        let options = WorldCreationOptions::new("Actor World", 7).with_last_played(0);
        let mut world = WorldDirectory::create(&root, &options).expect("create actor world");

        let overworld = (ChunkPos::new(0, 0), DimensionId::Overworld);
        let nether = (ChunkPos::new(1, -2), DimensionId::Nether);

        let mut zombie = ActorRecord::new();
        zombie.insert("UniqueID", Tag::Long(0x0000_0001_0000_000A));
        zombie.insert("internalComponents", Tag::Compound(BTreeMap::new()));
        zombie.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
        let zombie_key = zombie.storage_key().expect("zombie storage key");
        assert_eq!(
            zombie_key,
            derive_actor_storage_key(0x0000_0001_0000_000A, true)
        );

        let mut painting = ActorRecord::new();
        painting.insert("UniqueID", Tag::Long(42));
        painting.insert("Identifier", Tag::String("minecraft:painting".to_owned()));
        let painting_key = painting.storage_key().expect("painting storage key");
        assert_eq!(painting_key, derive_actor_storage_key(42, false));

        let mut piglin = ActorRecord::new();
        piglin.insert("UniqueID", Tag::Long(99));
        piglin.insert("internalComponents", Tag::Compound(BTreeMap::new()));
        let piglin_key = piglin.storage_key().expect("piglin storage key");

        world
            .store_mut()
            .add_actor(overworld.0, overworld.1, zombie_key, &zombie)
            .expect("add zombie");
        world
            .store_mut()
            .add_actor(overworld.0, overworld.1, painting_key, &painting)
            .expect("add painting");
        world
            .store_mut()
            .add_actor(nether.0, nether.1, piglin_key, &piglin)
            .expect("add piglin");

        // Duplicate add is rejected without overwriting the existing record.
        let mut replacement = ActorRecord::new();
        replacement.insert("Identifier", Tag::String("minecraft:creeper".to_owned()));
        assert!(matches!(
            world
                .store_mut()
                .add_actor(overworld.0, overworld.1, zombie_key, &replacement),
            Err(ActorStoreError::AlreadyInChunk { key, .. }) if key == zombie_key
        ));
        assert_eq!(
            world
                .store_mut()
                .load_actor_record(zombie_key)
                .expect("load zombie"),
            Some(zombie.clone())
        );

        // Raw key lengths match the on-disk layouts.
        let digp_raw = world
            .store_mut()
            .get(&crate::keys::encode_digp_key(overworld.0, overworld.1))
            .expect("read digp")
            .expect("digp present");
        assert_eq!(digp_raw.len(), 16);
        let nether_digp = world
            .store_mut()
            .get(&crate::keys::encode_digp_key(nether.0, nether.1))
            .expect("read nether digp")
            .expect("nether digp present");
        assert_eq!(nether_digp.len(), 8);
        assert!(
            crate::keys::encode_digp_key(overworld.0, overworld.1).starts_with(ACTOR_DIGEST_PREFIX)
        );
        let actor_db_key = encode_actor_storage_key(zombie_key);
        assert_eq!(actor_db_key.len(), 19);
        assert!(world.store_mut().get(&actor_db_key).unwrap().is_some());

        world
            .store_mut()
            .save_actor_digest_version(overworld.0, overworld.1, 0)
            .expect("save digest version");
        assert_eq!(
            world
                .store_mut()
                .load_actor_digest_version(overworld.0, overworld.1)
                .expect("load digest version"),
            Some(0)
        );
        assert_eq!(
            world
                .store_mut()
                .load_actor_digest_version(nether.0, nether.1)
                .expect("missing digest version"),
            None
        );

        let digest = world
            .store_mut()
            .load_actor_digest(overworld.0, overworld.1)
            .expect("load digest");
        assert_eq!(digest.keys(), &[zombie_key, painting_key]);
        let chunk_actors = world
            .store_mut()
            .load_chunk_actors(overworld.0, overworld.1)
            .expect("load overworld actors");
        assert_eq!(
            chunk_actors.present,
            vec![
                (zombie_key, zombie.clone()),
                (painting_key, painting.clone()),
            ]
        );
        assert!(chunk_actors.missing.is_empty());
        let nether_actors = world
            .store_mut()
            .load_chunk_actors(nether.0, nether.1)
            .expect("load nether actors");
        assert_eq!(nether_actors.present, vec![(piglin_key, piglin.clone())]);

        // Missing digest for an untouched chunk is empty; missing actor record returns None.
        assert_eq!(
            world
                .store_mut()
                .load_actor_digest(ChunkPos::new(9, 9), DimensionId::End)
                .expect("empty digest"),
            ActorDigest::new()
        );
        assert_eq!(
            world
                .store_mut()
                .load_actor_record(ActorStorageKey::from_bytes([9; 8]))
                .expect("missing actor"),
            None
        );

        world.close(true).expect("close actor world");

        let mut reopened = WorldDirectory::open_existing(&root).expect("reopen actor world");
        assert_eq!(
            reopened
                .store_mut()
                .load_actor_digest_version(overworld.0, overworld.1)
                .expect("reload digest version"),
            Some(0)
        );
        let reopened_actors = reopened
            .store_mut()
            .load_chunk_actors(overworld.0, overworld.1)
            .expect("reload overworld actors");
        assert_eq!(
            reopened_actors.present,
            vec![(zombie_key, zombie), (painting_key, painting)]
        );
        assert_eq!(
            reopened
                .store_mut()
                .load_chunk_actors(nether.0, nether.1)
                .expect("reload nether actors")
                .present,
            vec![(piglin_key, piglin)]
        );

        // Removing the zombie updates both digest and record; removing again is false.
        assert!(
            reopened
                .store_mut()
                .remove_actor(overworld.0, overworld.1, zombie_key)
                .expect("remove zombie")
        );
        assert_eq!(
            reopened
                .store_mut()
                .load_actor_record(zombie_key)
                .expect("removed actor"),
            None
        );
        assert!(
            !reopened
                .store_mut()
                .remove_actor(overworld.0, overworld.1, zombie_key)
                .expect("remove missing actor")
        );

        // A digest entry pointing at a missing record is surfaced as missing,
        // not an error; malformed digest/record values are typed errors.
        let mut dangling = reopened
            .store_mut()
            .load_actor_digest(overworld.0, overworld.1)
            .expect("load digest after remove");
        dangling.insert(zombie_key);
        reopened
            .store_mut()
            .save_actor_digest(overworld.0, overworld.1, &dangling)
            .expect("save dangling digest");
        let chunk_actors = reopened
            .store_mut()
            .load_chunk_actors(overworld.0, overworld.1)
            .expect("load dangling chunk actors");
        assert_eq!(chunk_actors.present.len(), 1);
        assert_eq!(chunk_actors.missing, vec![zombie_key]);

        let malformed_chunk = ChunkPos::new(5, 5);
        reopened
            .store_mut()
            .put(
                &crate::keys::encode_digp_key(malformed_chunk, DimensionId::Overworld),
                &[1, 2, 3],
            )
            .expect("put malformed digest");
        assert!(matches!(
            reopened
                .store_mut()
                .load_actor_digest(malformed_chunk, DimensionId::Overworld),
            Err(ActorStoreError::Codec(
                ActorError::DigestLengthNotMultipleOfEight { len: 3 }
            ))
        ));

        let malformed_actor_key = ActorStorageKey::from_bytes([0xAB; 8]);
        reopened
            .store_mut()
            .put(
                &encode_actor_storage_key(malformed_actor_key),
                &[0x0A, 0x00, 0x00],
            )
            .expect("put malformed actor");
        assert!(matches!(
            reopened.store_mut().load_actor_record(malformed_actor_key),
            Err(ActorStoreError::Codec(ActorError::Nbt(_)))
        ));

        reopened.close(true).expect("close reopened actor world");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_chunk_actors_persist_and_merge_with_modern_digest() {
        use bol_nbt::Tag;

        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        let chunk = ChunkPos::new(-4, 7);
        let dimension = DimensionId::End;

        let mut cow = ActorRecord::new();
        cow.insert("UniqueID", Tag::Long(11));
        cow.insert("Identifier", Tag::String("minecraft:cow".to_owned()));
        let mut sheep = ActorRecord::new();
        sheep.insert("UniqueID", Tag::Long(22));
        sheep.insert("Identifier", Tag::String("minecraft:sheep".to_owned()));

        assert!(
            store
                .load_legacy_chunk_actors(chunk, dimension)
                .expect("missing legacy")
                .is_empty()
        );
        store
            .save_legacy_chunk_actors(chunk, dimension, &[cow.clone(), sheep.clone()])
            .expect("save legacy actors");
        let legacy_key = crate::keys::encode_chunk_key(LevelDbKey {
            chunk,
            dimension,
            tag: ChunkKeyTag::Entity as u8,
            subchunk_y: None,
        });
        assert!(store.get(&legacy_key).unwrap().is_some());
        assert_eq!(
            store
                .load_legacy_chunk_actors(chunk, dimension)
                .expect("load legacy"),
            vec![cow.clone(), sheep.clone()]
        );

        // Unified load reports legacy actors alongside modern digest actors.
        let mut zombie = ActorRecord::new();
        zombie.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
        let zombie_key = zombie.stamp_new_actor(101).unwrap();
        store
            .add_actor(chunk, dimension, zombie_key, &zombie)
            .expect("add modern actor");
        let unified = store.load_chunk_actors(chunk, dimension).unwrap();
        assert_eq!(unified.present, vec![(zombie_key, zombie)]);
        assert!(unified.missing.is_empty());
        assert_eq!(unified.legacy, vec![cow, sheep]);

        // Empty save removes the legacy record.
        store
            .save_legacy_chunk_actors(chunk, dimension, &[])
            .expect("delete legacy actors");
        assert_eq!(store.get(&legacy_key).unwrap(), None);
        assert!(
            store
                .load_chunk_actors(chunk, dimension)
                .expect("load unified after delete")
                .legacy
                .is_empty()
        );

        // Malformed legacy payloads are typed codec errors.
        store
            .put(&legacy_key, &[0x0A, 0x00, 0x00])
            .expect("put malformed legacy");
        assert!(matches!(
            store.load_legacy_chunk_actors(chunk, dimension),
            Err(ActorStoreError::Codec(ActorError::Nbt(_)))
        ));
        assert!(matches!(
            store.load_chunk_actors(chunk, dimension),
            Err(ActorStoreError::Codec(ActorError::Nbt(_)))
        ));
    }

    #[test]
    fn full_actor_digest_rejects_add_without_orphan_record() {
        use crate::actors::{
            MAX_ACTOR_DIGEST_BYTES, MAX_ACTOR_DIGEST_ENTRIES, encode_actor_digest,
        };
        use bol_nbt::Tag;

        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        let chunk = ChunkPos::new(3, 4);
        let dimension = DimensionId::Nether;
        let keys: Vec<ActorStorageKey> = (0..MAX_ACTOR_DIGEST_ENTRIES as u64)
            .map(|index| ActorStorageKey::from_bytes(index.to_le_bytes()))
            .collect();
        let raw = encode_actor_digest(&keys).expect("encode full digest");
        assert_eq!(raw.len(), MAX_ACTOR_DIGEST_BYTES);
        let digest = ActorDigest::decode(&raw).expect("decode full digest");
        assert_eq!(digest.len(), MAX_ACTOR_DIGEST_ENTRIES);
        store
            .save_actor_digest(chunk, dimension, &digest)
            .expect("save full digest");

        let extra = ActorStorageKey::from_bytes(u64::MAX.to_le_bytes());
        assert!(!digest.contains(&extra));
        let mut record = ActorRecord::new();
        record.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
        assert!(matches!(
            store.add_actor(chunk, dimension, extra, &record),
            Err(ActorStoreError::Codec(ActorError::DigestTooLarge { len, limit }))
                if len == MAX_ACTOR_DIGEST_BYTES + 8 && limit == MAX_ACTOR_DIGEST_BYTES
        ));
        // No orphan actor record was written, and the digest is unchanged.
        assert_eq!(store.load_actor_record(extra).expect("load extra"), None);
        assert_eq!(
            store
                .load_actor_digest(chunk, dimension)
                .expect("reload digest")
                .len(),
            MAX_ACTOR_DIGEST_ENTRIES
        );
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
    /// End-to-end `IMPL-033` chunk column persistence on disk: version `41`,
    /// `Data3D` with 24 biome sections, signed-Y subchunks (`-4` and `19`),
    /// finalization byte, and block entities roundtrip across flush/close/reopen
    /// and delete cleanly.
    #[test]
    fn full_chunk_column_roundtrips_and_deletes_on_disk() {
        use crate::chunk::{
            CHUNK_VERSION_1_21_40, ChunkColumn, ChunkFinalization, delete_chunk, load_chunk,
            store_chunk,
        };
        use crate::data3d::{BIOME_SECTION_COUNT, BiomeSection, Data3D};
        use crate::subchunk::{PaletteEntry, PalettedStorage, SUBCHUNK_VOLUME, SubChunk};
        use std::collections::BTreeMap;

        let dir = std::env::temp_dir().join(format!(
            "bol-world-chunk-column-disk-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        fn persistent_block(name: &str) -> BTreeMap<String, bol_nbt::Tag> {
            let mut block = BTreeMap::new();
            block.insert("name".into(), bol_nbt::Tag::String(name.into()));
            block.insert("version".into(), bol_nbt::Tag::Int(18_100_000));
            block
        }

        let pos = ChunkPos::new(12, -34);
        let dim = DimensionId::Overworld;
        let mut column = ChunkColumn::new(CHUNK_VERSION_1_21_40, pos, dim).unwrap();
        let mut data3d = Data3D {
            heightmap: [0i16; 256],
            sections: vec![BiomeSection::uniform(1); BIOME_SECTION_COUNT],
        };
        data3d.heightmap[0] = -64;
        data3d.heightmap[255] = 319;
        data3d.sections[23] = BiomeSection::uniform(193);
        column.data3d = Some(data3d);
        column
            .set_subchunk(
                -4,
                SubChunk {
                    version: 9,
                    subchunk_y: Some(-4),
                    layers: vec![PalettedStorage {
                        is_runtime: false,
                        bits_per_block: 0,
                        palette: vec![PaletteEntry::Persistent(persistent_block("minecraft:air"))],
                        indices: vec![0; SUBCHUNK_VOLUME],
                    }],
                },
            )
            .unwrap();
        column
            .set_subchunk(
                19,
                SubChunk {
                    version: 8,
                    subchunk_y: None,
                    layers: vec![PalettedStorage {
                        is_runtime: false,
                        bits_per_block: 0,
                        palette: vec![PaletteEntry::Persistent(persistent_block(
                            "minecraft:stone",
                        ))],
                        indices: vec![0; SUBCHUNK_VOLUME],
                    }],
                },
            )
            .unwrap();
        column.finalization = ChunkFinalization::NeedsPopulation;
        let mut chest = BTreeMap::new();
        chest.insert("id".into(), bol_nbt::Tag::String("minecraft:chest".into()));
        chest.insert("x".into(), bol_nbt::Tag::Int(12));
        column.block_entities = vec![chest];

        {
            let mut store = WorldStore::open_on_disk(&dir, true).expect("create on-disk store");
            store_chunk(&mut store, &column).expect("store column");
            let minus_four_key = encode_chunk_key(LevelDbKey {
                chunk: pos,
                dimension: dim,
                tag: ChunkKeyTag::SubChunkPrefix as u8,
                subchunk_y: Some(-4),
            });
            assert_eq!(*minus_four_key.last().unwrap(), 0xFC);
            assert!(store.get(&minus_four_key).unwrap().is_some());
            store.flush().unwrap();
            store.close(true).unwrap();
        }

        {
            let mut reopened = WorldStore::open_on_disk(&dir, false).expect("reopen store");
            let loaded = load_chunk(&mut reopened, pos, dim)
                .expect("load column")
                .expect("column exists after store");
            assert_eq!(loaded, column);
            assert_eq!(loaded.biome(0, 319, 0), Some(193));
            assert!(delete_chunk(&mut reopened, pos, dim).expect("delete column"));
            assert_eq!(load_chunk(&mut reopened, pos, dim).unwrap(), None);
            reopened.flush().unwrap();
            reopened.close(true).unwrap();
        }

        {
            let mut reopened = WorldStore::open_on_disk(&dir, false).expect("final reopen");
            assert_eq!(load_chunk(&mut reopened, pos, dim).unwrap(), None);
            reopened.close(true).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn actor_with_identifier(identifier: &str) -> ActorRecord {
        let mut record = ActorRecord::new();
        record.insert("Identifier", bol_nbt::Tag::String(identifier.to_owned()));
        record
    }

    #[test]
    fn atomic_write_batch_applies_in_order_and_persists() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        store.put(b"existing", b"old").unwrap();
        store
            .write_batch(&[
                StoreWrite::Put {
                    key: b"a".to_vec(),
                    value: b"1".to_vec(),
                },
                StoreWrite::Put {
                    key: b"b".to_vec(),
                    value: b"2".to_vec(),
                },
                StoreWrite::Put {
                    key: b"b".to_vec(),
                    value: b"3".to_vec(),
                },
                StoreWrite::Put {
                    key: b"c".to_vec(),
                    value: b"4".to_vec(),
                },
                StoreWrite::Delete { key: b"c".to_vec() },
                StoreWrite::Delete {
                    key: b"existing".to_vec(),
                },
            ])
            .unwrap();

        assert_eq!(store.get(b"a").unwrap(), Some(b"1".to_vec()));
        assert_eq!(store.get(b"b").unwrap(), Some(b"3".to_vec()));
        assert_eq!(store.get(b"c").unwrap(), None);
        assert_eq!(store.get(b"existing").unwrap(), None);
        store.write_batch(&[]).unwrap();

        store.flush().unwrap();
        let files = store.files.clone();
        store.close(true).unwrap();
        let mut reopened = WorldStore::reopen_in_memory(files).expect("reopen store");
        assert_eq!(reopened.get(b"a").unwrap(), Some(b"1".to_vec()));
        assert_eq!(reopened.get(b"b").unwrap(), Some(b"3".to_vec()));
        assert_eq!(reopened.get(b"c").unwrap(), None);
        reopened.close(true).unwrap();
    }

    #[test]
    fn bounded_prefix_scan_returns_sorted_entries_and_enforces_caps() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        store.put(b"digpB", b"2").unwrap();
        store.put(b"digpA", b"1").unwrap();
        store.put(b"other", b"x").unwrap();

        let entries = store
            .scan_prefix(b"digp", ScanLimits::new(10, 1024))
            .expect("scan digp prefix");
        assert_eq!(
            entries,
            vec![
                (b"digpA".to_vec(), b"1".to_vec()),
                (b"digpB".to_vec(), b"2".to_vec()),
            ]
        );

        // A scan with no matching keys succeeds even with a zero budget.
        assert!(
            store
                .scan_prefix(b"absent", ScanLimits::new(0, 0))
                .expect("empty scan")
                .is_empty()
        );
        // Both caps reject a would-be truncated scan rather than returning partial data.
        assert!(matches!(
            store.scan_prefix(b"digp", ScanLimits::new(1, 1024)),
            Err(StorageScanError::LimitExceeded {
                max_entries: 1,
                max_bytes: 1024
            })
        ));
        assert!(matches!(
            store.scan_prefix(b"digp", ScanLimits::new(10, 8)),
            Err(StorageScanError::LimitExceeded {
                max_entries: 10,
                max_bytes: 8
            })
        ));
        // Exact byte boundary (2 * (5-byte key + 1-byte value)) succeeds.
        assert_eq!(
            store
                .scan_prefix(b"digp", ScanLimits::new(2, 12))
                .expect("boundary scan")
                .len(),
            2
        );
        store.close(true).unwrap();
    }

    #[test]
    fn add_actor_rejects_unencodable_record_without_touching_digest() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        let chunk = ChunkPos::new(0, 0);
        let key = ActorStorageKey::from_bytes([7; 8]);
        let mut record = ActorRecord::new();
        record.insert(
            "blob",
            bol_nbt::Tag::String("x".repeat(crate::actors::MAX_ACTOR_RECORD_BYTES)),
        );

        // The oversized string is rejected during record encoding (either the
        // string length cap or the record byte cap) before any batch write.
        let error = store
            .add_actor(chunk, DimensionId::Overworld, key, &record)
            .expect_err("oversized actor record must be rejected");
        assert!(
            matches!(error, ActorStoreError::Codec(_)),
            "unexpected: {error:?}"
        );
        assert_eq!(
            store
                .load_actor_digest(chunk, DimensionId::Overworld)
                .expect("digest"),
            ActorDigest::new()
        );
        assert_eq!(store.load_actor_record(key).expect("record"), None);
        store.close(true).unwrap();
    }

    #[test]
    fn actor_orphan_gc_deletes_only_unreferenced_records_after_clean_scan() {
        let mut store = WorldStore::open_in_memory().expect("open in-memory store");
        let zombie_key = ActorStorageKey::from_bytes([1; 8]);
        let painting_key = ActorStorageKey::from_bytes([2; 8]);
        let orphan_key = ActorStorageKey::from_bytes([3; 8]);
        let zombie = actor_with_identifier("minecraft:zombie");
        let painting = actor_with_identifier("minecraft:painting");
        let orphan = actor_with_identifier("minecraft:cow");

        let overworld = (ChunkPos::new(0, 0), DimensionId::Overworld);
        let nether = (ChunkPos::new(1, -2), DimensionId::Nether);
        store
            .add_actor(overworld.0, overworld.1, zombie_key, &zombie)
            .unwrap();
        store
            .add_actor(overworld.0, overworld.1, painting_key, &painting)
            .unwrap();
        // The same storage key referenced by a second chunk digest still counts once.
        store
            .add_actor(nether.0, nether.1, zombie_key, &zombie)
            .unwrap();
        store.save_actor_record(orphan_key, &orphan).unwrap();

        // Malformed prefix keys are preserved and ignored for actor accounting.
        store.put(b"actorprefix", b"keep").unwrap();
        store.put(b"actorprefixshort", b"keep").unwrap();
        store.put(b"digp-not-canonical", b"not-json").unwrap();
        store.put(b"~local_player", b"player").unwrap();

        assert_eq!(
            store
                .collect_orphan_actor_keys(ScanLimits::default())
                .expect("collect orphans"),
            vec![orphan_key]
        );

        // A malformed canonical digest aborts GC without deleting anything.
        let bad_chunk = ChunkPos::new(9, 9);
        store
            .put(
                &encode_digp_key(bad_chunk, DimensionId::Overworld),
                &[1, 2, 3],
            )
            .unwrap();
        assert!(matches!(
            store.gc_orphan_actor_records(ScanLimits::default()),
            Err(StorageScanError::Actor(
                ActorError::DigestLengthNotMultipleOfEight { len: 3 }
            ))
        ));
        assert_eq!(
            store.load_actor_record(orphan_key).expect("orphan kept"),
            Some(orphan.clone())
        );
        store
            .delete(&encode_digp_key(bad_chunk, DimensionId::Overworld))
            .unwrap();

        // Exceeding the cap also aborts without deleting anything.
        assert!(matches!(
            store.gc_orphan_actor_records(ScanLimits::new(1, 1024 * 1024)),
            Err(StorageScanError::LimitExceeded { .. })
        ));
        assert_eq!(
            store.load_actor_record(orphan_key).expect("orphan kept"),
            Some(orphan)
        );

        let report = store
            .gc_orphan_actor_records(ScanLimits::default())
            .expect("gc orphans");
        assert_eq!(report.scanned_digests, 2);
        assert_eq!(report.scanned_actor_records, 3);
        assert_eq!(report.referenced_keys, 2);
        assert_eq!(report.deleted, vec![orphan_key]);

        assert_eq!(store.load_actor_record(orphan_key).unwrap(), None);
        assert_eq!(
            store.load_actor_record(zombie_key).unwrap(),
            Some(zombie.clone())
        );
        assert_eq!(
            store.load_actor_record(painting_key).unwrap(),
            Some(painting)
        );
        assert_eq!(store.get(b"actorprefix").unwrap(), Some(b"keep".to_vec()));
        assert_eq!(
            store.get(b"actorprefixshort").unwrap(),
            Some(b"keep".to_vec())
        );
        assert_eq!(
            store.get(b"digp-not-canonical").unwrap(),
            Some(b"not-json".to_vec())
        );
        assert_eq!(
            store.get(b"~local_player").unwrap(),
            Some(b"player".to_vec())
        );

        let second = store
            .gc_orphan_actor_records(ScanLimits::default())
            .expect("second gc");
        assert!(second.deleted.is_empty());
        assert_eq!(second.scanned_digests, 2);
        assert_eq!(second.scanned_actor_records, 2);
        assert_eq!(second.referenced_keys, 2);
        store.close(true).unwrap();
    }
}
