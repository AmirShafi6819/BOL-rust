//! Bedrock Edition `level.dat` header and Little-Endian NBT root compound codec.
//!
//! Wire layout (`1.20`–`1.21.51`):
//! - Bytes `0..4`: `format_version: i32 LE` (`10` for modern Bedrock).
//! - Bytes `4..8`: `nbt_length: i32 LE` (exact byte length of the following NBT payload).
//! - Bytes `8..8+nbt_length`: uncompressed Little-Endian NBT root `TAG_Compound`.

use bol_codec::{ByteReader, ByteWriter, CodecError};
use bol_nbt::{DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_named_root};
use std::collections::BTreeMap;
use std::fmt;

/// Modern Bedrock `level.dat` format/storage version (`10`).
pub const LEVEL_DAT_VERSION_MODERN: i32 = 10;

/// Maximum accepted `level.dat` NBT payload size (`16 MiB`).
pub const MAX_LEVEL_DAT_BYTES: usize = 16 * 1024 * 1024;

/// Errors produced when decoding or encoding `level.dat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelDatError {
    /// Underlying codec error.
    Codec(CodecError),
    /// Underlying NBT error.
    Nbt(NbtError),
    /// File shorter than the 8-byte header.
    TruncatedHeader,
    /// Declared `nbt_length` is negative, exceeds [`MAX_LEVEL_DAT_BYTES`], or mismatches payload size.
    LengthMismatch {
        /// Length stored in header.
        declared: i32,
        /// Actual bytes remaining after header.
        actual: usize,
    },
    /// Unexpected trailing bytes after the root NBT compound.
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
            Self::LengthMismatch { declared, actual } => {
                write!(
                    f,
                    "level.dat nbt_length mismatch: header={declared}, actual={actual}"
                )
            }
            Self::TrailingBytes(n) => write!(f, "level.dat has {n} trailing bytes"),
        }
    }
}

impl std::error::Error for LevelDatError {}

/// Parsed Bedrock `level.dat` metadata file.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelDat {
    /// Header format version (typically [`LEVEL_DAT_VERSION_MODERN`] = `10`).
    pub format_version: i32,
    /// Root NBT compound fields.
    pub data: BTreeMap<String, Tag>,
}

impl LevelDat {
    /// Decodes a `level.dat` byte buffer, validating the 8-byte header and exact length.
    pub fn decode(bytes: &[u8]) -> Result<Self, LevelDatError> {
        if bytes.len() < 8 {
            return Err(LevelDatError::TruncatedHeader);
        }
        let mut r = ByteReader::new(bytes);
        let format_version = r.read_i32_le()?;
        let declared = r.read_i32_le()?;
        let actual = r.remaining();
        if declared < 0 || declared as usize > MAX_LEVEL_DAT_BYTES || declared as usize != actual {
            return Err(LevelDatError::LengthMismatch { declared, actual });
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

    /// Encodes this `level.dat` file with its 8-byte LE header.
    pub fn encode(&self) -> Result<Vec<u8>, LevelDatError> {
        let mut nbt = ByteWriter::new();
        write_named_root(
            &mut nbt,
            "",
            &Tag::Compound(self.data.clone()),
            NbtEncoding::LittleEndian,
        );
        let nbt_len = i32::try_from(nbt.len()).map_err(|_| LevelDatError::LengthMismatch {
            declared: -1,
            actual: nbt.len(),
        })?;
        if nbt.len() > MAX_LEVEL_DAT_BYTES {
            return Err(LevelDatError::LengthMismatch {
                declared: nbt_len,
                actual: nbt.len(),
            });
        }
        let mut out = ByteWriter::with_capacity(8 + nbt.len());
        out.write_i32_le(self.format_version);
        out.write_i32_le(nbt_len);
        out.write_bytes(nbt.as_bytes());
        Ok(out.into_bytes())
    }

    /// Returns the world display name (`"LevelName"`), if present.
    #[must_use]
    pub fn level_name(&self) -> Option<&str> {
        match self.data.get("LevelName") {
            Some(Tag::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the storage version (`"StorageVersion"`), if present.
    #[must_use]
    pub fn storage_version(&self) -> Option<i32> {
        match self.data.get("StorageVersion") {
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
}
