//! Bedrock Edition `level.dat` header and Little-Endian NBT root compound codec.
//!
//! Verified against pinned `pmmp/PocketMine-MP@5.44.3`
//! (`src/world/format/io/data/BedrockWorldData.php` +
//! `src/data/bedrock/WorldDataVersions.php`):
//! - `WorldDataVersions::STORAGE = 10`, and `BedrockWorldData::generate`/`save`
//!   write `Binary::writeLInt(CURRENT_STORAGE_VERSION) . Binary::writeLInt(strlen($nbt)) . $nbt`.
//! - `load()` rejects files `<= 8` bytes, reads the uncompressed Disk Little-Endian
//!   NBT root compound from offset `8`, and validates the inline `StorageVersion` /
//!   `NetworkVersion` tags.
//!
//! Wire layout (`1.20`–`1.21.51`):
//! - bytes `0..4`: `format_version: i32 LE` (`10` for modern Bedrock);
//! - bytes `4..8`: `nbt_length: i32 LE` (exact byte length of the following NBT payload);
//! - bytes `8..8+nbt_length`: uncompressed Little-Endian NBT root `TAG_Compound`.

use bol_codec::{ByteReader, ByteWriter, CodecError};
use bol_core::{PROTOCOL_VERSION_766, TargetVersion};
use bol_nbt::{
    DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_disk_compound,
};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Canonical Bedrock world metadata file name.
pub const LEVEL_DAT_FILE_NAME: &str = "level.dat";

/// Modern Bedrock `level.dat` storage version (`WorldDataVersions::STORAGE`).
pub const LEVEL_DAT_VERSION_MODERN: i32 = 10;

/// Size of the `level.dat` header (`format_version: i32 LE`, `nbt_length: i32 LE`).
pub const LEVEL_DAT_HEADER_LEN: usize = 8;

/// Maximum accepted `level.dat` NBT payload size (`16 MiB`).
pub const MAX_LEVEL_DAT_BYTES: usize = 16 * 1024 * 1024;

/// Maximum accepted `level.dat` file size (`8`-byte header + [`MAX_LEVEL_DAT_BYTES`]).
pub const MAX_LEVEL_DAT_FILE_BYTES: usize = LEVEL_DAT_HEADER_LEN + MAX_LEVEL_DAT_BYTES;

/// Highest inline `NetworkVersion` supported by this client (`protocol 766`).
pub const LEVEL_DAT_NETWORK_VERSION_MODERN: i32 = PROTOCOL_VERSION_766;

/// Legacy Bedrock `Generator` tag value for limited worlds (`GENERATOR_LIMITED`).
pub const GENERATOR_LIMITED: i32 = 0;

/// Legacy Bedrock `Generator` tag value for infinite worlds (`GENERATOR_INFINITE`).
pub const GENERATOR_INFINITE: i32 = 1;

/// Legacy Bedrock `Generator` tag value for flat worlds (`GENERATOR_FLAT`).
pub const GENERATOR_FLAT: i32 = 2;

/// Supported Bedrock world generators for [`WorldCreationOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldGenerator {
    /// Standard infinite terrain generator (`Generator = 1`, `generatorName = "normal"`).
    Infinite,
    /// Superflat generator (`Generator = 2`, `generatorName = "flat"`).
    Flat,
}

impl WorldGenerator {
    /// Returns the legacy integer stored in the `Generator` tag.
    #[must_use]
    pub const fn legacy_id(self) -> i32 {
        match self {
            Self::Infinite => GENERATOR_INFINITE,
            Self::Flat => GENERATOR_FLAT,
        }
    }

    /// Returns the generator name stored in the `generatorName` tag.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Infinite => "normal",
            Self::Flat => "flat",
        }
    }
}

/// Options controlling [`LevelDat::new_world`] metadata generation.
///
/// Defaults mirror pinned `pmmp/PocketMine-MP@5.44.3` `WorldCreationOptions` /
/// `BedrockWorldData::generate`: difficulty `2`, infinite generator, spawn
/// `(256, 70, 256)`, and `lastOpenedWithVersion` for the selected target version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldCreationOptions {
    /// World display name stored in `LevelName`.
    pub level_name: String,
    /// 64-bit world seed stored in `RandomSeed`.
    pub seed: i64,
    /// Difficulty (`0` peaceful .. `3` hard); default `2` (normal).
    pub difficulty: i32,
    /// Generator kind; default [`WorldGenerator::Infinite`].
    pub generator: WorldGenerator,
    /// Generator preset string stored in `generatorOptions` (empty by default).
    pub generator_options: String,
    /// Spawn coordinates stored in `SpawnX` / `SpawnY` / `SpawnZ`.
    pub spawn: [i32; 3],
    /// Unix timestamp stored in `LastPlayed`.
    pub last_played: i64,
    /// Target Bedrock version for `lastOpenedWithVersion`.
    pub target: TargetVersion,
}

impl WorldCreationOptions {
    /// Creates options for a world named `level_name` with the given `seed`
    /// and default PMMP-compatible values.
    #[must_use]
    pub fn new(level_name: impl Into<String>, seed: i64) -> Self {
        Self {
            level_name: level_name.into(),
            seed,
            difficulty: 2,
            generator: WorldGenerator::Infinite,
            generator_options: String::new(),
            spawn: [256, 70, 256],
            last_played: unix_timestamp_now(),
            target: TargetVersion::PRIMARY,
        }
    }

    /// Sets the difficulty.
    #[must_use]
    pub fn with_difficulty(mut self, difficulty: i32) -> Self {
        self.difficulty = difficulty;
        self
    }

    /// Sets the generator kind.
    #[must_use]
    pub fn with_generator(mut self, generator: WorldGenerator) -> Self {
        self.generator = generator;
        self
    }

    /// Sets the generator options preset string.
    #[must_use]
    pub fn with_generator_options(mut self, generator_options: impl Into<String>) -> Self {
        self.generator_options = generator_options.into();
        self
    }

    /// Sets the spawn coordinates.
    #[must_use]
    pub fn with_spawn(mut self, spawn: [i32; 3]) -> Self {
        self.spawn = spawn;
        self
    }

    /// Sets the `LastPlayed` timestamp (Unix seconds).
    #[must_use]
    pub fn with_last_played(mut self, last_played: i64) -> Self {
        self.last_played = last_played;
        self
    }

    /// Sets the target Bedrock version for `lastOpenedWithVersion`.
    #[must_use]
    pub fn with_target(mut self, target: TargetVersion) -> Self {
        self.target = target;
        self
    }
}

/// Returns the `lastOpenedWithVersion` list for a target Bedrock version.
#[must_use]
pub const fn target_version_array(target: TargetVersion) -> [i32; 5] {
    match target {
        TargetVersion::V1_21_51 => [1, 21, 51, 0, 0],
        TargetVersion::V1_21_50 => [1, 21, 50, 0, 0],
    }
}

fn unix_timestamp_now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Errors produced when decoding or encoding `level.dat` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelDatError {
    /// Underlying byte codec error.
    Codec(CodecError),
    /// Underlying NBT error.
    Nbt(NbtError),
    /// File shorter than the 8-byte header.
    TruncatedHeader,
    /// Header declares an empty NBT payload (invalid: a root compound needs at least 3 bytes).
    EmptyPayload,
    /// Header declares a negative length, or a length that does not match the remaining bytes.
    LengthMismatch {
        /// Length stored in header bytes `4..8` (or derived length on encode).
        declared: i32,
        /// Actual bytes remaining after the header (or encoded payload size).
        actual: usize,
    },
    /// Payload exceeds the 16 MiB cap (on decode: declared length; on encode: encoded payload size).
    PayloadTooLarge {
        /// Payload length in bytes.
        len: usize,
        /// Maximum accepted payload length ([`MAX_LEVEL_DAT_BYTES`]).
        limit: usize,
    },
    /// Unexpected trailing bytes after the root NBT compound inside the declared payload length.
    TrailingBytes(usize),
    /// Required inline world metadata tag is missing or has the wrong NBT type.
    MissingRequiredTag(&'static str),
    /// Inline `StorageVersion` is newer than this implementation supports.
    UnsupportedStorageVersion {
        /// Value found in `level.dat`.
        found: i32,
        /// Highest supported storage version.
        supported: i32,
    },
    /// Inline `NetworkVersion` is newer than this target supports.
    UnsupportedNetworkVersion {
        /// Value found in `level.dat`.
        found: i32,
        /// Highest supported network version.
        supported: i32,
    },
}

impl From<CodecError> for LevelDatError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl From<NbtError> for LevelDatError {
    fn from(value: NbtError) -> Self {
        Self::Nbt(value)
    }
}

impl fmt::Display for LevelDatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::Nbt(e) => write!(f, "NBT error: {e}"),
            Self::TruncatedHeader => f.write_str("level.dat shorter than 8-byte header"),
            Self::EmptyPayload => f.write_str("level.dat has an empty NBT payload"),
            Self::LengthMismatch { declared, actual } => {
                write!(
                    f,
                    "level.dat nbt_length mismatch: header={declared}, actual={actual}"
                )
            }
            Self::PayloadTooLarge { len, limit } => {
                write!(
                    f,
                    "level.dat payload too large: {len} bytes (limit {limit})"
                )
            }
            Self::TrailingBytes(n) => write!(f, "level.dat has {n} trailing bytes"),
            Self::MissingRequiredTag(tag) => write!(f, "level.dat is missing {tag} tag"),
            Self::UnsupportedStorageVersion { found, supported } => write!(
                f,
                "level.dat storage version {found} is newer than supported {supported}"
            ),
            Self::UnsupportedNetworkVersion { found, supported } => write!(
                f,
                "level.dat network version {found} is newer than supported {supported}"
            ),
        }
    }
}

impl std::error::Error for LevelDatError {}

/// Errors from reading or writing a `level.dat` file.
#[derive(Debug)]
pub enum LevelDatFileError {
    /// Filesystem I/O error.
    Io(io::Error),
    /// The rename succeeded but syncing the containing directory failed.
    /// The new file is visible. Its persistence across a crash is uncertain.
    DirectorySync(io::Error),
    /// A failed write also left a temporary file that could not be removed.
    Cleanup {
        /// Failure of the original write or rename.
        operation: io::Error,
        /// Failure removing the unpublished file.
        cleanup: io::Error,
    },
    /// Bounded `level.dat` codec error.
    Codec(LevelDatError),
    /// File on disk exceeds [`MAX_LEVEL_DAT_FILE_BYTES`].
    TooLarge {
        /// Observed file size in bytes.
        len: u64,
        /// Maximum accepted file size ([`MAX_LEVEL_DAT_FILE_BYTES`]).
        limit: usize,
    },
}

impl fmt::Display for LevelDatFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "level.dat I/O error: {e}"),
            Self::DirectorySync(e) => {
                write!(f, "level.dat was replaced but directory sync failed: {e}")
            }
            Self::Cleanup { operation, cleanup } => write!(
                f,
                "level.dat write failed: {operation}; temporary file cleanup failed: {cleanup}"
            ),
            Self::Codec(e) => write!(f, "level.dat codec error: {e}"),
            Self::TooLarge { len, limit } => {
                write!(f, "level.dat file too large: {len} bytes (limit {limit})")
            }
        }
    }
}

impl std::error::Error for LevelDatFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) | Self::DirectorySync(e) => Some(e),
            Self::Cleanup { operation, .. } => Some(operation),
            Self::Codec(e) => Some(e),
            Self::TooLarge { .. } => None,
        }
    }
}

impl From<io::Error> for LevelDatFileError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<LevelDatError> for LevelDatFileError {
    fn from(value: LevelDatError) -> Self {
        Self::Codec(value)
    }
}

/// Parsed Bedrock `level.dat` metadata file.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelDat {
    /// Header format/storage version (typically [`LEVEL_DAT_VERSION_MODERN`] = `10`).
    pub format_version: i32,
    /// Root NBT compound fields.
    pub data: BTreeMap<String, Tag>,
}

impl LevelDat {
    /// Decodes a `level.dat` byte buffer, enforcing the bounded header and exact length.
    pub fn decode(bytes: &[u8]) -> Result<Self, LevelDatError> {
        if bytes.len() < LEVEL_DAT_HEADER_LEN {
            return Err(LevelDatError::TruncatedHeader);
        }
        let mut r = ByteReader::new(bytes);
        let format_version = r.read_i32_le()?;
        let declared = r.read_i32_le()?;
        let actual = r.remaining();
        if declared < 0 {
            return Err(LevelDatError::LengthMismatch { declared, actual });
        }
        let declared_usize = declared as usize;
        if declared_usize > MAX_LEVEL_DAT_BYTES {
            return Err(LevelDatError::PayloadTooLarge {
                len: declared_usize,
                limit: MAX_LEVEL_DAT_BYTES,
            });
        }
        if declared_usize != actual {
            return Err(LevelDatError::LengthMismatch { declared, actual });
        }
        if declared_usize == 0 {
            return Err(LevelDatError::EmptyPayload);
        }
        let (_, root) = read_named_root(&mut r, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
        let data = match root {
            Tag::Compound(map) => map,
            other => return Err(NbtError::ExpectedCompoundRoot(other.id()).into()),
        };
        if !r.is_empty() {
            return Err(LevelDatError::TrailingBytes(r.remaining()));
        }
        Ok(Self {
            format_version,
            data,
        })
    }

    /// Encodes this `level.dat` file with its bounded 8-byte LE header.
    pub fn encode(&self) -> Result<Vec<u8>, LevelDatError> {
        let mut nbt = ByteWriter::new();
        write_disk_compound(&mut nbt, &self.data, MAX_LEVEL_DAT_BYTES).map_err(
            |err| match err {
                NbtError::OutputTooLarge { len, limit } => {
                    LevelDatError::PayloadTooLarge { len, limit }
                }
                other => LevelDatError::Nbt(other),
            },
        )?;
        let nbt_len = i32::try_from(nbt.len()).map_err(|_| LevelDatError::PayloadTooLarge {
            len: nbt.len(),
            limit: MAX_LEVEL_DAT_BYTES,
        })?;
        let mut out = ByteWriter::with_capacity(LEVEL_DAT_HEADER_LEN + nbt.len());
        out.write_i32_le(self.format_version);
        out.write_i32_le(nbt_len);
        out.write_bytes(nbt.as_bytes());
        Ok(out.into_bytes())
    }

    /// Reads and decodes a `level.dat` file with a hard file-size cap before loading.
    pub fn read_from_file(path: impl AsRef<Path>) -> Result<Self, LevelDatFileError> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if metadata.len() > MAX_LEVEL_DAT_FILE_BYTES as u64 {
            return Err(LevelDatFileError::TooLarge {
                len: metadata.len(),
                limit: MAX_LEVEL_DAT_FILE_BYTES,
            });
        }
        let initial = metadata.len() as usize;
        let mut bytes = Vec::with_capacity(initial);
        let max_read = (MAX_LEVEL_DAT_FILE_BYTES as u64).saturating_add(1);
        let mut limited = file.take(max_read);
        limited.read_to_end(&mut bytes)?;
        if bytes.len() > MAX_LEVEL_DAT_FILE_BYTES {
            return Err(LevelDatFileError::TooLarge {
                len: bytes.len() as u64,
                limit: MAX_LEVEL_DAT_FILE_BYTES,
            });
        }
        Self::decode(&bytes).map_err(LevelDatFileError::Codec)
    }

    /// Syncs a private temporary file, atomically replaces the destination and
    /// syncs its parent. Only [`LevelDatFileError::DirectorySync`] means that
    /// the new metadata is already visible despite an error. Use a trusted
    /// directory with a single writer. Existing symlinks are rejected.
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> Result<(), LevelDatFileError> {
        let bytes = self.encode()?;
        write_file_atomic(path.as_ref(), &bytes, File::sync_all)
    }

    /// Builds a new modern-world metadata root matching pinned PMMP
    /// `BedrockWorldData::generate` fields and defaults.
    #[must_use]
    pub fn new_world(options: &WorldCreationOptions) -> Self {
        let mut data = BTreeMap::new();
        data.insert("DayCycleStopTime".to_owned(), Tag::Int(-1));
        data.insert("Difficulty".to_owned(), Tag::Int(options.difficulty));
        data.insert("ForceGameType".to_owned(), Tag::Byte(0));
        data.insert("GameType".to_owned(), Tag::Int(0));
        data.insert(
            "Generator".to_owned(),
            Tag::Int(options.generator.legacy_id()),
        );
        data.insert("LastPlayed".to_owned(), Tag::Long(options.last_played));
        data.insert(
            "LevelName".to_owned(),
            Tag::String(options.level_name.clone()),
        );
        data.insert(
            "NetworkVersion".to_owned(),
            Tag::Int(LEVEL_DAT_NETWORK_VERSION_MODERN),
        );
        data.insert("RandomSeed".to_owned(), Tag::Long(options.seed));
        data.insert("SpawnX".to_owned(), Tag::Int(options.spawn[0]));
        data.insert("SpawnY".to_owned(), Tag::Int(options.spawn[1]));
        data.insert("SpawnZ".to_owned(), Tag::Int(options.spawn[2]));
        data.insert(
            "StorageVersion".to_owned(),
            Tag::Int(LEVEL_DAT_VERSION_MODERN),
        );
        data.insert("Time".to_owned(), Tag::Long(0));
        data.insert("commandsEnabled".to_owned(), Tag::Byte(1));
        data.insert("eduLevel".to_owned(), Tag::Byte(0));
        data.insert("falldamage".to_owned(), Tag::Byte(1));
        data.insert("firedamage".to_owned(), Tag::Byte(1));
        data.insert(
            "generatorName".to_owned(),
            Tag::String(options.generator.name().to_owned()),
        );
        data.insert(
            "generatorOptions".to_owned(),
            Tag::String(options.generator_options.clone()),
        );
        data.insert("hasBeenLoadedInCreative".to_owned(), Tag::Byte(1));
        data.insert("immutableWorld".to_owned(), Tag::Byte(0));
        data.insert(
            "lastOpenedWithVersion".to_owned(),
            Tag::List(
                target_version_array(options.target)
                    .into_iter()
                    .map(Tag::Int)
                    .collect(),
            ),
        );
        data.insert("lightningLevel".to_owned(), Tag::Float(0.0));
        data.insert("lightningTime".to_owned(), Tag::Int(0));
        data.insert("pvp".to_owned(), Tag::Byte(1));
        data.insert("rainLevel".to_owned(), Tag::Float(0.0));
        data.insert("rainTime".to_owned(), Tag::Int(0));
        data.insert("spawnMobs".to_owned(), Tag::Byte(1));
        data.insert("texturePacksRequired".to_owned(), Tag::Byte(0));
        Self {
            format_version: LEVEL_DAT_VERSION_MODERN,
            data,
        }
    }

    /// Validates the inline tags required by Bedrock/PMMP world loading.
    ///
    /// Requires `StorageVersion` and `NetworkVersion` integers and rejects values
    /// greater than [`LEVEL_DAT_VERSION_MODERN`] / [`LEVEL_DAT_NETWORK_VERSION_MODERN`].
    /// Older versions are accepted so legacy worlds remain loadable.
    pub fn validate_world_metadata(&self) -> Result<(), LevelDatError> {
        let storage = self
            .storage_version()
            .ok_or(LevelDatError::MissingRequiredTag("StorageVersion"))?;
        if storage > LEVEL_DAT_VERSION_MODERN {
            return Err(LevelDatError::UnsupportedStorageVersion {
                found: storage,
                supported: LEVEL_DAT_VERSION_MODERN,
            });
        }
        let network = self
            .network_version()
            .ok_or(LevelDatError::MissingRequiredTag("NetworkVersion"))?;
        if network > LEVEL_DAT_NETWORK_VERSION_MODERN {
            return Err(LevelDatError::UnsupportedNetworkVersion {
                found: network,
                supported: LEVEL_DAT_NETWORK_VERSION_MODERN,
            });
        }
        Ok(())
    }

    /// Refreshes save-time version tags (`StorageVersion`, `NetworkVersion`,
    /// `lastOpenedWithVersion`) as pinned PMMP `BedrockWorldData::save` does.
    pub fn mark_saved(&mut self, target: TargetVersion) {
        self.data.insert(
            "NetworkVersion".to_owned(),
            Tag::Int(LEVEL_DAT_NETWORK_VERSION_MODERN),
        );
        self.data.insert(
            "StorageVersion".to_owned(),
            Tag::Int(LEVEL_DAT_VERSION_MODERN),
        );
        self.data.insert(
            "lastOpenedWithVersion".to_owned(),
            Tag::List(
                target_version_array(target)
                    .into_iter()
                    .map(Tag::Int)
                    .collect(),
            ),
        );
    }

    /// Returns the world display name (`"LevelName"`), if present.
    #[must_use]
    pub fn level_name(&self) -> Option<&str> {
        match self.data.get("LevelName") {
            Some(Tag::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the inline storage version (`"StorageVersion"`), if present.
    #[must_use]
    pub fn storage_version(&self) -> Option<i32> {
        match self.data.get("StorageVersion") {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the inline network/protocol version (`"NetworkVersion"`), if present.
    #[must_use]
    pub fn network_version(&self) -> Option<i32> {
        match self.data.get("NetworkVersion") {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the default game type (`"GameType"`), if present.
    #[must_use]
    pub fn game_type(&self) -> Option<i32> {
        match self.data.get("GameType") {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the difficulty (`"Difficulty"`), if present.
    #[must_use]
    pub fn difficulty(&self) -> Option<i32> {
        match self.data.get("Difficulty") {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the world generator ID (`"Generator"`), if present.
    #[must_use]
    pub fn generator(&self) -> Option<i32> {
        match self.data.get("Generator") {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the world seed (`"RandomSeed"`), if present.
    #[must_use]
    pub fn random_seed(&self) -> Option<i64> {
        match self.data.get("RandomSeed") {
            Some(Tag::Long(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the spawn position (`SpawnX`, `SpawnY`, `SpawnZ`), if all three are present.
    #[must_use]
    pub fn spawn_position(&self) -> Option<[i32; 3]> {
        match (
            self.data.get("SpawnX"),
            self.data.get("SpawnY"),
            self.data.get("SpawnZ"),
        ) {
            (Some(Tag::Int(x)), Some(Tag::Int(y)), Some(Tag::Int(z))) => Some([*x, *y, *z]),
            _ => None,
        }
    }

    /// Returns world time (`"Time"`), accepting modern `Long` or legacy `Int`.
    #[must_use]
    pub fn time(&self) -> Option<i64> {
        match self.data.get("Time") {
            Some(Tag::Long(v)) => Some(*v),
            Some(Tag::Int(v)) => Some(i64::from(*v)),
            _ => None,
        }
    }

    /// Returns the last played timestamp (`"LastPlayed"`), if present.
    #[must_use]
    pub fn last_played(&self) -> Option<i64> {
        match self.data.get("LastPlayed") {
            Some(Tag::Long(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the generator name (`"generatorName"`), if present.
    #[must_use]
    pub fn generator_name(&self) -> Option<&str> {
        match self.data.get("generatorName") {
            Some(Tag::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the generator options (`"generatorOptions"`), if present.
    #[must_use]
    pub fn generator_options(&self) -> Option<&str> {
        match self.data.get("generatorOptions") {
            Some(Tag::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the `lastOpenedWithVersion` integer list, if present and all-int.
    #[must_use]
    pub fn last_opened_with_version(&self) -> Option<Vec<i32>> {
        match self.data.get("lastOpenedWithVersion") {
            Some(Tag::List(items)) => items
                .iter()
                .map(|tag| match tag {
                    Tag::Int(v) => Some(*v),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_file_atomic(
    path: &Path,
    bytes: &[u8],
    sync_directory: impl FnOnce(&File) -> io::Result<()>,
) -> Result<(), LevelDatFileError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "level.dat path has no file name",
        )
    })?;

    // Open before publication so an inaccessible directory fails early.
    let directory = File::open(parent)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "level.dat destination must be a regular file",
            )
            .into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    let mut temporary = None;
    for _ in 0..16 {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut name = std::ffi::OsString::from(".");
        name.push(file_name);
        name.push(format!(".tmp-{}-{sequence}", std::process::id()));
        let candidate = parent.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => {
                temporary = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    let Some((temp, mut file)) = temporary else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary level.dat file",
        )
        .into());
    };

    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(operation) = write_result.and_then(|()| fs::rename(&temp, path)) {
        return match fs::remove_file(&temp) {
            Ok(()) => Err(operation.into()),
            Err(cleanup) => Err(LevelDatFileError::Cleanup { operation, cleanup }),
        };
    }
    sync_directory(&directory).map_err(LevelDatFileError::DirectorySync)
}
