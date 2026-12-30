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
use bol_nbt::{DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_named_root};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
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
        }
    }
}

impl std::error::Error for LevelDatError {}

/// Errors from reading or writing a `level.dat` file.
#[derive(Debug)]
pub enum LevelDatFileError {
    /// Filesystem I/O error.
    Io(io::Error),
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
            Self::Io(e) => Some(e),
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
        write_named_root(
            &mut nbt,
            "",
            &Tag::Compound(self.data.clone()),
            NbtEncoding::LittleEndian,
        );
        if nbt.len() > MAX_LEVEL_DAT_BYTES {
            return Err(LevelDatError::PayloadTooLarge {
                len: nbt.len(),
                limit: MAX_LEVEL_DAT_BYTES,
            });
        }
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

    /// Encodes and atomically writes this `level.dat` (same-directory temp file + rename).
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> Result<(), LevelDatFileError> {
        let bytes = self.encode()?;
        write_file_atomic(path.as_ref(), &bytes)?;
        Ok(())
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

fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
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

    let mut temp_path = None;
    let mut temp_file = None;
    for _ in 0..16 {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut name = std::ffi::OsString::from(".");
        name.push(file_name);
        name.push(format!(".tmp-{}-{sequence}", std::process::id()));
        let candidate = parent.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                temp_path = Some(candidate);
                temp_file = Some(file);
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    let (Some(temp), Some(mut file)) = (temp_path, temp_file) else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary level.dat file",
        ));
    };

    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(())
}
