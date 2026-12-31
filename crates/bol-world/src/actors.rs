//! Modern Bedrock actor storage (`IMPL-031`): chunk `digp` digests and global
//! `actorprefix` records introduced in 1.18.30.
//!
//! Format verified against Microsoft Learn "Actor Storage in Minecraft -
//! Bedrock Edition" and the `bedrock-crustaceans/bedrock-rs` level actor
//! module (corpus-pinned formulas):
//!
//! - A `digp<Chunk Key>` record value is a flat, unprefixed array of 8-byte
//!   actor storage keys (length must be a multiple of 8).
//! - Each key names a global `actorprefix<8-byte key>` record whose value is
//!   one uncompressed Disk Little-Endian NBT compound.
//! - The 8-byte storage key is derived from the actor's `UniqueID` Long with
//!   one of two corpus-proven formulas selected by the presence of an
//!   `internalComponents` compound in the record; a record carrying an
//!   embedded `internalComponents.EntityStorageKeyComponent.StorageKey` string
//!   of exactly 8 bytes uses those bytes verbatim.
//! - The optional `0x41` chunk key (`ActorDigestVersion`) record is exactly
//!   one byte stamping the digest-scheme revision.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bol_codec::{ByteReader, ByteWriter};
use bol_nbt::{
    DEFAULT_MAX_DEPTH, NbtEncoding, NbtError, Tag, read_named_root, write_disk_compound,
};

/// ASCII prefix of global actor record keys (`actorprefix<key>`).
pub const ACTOR_PREFIX: &[u8] = b"actorprefix";

/// ASCII prefix of chunk actor digest keys (`digp<chunk key>`).
pub const ACTOR_DIGEST_PREFIX: &[u8] = b"digp";

/// Fixed byte length of an actor storage key (digest entry / record key suffix).
pub const ACTOR_STORAGE_KEY_LEN: usize = 8;

/// Chunk key tag byte for the digest-scheme revision record (`0x41`).
pub const ACTOR_DIGEST_VERSION_TAG: u8 = 0x41;

/// Maximum accepted `digp` value size (`512 KiB` -> `65,536` entries).
pub const MAX_ACTOR_DIGEST_BYTES: usize = 512 * 1024;

/// Maximum number of entries in one `digp` digest.
pub const MAX_ACTOR_DIGEST_ENTRIES: usize = MAX_ACTOR_DIGEST_BYTES / ACTOR_STORAGE_KEY_LEN;

/// Maximum accepted uncompressed actor record NBT payload size (`16 MiB`).
pub const MAX_ACTOR_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// Maximum accepted legacy inline chunk `0x32` entity payload size (`16 MiB`).
pub const MAX_LEGACY_ENTITY_BYTES: usize = MAX_ACTOR_RECORD_BYTES;

/// Eight-byte actor storage key: one entry of a `digp` digest and the suffix
/// of the `actorprefix` record key it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorStorageKey([u8; ACTOR_STORAGE_KEY_LEN]);

impl ActorStorageKey {
    /// Wraps 8 raw storage-key bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; ACTOR_STORAGE_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Returns the raw 8 storage-key bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; ACTOR_STORAGE_KEY_LEN] {
        &self.0
    }

    /// Returns the raw 8 storage-key bytes by value.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; ACTOR_STORAGE_KEY_LEN] {
        self.0
    }

    /// Parses exactly 8 bytes as a storage key, returning `None` otherwise.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let array: [u8; ACTOR_STORAGE_KEY_LEN] = bytes.try_into().ok()?;
        Some(Self(array))
    }
}

/// Derives the 8-byte storage key for an actor `UniqueID`.
///
/// Two corpus-proven formulas (7,712/7,712 real records in the pinned
/// `bedrock-rs` corpus):
/// - `has_internal_components == true`: `BE32(-(unique_id >> 32)) ++
///   BE32(unique_id as i32)` (the session half negated big-endian, then the
///   low 32 bits big-endian).
/// - `has_internal_components == false`: `LE64((unique_id as i32) as u32 as
///   u64)` (low 32 bits zero-extended, little-endian; observed on records
///   without `internalComponents`, e.g. some paintings).
///
/// Never panics for any `i64`; `i32::MIN` session halves wrap via the final
/// `as i32` cast.
#[must_use]
pub fn derive_actor_storage_key(unique_id: i64, has_internal_components: bool) -> ActorStorageKey {
    let low = unique_id as i32;
    if has_internal_components {
        let session = (-(unique_id >> 32)) as i32;
        let mut out = [0u8; ACTOR_STORAGE_KEY_LEN];
        out[..4].copy_from_slice(&session.to_be_bytes());
        out[4..].copy_from_slice(&low.to_be_bytes());
        ActorStorageKey(out)
    } else {
        ActorStorageKey(u64::from(low as u32).to_le_bytes())
    }
}

/// Encodes an `actorprefix` LevelDB key (`b"actorprefix"` + 8 key bytes).
#[must_use]
pub fn encode_actor_storage_key(key: ActorStorageKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(ACTOR_PREFIX.len() + ACTOR_STORAGE_KEY_LEN);
    out.extend_from_slice(ACTOR_PREFIX);
    out.extend_from_slice(&key.0);
    out
}

/// Parses an `actorprefix` LevelDB key, returning its 8-byte storage key.
///
/// Returns `None` for keys of any other shape (not an error; they are simply
/// other LevelDB records).
#[must_use]
pub fn decode_actor_storage_key(raw: &[u8]) -> Option<ActorStorageKey> {
    let suffix = raw.strip_prefix(ACTOR_PREFIX)?;
    ActorStorageKey::from_slice(suffix)
}

/// Errors from modern actor storage codecs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorError {
    /// `digp` value length is not a multiple of 8 bytes.
    DigestLengthNotMultipleOfEight {
        /// Actual value length in bytes.
        len: usize,
    },
    /// `digp` value or encoded digest exceeds [`MAX_ACTOR_DIGEST_BYTES`].
    DigestTooLarge {
        /// Offending byte length.
        len: usize,
        /// Maximum accepted length ([`MAX_ACTOR_DIGEST_BYTES`]).
        limit: usize,
    },
    /// A digest listed the same 8-byte storage key more than once.
    DuplicateStorageKey(ActorStorageKey),
    /// Encoded actor record exceeds [`MAX_ACTOR_RECORD_BYTES`].
    RecordTooLarge {
        /// Offending byte length.
        len: usize,
        /// Maximum accepted length ([`MAX_ACTOR_RECORD_BYTES`]).
        limit: usize,
    },
    /// Encoded legacy inline actor list exceeds [`MAX_LEGACY_ENTITY_BYTES`].
    LegacyEntitiesTooLarge {
        /// Offending byte length.
        len: usize,
        /// Maximum accepted length ([`MAX_LEGACY_ENTITY_BYTES`]).
        limit: usize,
    },
    /// Unexpected bytes after the record's root compound.
    TrailingBytes(usize),
    /// Actor record root tag is not a `TAG_Compound`.
    ExpectedCompoundRoot(u8),
    /// `0x41` digest version record is not exactly one byte long.
    InvalidDigestVersionLength {
        /// Actual value length in bytes.
        len: usize,
    },
    /// [`ActorRecord::stamp_new_actor`] was called on a record that already
    /// carries a `UniqueID`.
    AlreadyHasUniqueId,
    /// A field expected to be a compound (`TAG_Compound`) held a different tag.
    ExpectedCompoundField {
        /// Field name/path that must be a compound.
        field: &'static str,
        /// Actual tag id found at that field.
        found: u8,
    },
    /// Underlying NBT decode error.
    Nbt(NbtError),
}

impl fmt::Display for ActorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DigestLengthNotMultipleOfEight { len } => {
                write!(f, "digp value length {len} is not a multiple of 8 bytes")
            }
            Self::DigestTooLarge { len, limit } => {
                write!(f, "digp value too large: {len} bytes (limit {limit})")
            }
            Self::DuplicateStorageKey(key) => {
                write!(f, "digp contains duplicate storage key {key:?}")
            }
            Self::RecordTooLarge { len, limit } => {
                write!(f, "actor record too large: {len} bytes (limit {limit})")
            }
            Self::LegacyEntitiesTooLarge { len, limit } => {
                write!(
                    f,
                    "legacy actor list too large: {len} bytes (limit {limit})"
                )
            }
            Self::TrailingBytes(n) => write!(f, "actor record has {n} trailing bytes"),
            Self::ExpectedCompoundRoot(id) => {
                write!(f, "actor record root tag 0x{id:02X} is not a compound")
            }
            Self::InvalidDigestVersionLength { len } => {
                write!(f, "0x41 digest version value has length {len}, expected 1")
            }
            Self::AlreadyHasUniqueId => {
                write!(
                    f,
                    "actor record already has a UniqueID; refusing to overwrite it"
                )
            }
            Self::ExpectedCompoundField { field, found } => {
                write!(f, "field {field} is tag 0x{found:02X}, expected a compound")
            }
            Self::Nbt(e) => write!(f, "NBT error: {e}"),
        }
    }
}

impl std::error::Error for ActorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Nbt(e) => Some(e),
            _ => None,
        }
    }
}

impl From<NbtError> for ActorError {
    fn from(value: NbtError) -> Self {
        Self::Nbt(value)
    }
}

/// Decodes a raw `digp` value into its ordered list of 8-byte storage keys.
///
/// An empty value decodes to an empty list. A length that is not a multiple
/// of 8 violates the format and is rejected; values above
/// [`MAX_ACTOR_DIGEST_BYTES`] are rejected before splitting. Duplicate keys
/// are preserved by this raw codec; [`ActorDigest::decode`] rejects them.
pub fn decode_actor_digest(bytes: &[u8]) -> Result<Vec<ActorStorageKey>, ActorError> {
    if bytes.len() > MAX_ACTOR_DIGEST_BYTES {
        return Err(ActorError::DigestTooLarge {
            len: bytes.len(),
            limit: MAX_ACTOR_DIGEST_BYTES,
        });
    }
    if bytes.len() % ACTOR_STORAGE_KEY_LEN != 0 {
        return Err(ActorError::DigestLengthNotMultipleOfEight { len: bytes.len() });
    }
    Ok(bytes
        .chunks_exact(ACTOR_STORAGE_KEY_LEN)
        .map(|chunk| {
            let mut key = [0u8; ACTOR_STORAGE_KEY_LEN];
            key.copy_from_slice(chunk);
            ActorStorageKey(key)
        })
        .collect())
}

/// Encodes raw storage keys as a `digp` value (flat concatenation, no count
/// or length prefix), enforcing [`MAX_ACTOR_DIGEST_BYTES`].
pub fn encode_actor_digest(keys: &[ActorStorageKey]) -> Result<Vec<u8>, ActorError> {
    if keys.len() > MAX_ACTOR_DIGEST_ENTRIES {
        return Err(ActorError::DigestTooLarge {
            len: keys.len().saturating_mul(ACTOR_STORAGE_KEY_LEN),
            limit: MAX_ACTOR_DIGEST_BYTES,
        });
    }
    let len = keys.len() * ACTOR_STORAGE_KEY_LEN;
    let mut out = Vec::with_capacity(len);
    for key in keys {
        out.extend_from_slice(&key.0);
    }
    Ok(out)
}

/// Validated chunk actor digest: unique 8-byte storage keys in on-disk order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActorDigest {
    keys: Vec<ActorStorageKey>,
}

impl ActorDigest {
    /// Creates an empty digest.
    #[must_use]
    pub const fn new() -> Self {
        Self { keys: Vec::new() }
    }

    /// Decodes a `digp` value, rejecting malformed lengths, oversize values,
    /// and duplicate storage keys.
    pub fn decode(bytes: &[u8]) -> Result<Self, ActorError> {
        let raw = decode_actor_digest(bytes)?;
        let mut keys: Vec<ActorStorageKey> = Vec::with_capacity(raw.len());
        let mut seen = BTreeSet::new();
        for key in raw {
            if !seen.insert(key) {
                return Err(ActorError::DuplicateStorageKey(key));
            }
            keys.push(key);
        }
        Ok(Self { keys })
    }

    /// Encodes this digest as a `digp` value, preserving insertion/on-disk
    /// order and enforcing [`MAX_ACTOR_DIGEST_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, ActorError> {
        encode_actor_digest(&self.keys)
    }

    /// Appends `key` at the end of the digest, returning `false` if it is
    /// already present.
    pub fn insert(&mut self, key: ActorStorageKey) -> bool {
        if self.keys.contains(&key) {
            return false;
        }
        self.keys.push(key);
        true
    }

    /// Removes `key`, returning `true` if it was present.
    pub fn remove(&mut self, key: &ActorStorageKey) -> bool {
        if let Some(index) = self.keys.iter().position(|candidate| candidate == key) {
            self.keys.remove(index);
            true
        } else {
            false
        }
    }

    /// Returns whether `key` is listed in this digest.
    #[must_use]
    pub fn contains(&self, key: &ActorStorageKey) -> bool {
        self.keys.contains(key)
    }

    /// Number of actor storage keys in this digest.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Returns `true` when no actors are listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Returns the keys in on-disk order.
    #[must_use]
    pub fn keys(&self) -> &[ActorStorageKey] {
        &self.keys
    }
}

/// Uncompressed Disk Little-Endian NBT compound stored at an `actorprefix` key.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActorRecord {
    /// Root compound tags in deterministic key order.
    pub data: BTreeMap<String, Tag>,
}

impl ActorRecord {
    /// Creates an empty actor record compound.
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: BTreeMap::new(),
        }
    }

    /// Wraps an existing compound map.
    #[must_use]
    pub fn from_data(data: BTreeMap<String, Tag>) -> Self {
        Self { data }
    }

    /// Decodes one uncompressed Disk Little-Endian NBT compound, enforcing
    /// [`MAX_ACTOR_RECORD_BYTES`], a compound root, and no trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, ActorError> {
        if bytes.len() > MAX_ACTOR_RECORD_BYTES {
            return Err(ActorError::RecordTooLarge {
                len: bytes.len(),
                limit: MAX_ACTOR_RECORD_BYTES,
            });
        }
        let mut reader = ByteReader::new(bytes);
        let (_, tag) = read_named_root(&mut reader, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
        if !reader.is_empty() {
            return Err(ActorError::TrailingBytes(reader.remaining()));
        }
        match tag {
            Tag::Compound(data) => Ok(Self { data }),
            other => Err(ActorError::ExpectedCompoundRoot(other.id())),
        }
    }

    /// Encodes this record as an unnamed-root uncompressed Disk Little-Endian
    /// NBT compound, enforcing [`MAX_ACTOR_RECORD_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, ActorError> {
        let mut writer = ByteWriter::new();
        write_disk_compound(&mut writer, &self.data, MAX_ACTOR_RECORD_BYTES).map_err(|err| {
            match err {
                NbtError::OutputTooLarge { len, limit } => {
                    ActorError::RecordTooLarge { len, limit }
                }
                other => ActorError::Nbt(other),
            }
        })?;
        Ok(writer.into_bytes())
    }

    /// Returns the `UniqueID` Long tag, if present with the expected type.
    #[must_use]
    pub fn unique_id(&self) -> Option<i64> {
        match self.data.get("UniqueID") {
            Some(Tag::Long(value)) => Some(*value),
            _ => None,
        }
    }

    /// Returns the `StorageKey` derived or embedded for this record.
    #[must_use]
    pub fn storage_key(&self) -> Option<ActorStorageKey> {
        actor_storage_key_for_record(self)
    }

    /// Returns a tag from the root compound.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Tag> {
        self.data.get(name)
    }

    /// Inserts a tag into the root compound, returning any replaced tag.
    pub fn insert(&mut self, name: impl Into<String>, tag: Tag) -> Option<Tag> {
        self.data.insert(name.into(), tag)
    }

    /// Stamps a not-yet-identified actor record with `unique_id` and the
    /// matching embedded storage key, returning the storage key to file the
    /// record under.
    ///
    /// The key uses formula A (`internalComponents` present) and its 8 raw
    /// bytes are written as a `TAG_String` payload into
    /// `internalComponents.EntityStorageKeyComponent.StorageKey` (encoded via
    /// [`Tag::RawString`] so non-UTF-8 bytes round-trip verbatim). Existing
    /// compounds on that path are extended, not replaced.
    ///
    /// Returns [`ActorError::AlreadyHasUniqueId`] without modifying the
    /// record when `UniqueID` is already present, and
    /// [`ActorError::ExpectedCompoundField`] without modifying the record
    /// when `internalComponents` or `EntityStorageKeyComponent` exists but is
    /// not a compound.
    pub fn stamp_new_actor(&mut self, unique_id: i64) -> Result<ActorStorageKey, ActorError> {
        if self.data.contains_key("UniqueID") {
            return Err(ActorError::AlreadyHasUniqueId);
        }
        if let Some(field) = self.data.get("internalComponents") {
            let Tag::Compound(components) = field else {
                return Err(ActorError::ExpectedCompoundField {
                    field: "internalComponents",
                    found: field.id(),
                });
            };
            if let Some(component) = components.get("EntityStorageKeyComponent") {
                let Tag::Compound(_) = component else {
                    return Err(ActorError::ExpectedCompoundField {
                        field: "EntityStorageKeyComponent",
                        found: component.id(),
                    });
                };
            }
        }
        let storage_key = derive_actor_storage_key(unique_id, true);
        self.data
            .insert("UniqueID".to_owned(), Tag::Long(unique_id));
        let components = compound_field(&mut self.data, "internalComponents")?;
        let component = compound_field(components, "EntityStorageKeyComponent")?;
        let key_bytes = storage_key.to_bytes();
        let tag = match std::str::from_utf8(&key_bytes) {
            Ok(text) => Tag::String(text.to_owned()),
            Err(_) => Tag::RawString(key_bytes.to_vec()),
        };
        component.insert("StorageKey".to_owned(), tag);
        Ok(storage_key)
    }
}

fn compound_field<'a>(
    map: &'a mut BTreeMap<String, Tag>,
    field: &'static str,
) -> Result<&'a mut BTreeMap<String, Tag>, ActorError> {
    match map
        .entry(field.to_owned())
        .or_insert_with(|| Tag::Compound(BTreeMap::new()))
    {
        Tag::Compound(compound) => Ok(compound),
        other => Err(ActorError::ExpectedCompoundField {
            field,
            found: other.id(),
        }),
    }
}

/// Decodes a legacy inline chunk `0x32` entity list: concatenated
/// uncompressed Disk Little-Endian NBT compounds with no count or length
/// prefix, read until the buffer is exhausted. Every root must be a compound.
///
/// Empty bytes decode to an empty list. Payloads above
/// [`MAX_LEGACY_ENTITY_BYTES`], truncated trailing compounds, non-compound
/// roots, and invalid NBT are typed errors.
pub fn decode_legacy_actors(bytes: &[u8]) -> Result<Vec<ActorRecord>, ActorError> {
    if bytes.len() > MAX_LEGACY_ENTITY_BYTES {
        return Err(ActorError::LegacyEntitiesTooLarge {
            len: bytes.len(),
            limit: MAX_LEGACY_ENTITY_BYTES,
        });
    }
    let mut reader = ByteReader::new(bytes);
    let mut records = Vec::new();
    while !reader.is_empty() {
        let (_, tag) = read_named_root(&mut reader, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
        match tag {
            Tag::Compound(data) => records.push(ActorRecord { data }),
            other => return Err(ActorError::ExpectedCompoundRoot(other.id())),
        }
    }
    Ok(records)
}

/// Encodes actor records as a legacy inline chunk `0x32` entity list:
/// concatenated unnamed-root uncompressed Disk Little-Endian NBT compounds
/// with no separator or count prefix, enforcing [`MAX_LEGACY_ENTITY_BYTES`].
pub fn encode_legacy_actors(records: &[ActorRecord]) -> Result<Vec<u8>, ActorError> {
    let mut out = ByteWriter::new();
    for record in records {
        let offset = out.len();
        write_disk_compound(&mut out, &record.data, MAX_LEGACY_ENTITY_BYTES).map_err(|err| {
            match err {
                NbtError::OutputTooLarge { len, .. } if len - offset > MAX_ACTOR_RECORD_BYTES => {
                    ActorError::RecordTooLarge {
                        len: len - offset,
                        limit: MAX_ACTOR_RECORD_BYTES,
                    }
                }
                NbtError::OutputTooLarge { len, limit } => {
                    ActorError::LegacyEntitiesTooLarge { len, limit }
                }
                other => ActorError::Nbt(other),
            }
        })?;
    }
    Ok(out.into_bytes())
}

/// Returns the storage key a record asserts or implies:
/// 1. `internalComponents.EntityStorageKeyComponent.StorageKey` (String of
///    exactly 8 bytes) verbatim if present;
/// 2. otherwise [`derive_actor_storage_key`] from `UniqueID` (Long) and
///    whether `internalComponents` is present;
/// 3. `None` when neither is available.
#[must_use]
pub fn actor_storage_key_for_record(record: &ActorRecord) -> Option<ActorStorageKey> {
    if let Some(key) = embedded_storage_key(record) {
        return Some(key);
    }
    let unique_id = record.unique_id()?;
    Some(derive_actor_storage_key(
        unique_id,
        record.data.contains_key("internalComponents"),
    ))
}

fn embedded_storage_key(record: &ActorRecord) -> Option<ActorStorageKey> {
    let Some(Tag::Compound(components)) = record.data.get("internalComponents") else {
        return None;
    };
    let Some(Tag::Compound(component)) = components.get("EntityStorageKeyComponent") else {
        return None;
    };
    match component.get("StorageKey") {
        Some(Tag::String(key)) => ActorStorageKey::from_slice(key.as_bytes()),
        Some(Tag::RawString(key)) => ActorStorageKey::from_slice(key),
        _ => None,
    }
}

/// Decodes a `0x41` `ActorDigestVersion` value: exactly one byte.
pub fn decode_actor_digest_version(bytes: &[u8]) -> Result<u8, ActorError> {
    match bytes {
        [version] => Ok(*version),
        _ => Err(ActorError::InvalidDigestVersionLength { len: bytes.len() }),
    }
}

/// Encodes a `0x41` `ActorDigestVersion` value: exactly one byte.
#[must_use]
pub fn encode_actor_digest_version(version: u8) -> Vec<u8> {
    vec![version]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> ActorStorageKey {
        ActorStorageKey::from_bytes([byte; ACTOR_STORAGE_KEY_LEN])
    }

    #[test]
    fn actors_keep_full_identity_across_repeated_saves() {
        for id in [i64::MIN, -1, 0, 1, i64::MAX] {
            let mut record = ActorRecord::new();
            let key = record.stamp_new_actor(id).unwrap();
            for _ in 0..3 {
                record = ActorRecord::decode(&record.encode().unwrap()).unwrap();
                assert_eq!(record.unique_id(), Some(id));
                assert_eq!(record.storage_key(), Some(key));
            }
        }
    }

    #[test]
    fn actor_digest_roundtrips_and_rejects_malformed_or_duplicate_values() {
        assert_eq!(decode_actor_digest(&[]), Ok(Vec::new()));
        let keys = vec![key(1), key(2), key(0xFF)];
        let encoded = encode_actor_digest(&keys).unwrap();
        assert_eq!(encoded.len(), 24);
        assert_eq!(&encoded[..8], &[1; 8]);
        assert_eq!(decode_actor_digest(&encoded).unwrap(), keys);

        // A validated ActorDigest rejects duplicates; the raw codec preserves them.
        let mut duplicate = encoded.clone();
        duplicate.extend_from_slice(&[1; 8]);
        assert_eq!(decode_actor_digest(&duplicate).unwrap().len(), 4);
        assert_eq!(
            ActorDigest::decode(&duplicate),
            Err(ActorError::DuplicateStorageKey(key(1)))
        );

        let mut digest = ActorDigest::new();
        assert!(digest.is_empty());
        assert!(digest.insert(key(7)));
        assert!(!digest.insert(key(7)));
        assert!(digest.insert(key(8)));
        assert_eq!(digest.len(), 2);
        assert!(digest.contains(&key(8)));
        assert_eq!(digest.keys(), &[key(7), key(8)]);
        assert!(digest.remove(&key(7)));
        assert!(!digest.remove(&key(7)));
        assert_eq!(
            ActorDigest::decode(&digest.encode().unwrap()).unwrap(),
            digest
        );

        for len in [1usize, 7, 9, 15] {
            assert_eq!(
                decode_actor_digest(&vec![0u8; len]),
                Err(ActorError::DigestLengthNotMultipleOfEight { len })
            );
        }
        let oversized = vec![0u8; MAX_ACTOR_DIGEST_BYTES + 1];
        assert_eq!(
            decode_actor_digest(&oversized),
            Err(ActorError::DigestTooLarge {
                len: MAX_ACTOR_DIGEST_BYTES + 1,
                limit: MAX_ACTOR_DIGEST_BYTES
            })
        );
        let too_many = vec![key(1); MAX_ACTOR_DIGEST_ENTRIES + 1];
        assert_eq!(
            encode_actor_digest(&too_many),
            Err(ActorError::DigestTooLarge {
                len: MAX_ACTOR_DIGEST_BYTES + 8,
                limit: MAX_ACTOR_DIGEST_BYTES
            })
        );
    }

    #[test]
    fn storage_key_derivation_matches_corpus_formulas_and_key_roundtrips() {
        // Formula A (with internalComponents): BE32(-(id >> 32)) ++ BE32(id as i32).
        let id = 0x0000_0002_0000_0005_i64;
        let derived = derive_actor_storage_key(id, true);
        assert_eq!(
            derived.to_bytes(),
            [0xFF, 0xFF, 0xFF, 0xFE, 0x00, 0x00, 0x00, 0x05]
        );
        // Formula B (without internalComponents): LE64((id as i32) as u32 as u64).
        let derived = derive_actor_storage_key(id, false);
        assert_eq!(
            derived.to_bytes(),
            [0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );

        // Negative unique ID keeps full low 32 bits and negated session half.
        let derived = derive_actor_storage_key(-1, true);
        assert_eq!(
            derived.to_bytes(),
            [0x00, 0x00, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        let derived = derive_actor_storage_key(-1, false);
        assert_eq!(
            derived.to_bytes(),
            [0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00]
        );

        // Extremes never panic; i32::MIN session half wraps in the final cast.
        let derived = derive_actor_storage_key(i64::MIN, true);
        assert_eq!(
            derived.to_bytes(),
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );
        let derived = derive_actor_storage_key(i64::MAX, false);
        assert_eq!(
            derived.to_bytes(),
            [0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00]
        );

        // Raw key codec preserves arbitrary (non-UTF-8) bytes.
        let raw = ActorStorageKey::from_bytes([0x00, 0x80, 0xFF, 0x10, 0x20, 0x30, 0x40, 0x50]);
        let encoded = encode_actor_storage_key(raw);
        assert_eq!(encoded.len(), 19);
        assert_eq!(&encoded[..11], b"actorprefix");
        assert_eq!(decode_actor_storage_key(&encoded), Some(raw));
        assert_eq!(decode_actor_storage_key(b"actorprefix"), None);
        assert_eq!(
            decode_actor_storage_key(&encoded[..encoded.len() - 1]),
            None
        );
        assert_eq!(ActorStorageKey::from_slice(&[0u8; 7]), None);
    }

    #[test]
    fn actor_record_codec_roundtrips_and_derives_storage_key_with_embedded_preference() {
        let mut record = ActorRecord::new();
        record.insert("UniqueID", Tag::Long(0x0000_0002_0000_0005));
        record.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
        record.insert(
            "Pos",
            Tag::List(vec![Tag::Float(1.0), Tag::Float(64.0), Tag::Float(-2.5)]),
        );
        let bytes = record.encode().unwrap();
        // Unnamed TAG_Compound root (0x0A, empty u16 LE name).
        assert_eq!(&bytes[..3], &[0x0A, 0x00, 0x00]);
        assert_eq!(bytes.last(), Some(&0));
        assert_eq!(ActorRecord::decode(&bytes).unwrap(), record);
        assert_eq!(record.unique_id(), Some(0x0000_0002_0000_0005));
        assert_eq!(
            record.get("Identifier"),
            Some(&Tag::String("minecraft:zombie".to_owned()))
        );
        // Without internalComponents the storage key uses formula B.
        assert_eq!(
            record.storage_key(),
            Some(derive_actor_storage_key(0x0000_0002_0000_0005, false))
        );

        // Adding internalComponents switches the derivation to formula A.
        record.insert("internalComponents", Tag::Compound(BTreeMap::new()));
        assert_eq!(
            record.storage_key(),
            Some(derive_actor_storage_key(0x0000_0002_0000_0005, true))
        );

        // An embedded 8-byte StorageKey string is preferred verbatim.
        let embedded = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let embedded_string = String::from_utf8(embedded.to_vec()).unwrap();
        let mut component = BTreeMap::new();
        component.insert("StorageKey".to_owned(), Tag::String(embedded_string));
        let mut components = BTreeMap::new();
        components.insert(
            "EntityStorageKeyComponent".to_owned(),
            Tag::Compound(component),
        );
        record.insert("internalComponents", Tag::Compound(components));
        assert_eq!(
            record.storage_key(),
            Some(ActorStorageKey::from_bytes(embedded))
        );
        assert_eq!(
            actor_storage_key_for_record(&record),
            Some(ActorStorageKey::from_bytes(embedded))
        );

        // Wrong embedded key length falls back to derivation; missing UniqueID gives None.
        let mut bad_embedded = ActorRecord::new();
        let mut component = BTreeMap::new();
        component.insert("StorageKey".to_owned(), Tag::String("short".to_owned()));
        let mut components = BTreeMap::new();
        components.insert(
            "EntityStorageKeyComponent".to_owned(),
            Tag::Compound(component),
        );
        bad_embedded.insert("internalComponents", Tag::Compound(components));
        assert_eq!(bad_embedded.storage_key(), None);
        bad_embedded.insert("UniqueID", Tag::Long(5));
        assert_eq!(
            bad_embedded.storage_key(),
            Some(derive_actor_storage_key(5, true))
        );

        // Non-compound root, trailing bytes, and oversize payloads are rejected.
        let mut non_compound = ByteWriter::new();
        bol_nbt::write_named_root(
            &mut non_compound,
            "",
            &Tag::Int(7),
            NbtEncoding::LittleEndian,
        )
        .unwrap();
        assert_eq!(
            ActorRecord::decode(non_compound.as_bytes()),
            Err(ActorError::ExpectedCompoundRoot(Tag::Int(7).id()))
        );
        let mut trailing = bytes.clone();
        trailing.push(0x55);
        assert_eq!(
            ActorRecord::decode(&trailing),
            Err(ActorError::TrailingBytes(1))
        );
        assert_eq!(
            ActorRecord::decode(&vec![0u8; MAX_ACTOR_RECORD_BYTES + 1]),
            Err(ActorError::RecordTooLarge {
                len: MAX_ACTOR_RECORD_BYTES + 1,
                limit: MAX_ACTOR_RECORD_BYTES
            })
        );
    }

    #[test]
    fn stamp_new_actor_writes_embedded_raw_key_and_validates_path() {
        let id = 0x0000_0002_0000_0005_i64;
        let mut record = ActorRecord::new();
        record.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
        let key = record.stamp_new_actor(id).expect("stamp new actor");
        assert_eq!(key, derive_actor_storage_key(id, true));
        assert_eq!(
            key.to_bytes(),
            [0xFF, 0xFF, 0xFF, 0xFE, 0x00, 0x00, 0x00, 0x05]
        );
        assert_eq!(record.unique_id(), Some(id));
        assert_eq!(record.storage_key(), Some(key));

        // The embedded key bytes are not valid UTF-8; they are preserved as a
        // raw TAG_String payload through encode/decode.
        let Tag::Compound(components) = record.get("internalComponents").unwrap() else {
            panic!("internalComponents missing");
        };
        let Tag::Compound(component) = components.get("EntityStorageKeyComponent").unwrap() else {
            panic!("EntityStorageKeyComponent missing");
        };
        assert_eq!(
            component.get("StorageKey"),
            Some(&Tag::RawString(key.to_bytes().to_vec()))
        );
        let bytes = record.encode().unwrap();
        let decoded = ActorRecord::decode(&bytes).unwrap();
        assert_eq!(decoded.storage_key(), Some(key));
        let Tag::Compound(components) = decoded.get("internalComponents").unwrap() else {
            panic!("decoded internalComponents missing");
        };
        let Tag::Compound(component) = components.get("EntityStorageKeyComponent").unwrap() else {
            panic!("decoded EntityStorageKeyComponent missing");
        };
        assert_eq!(
            component.get("StorageKey"),
            Some(&Tag::RawString(key.to_bytes().to_vec()))
        );

        // Existing compounds are extended without losing sibling fields.
        let mut component_map = BTreeMap::new();
        component_map.insert("Existing".to_owned(), Tag::Int(7));
        let mut components_map = BTreeMap::new();
        components_map.insert(
            "EntityStorageKeyComponent".to_owned(),
            Tag::Compound(component_map),
        );
        components_map.insert("Minecraft:health".to_owned(), Tag::Float(20.0));
        let mut existing = ActorRecord::new();
        existing.insert("internalComponents", Tag::Compound(components_map));
        let existing_key = existing.stamp_new_actor(-1).unwrap();
        assert_eq!(existing_key, derive_actor_storage_key(-1, true));
        let Tag::Compound(components) = existing.get("internalComponents").unwrap() else {
            panic!("extended internalComponents missing");
        };
        assert_eq!(components.get("Minecraft:health"), Some(&Tag::Float(20.0)));
        let Tag::Compound(component) = components.get("EntityStorageKeyComponent").unwrap() else {
            panic!("extended EntityStorageKeyComponent missing");
        };
        assert_eq!(component.get("Existing"), Some(&Tag::Int(7)));
        assert_eq!(
            component.get("StorageKey"),
            Some(&Tag::RawString(existing_key.to_bytes().to_vec()))
        );

        // Already-stamped records are rejected without mutation.
        let before = record.clone();
        assert_eq!(
            record.stamp_new_actor(99),
            Err(ActorError::AlreadyHasUniqueId)
        );
        assert_eq!(record, before);

        // Wrongly typed path fields are rejected before UniqueID is inserted.
        let mut bad_root = ActorRecord::new();
        bad_root.insert("internalComponents", Tag::Int(1));
        let before = bad_root.clone();
        assert_eq!(
            bad_root.stamp_new_actor(5),
            Err(ActorError::ExpectedCompoundField {
                field: "internalComponents",
                found: Tag::Int(1).id(),
            })
        );
        assert_eq!(bad_root, before);
        assert_eq!(bad_root.unique_id(), None);

        let mut bad_nested_components = BTreeMap::new();
        bad_nested_components.insert(
            "EntityStorageKeyComponent".to_owned(),
            Tag::String("not-a-compound".to_owned()),
        );
        let mut bad_nested = ActorRecord::new();
        bad_nested.insert("internalComponents", Tag::Compound(bad_nested_components));
        let before = bad_nested.clone();
        assert_eq!(
            bad_nested.stamp_new_actor(5),
            Err(ActorError::ExpectedCompoundField {
                field: "EntityStorageKeyComponent",
                found: Tag::String(String::new()).id(),
            })
        );
        assert_eq!(bad_nested, before);
        assert_eq!(bad_nested.unique_id(), None);
    }

    #[test]
    fn legacy_entity_list_roundtrips_and_rejects_malformed_payloads() {
        assert_eq!(decode_legacy_actors(&[]).unwrap(), Vec::new());
        assert_eq!(encode_legacy_actors(&[]).unwrap(), Vec::new());

        let mut first = ActorRecord::new();
        first.insert("UniqueID", Tag::Long(11));
        first.insert("Identifier", Tag::String("minecraft:cow".to_owned()));
        let mut second = ActorRecord::new();
        second.insert("UniqueID", Tag::Long(22));
        second.insert("Identifier", Tag::String("minecraft:sheep".to_owned()));
        let first_bytes = first.encode().unwrap();
        let second_bytes = second.encode().unwrap();
        let encoded = encode_legacy_actors(&[first.clone(), second.clone()]).unwrap();
        assert_eq!(&encoded[..3], &[0x0A, 0x00, 0x00]);
        assert_eq!(encoded.len(), first_bytes.len() + second_bytes.len());
        assert_eq!(
            decode_legacy_actors(&encoded).unwrap(),
            vec![first.clone(), second.clone()]
        );

        // Truncated trailing compound is an error.
        let mut truncated = encoded.clone();
        truncated.pop();
        assert!(matches!(
            decode_legacy_actors(&truncated),
            Err(ActorError::Nbt(_))
        ));

        // Non-compound roots are rejected.
        let mut non_compound = ByteWriter::new();
        bol_nbt::write_named_root(
            &mut non_compound,
            "",
            &Tag::Int(9),
            NbtEncoding::LittleEndian,
        )
        .unwrap();
        assert_eq!(
            decode_legacy_actors(non_compound.as_bytes()),
            Err(ActorError::ExpectedCompoundRoot(Tag::Int(9).id()))
        );

        // Size cap on both decode and encode.
        assert_eq!(
            decode_legacy_actors(&vec![0u8; MAX_LEGACY_ENTITY_BYTES + 1]),
            Err(ActorError::LegacyEntitiesTooLarge {
                len: MAX_LEGACY_ENTITY_BYTES + 1,
                limit: MAX_LEGACY_ENTITY_BYTES,
            })
        );
        let invalid = ActorRecord::from_data(BTreeMap::from([(
            "Blob".to_owned(),
            Tag::ByteArray(vec![0u8; 9 * 1024 * 1024]),
        )]));
        assert!(matches!(
            encode_legacy_actors(&[invalid]),
            Err(ActorError::Nbt(NbtError::InvalidLength(_)))
        ));
        // Each record must be independently decodable to exercise the aggregate cap.
        let big = ActorRecord::from_data(
            (0..9)
                .map(|i| (format!("Blob{i}"), Tag::ByteArray(vec![0; 1024 * 1024])))
                .collect(),
        );
        assert!(big.encode().is_ok());
        let err = encode_legacy_actors(&[big.clone(), big]).unwrap_err();
        assert!(matches!(
            err,
            ActorError::LegacyEntitiesTooLarge { limit, .. } if limit == MAX_LEGACY_ENTITY_BYTES
        ));
    }

    #[test]
    fn actor_digest_version_is_exactly_one_byte() {
        assert_eq!(decode_actor_digest_version(&[0]), Ok(0));
        assert_eq!(decode_actor_digest_version(&[7]), Ok(7));
        assert_eq!(encode_actor_digest_version(0), vec![0]);
        assert_eq!(
            decode_actor_digest_version(&[]),
            Err(ActorError::InvalidDigestVersionLength { len: 0 })
        );
        assert_eq!(
            decode_actor_digest_version(&[0, 0]),
            Err(ActorError::InvalidDigestVersionLength { len: 2 })
        );
        assert_eq!(ACTOR_DIGEST_VERSION_TAG, 0x41);
        assert_eq!(ACTOR_DIGEST_PREFIX, b"digp");
    }
}
