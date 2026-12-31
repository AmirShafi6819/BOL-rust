//! Bedrock Edition NBT implementation supporting both:
//! - **Disk Little-Endian** (LevelDB, `level.dat`, `.mcstructure`, canonical block hashes)
//! - **Network Little-Endian** (VarInt/ZigZag lengths and integers)
//!
//! Compounds use [`BTreeMap`] so keys are deterministically sorted, which is
//! required for canonical FNV-1a 32-bit block-state hashing.

use bol_codec::{ByteReader, ByteWriter, CodecError};
use bol_core::fnv1a_32;
use std::collections::BTreeMap;
use std::fmt;

mod validate;
use validate::Budget;

/// Default maximum nesting depth enforced when decoding untrusted NBT.
pub const DEFAULT_MAX_DEPTH: usize = 64;

/// Default maximum element count allowed in a single list or array tag.
pub const DEFAULT_MAX_ARRAY_LEN: usize = 1_048_576;

/// Default maximum string byte length in Network NBT (aligned with `u16::MAX` for Disk LE interop).
pub const DEFAULT_MAX_STRING_LEN: usize = u16::MAX as usize;

/// Default maximum total NBT nodes decoded from one payload (prevents heap amplification DoS).
pub const DEFAULT_MAX_NODES: usize = 262_144;

/// Result alias for NBT operations.
pub type Result<T> = std::result::Result<T, NbtError>;

/// Errors produced when reading, writing, or validating Bedrock NBT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NbtError {
    /// Underlying wire codec error.
    Codec(CodecError),
    /// Unknown NBT tag type byte.
    UnknownTag(u8),
    /// Two tags in a single compound use the same field name. Field names
    /// are omitted from errors because they can contain arbitrary user data.
    DuplicateCompoundKey,
    /// Unexpected root tag (must be `Compound = 10`).
    ExpectedCompoundRoot(u8),
    /// Nested compounds/lists exceeded configured max depth.
    MaxDepthExceeded(usize),
    /// A declared list or array length was negative or exceeded limits.
    InvalidLength(i64),
    /// A list contains more than one wire type.
    MixedList {
        /// Zero-based position of the first mismatched element.
        index: usize,
        /// Wire type of the first element.
        expected: u8,
        /// Wire type of the mismatched element.
        actual: u8,
    },
    /// The number of tags in a root exceeded the node budget.
    TooManyNodes(usize),
    /// Appending this root would exceed the caller's output budget.
    OutputTooLarge {
        /// Total byte count including existing writer contents.
        len: usize,
        /// Maximum allowed byte count.
        limit: usize,
    },
    /// `level.dat` header length did not match actual remaining bytes.
    LevelDatLengthMismatch {
        /// Length declared in header bytes `4..8`.
        declared: usize,
        /// Actual remaining payload bytes.
        actual: usize,
    },
}

impl From<CodecError> for NbtError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

impl fmt::Display for NbtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::UnknownTag(t) => write!(f, "unknown NBT tag id {t}"),
            Self::DuplicateCompoundKey => f.write_str("duplicate NBT compound field name"),
            Self::ExpectedCompoundRoot(t) => write!(f, "expected root Compound (10), got {t}"),
            Self::MaxDepthExceeded(d) => write!(f, "NBT nesting exceeded limit {d}"),
            Self::InvalidLength(l) => write!(f, "invalid NBT length {l}"),
            Self::MixedList {
                index,
                expected,
                actual,
            } => write!(
                f,
                "NBT list item {index} has type {actual}, expected {expected}"
            ),
            Self::TooManyNodes(limit) => write!(f, "NBT node count exceeds {limit}"),
            Self::OutputTooLarge { len, limit } => {
                write!(f, "NBT output of {len} bytes exceeds {limit}")
            }
            Self::LevelDatLengthMismatch { declared, actual } => {
                write!(
                    f,
                    "level.dat payload length mismatch: declared {declared}, actual {actual}"
                )
            }
        }
    }
}

impl std::error::Error for NbtError {}

/// Bedrock NBT wire encoding flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NbtEncoding {
    /// Disk Little-Endian (`i32`/`i64` fixed LE, `u16 LE` string length, `i32 LE` list/array length).
    LittleEndian,
    /// Network Little-Endian (ZigZag `VarInt32`/`VarLong64`, `VarUInt32` string length, ZigZag list/array length).
    NetworkLittleEndian,
}

/// NBT value node. Compounds preserve sorted key order via [`BTreeMap`].
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    /// Signed 8-bit integer (`TAG_Byte = 1`).
    Byte(i8),
    /// Signed 16-bit integer (`TAG_Short = 2`).
    Short(i16),
    /// Signed 32-bit integer (`TAG_Int = 3`).
    Int(i32),
    /// Signed 64-bit integer (`TAG_Long = 4`).
    Long(i64),
    /// 32-bit IEEE float (`TAG_Float = 5`).
    Float(f32),
    /// 64-bit IEEE float (`TAG_Double = 6`).
    Double(f64),
    /// Byte array (`TAG_Byte_Array = 7`).
    ByteArray(Vec<u8>),
    /// UTF-8 string (`TAG_String = 8`).
    String(String),
    /// Raw non-UTF-8 bytes of a `TAG_String = 8` payload.
    ///
    /// Bedrock permits arbitrary bytes in string-tagged fields (for example
    /// modern actor `EntityStorageKeyComponent.StorageKey` values). Decoding
    /// yields [`Tag::String`] for valid UTF-8 and this variant otherwise so
    /// non-UTF-8 records round-trip losslessly.
    RawString(Vec<u8>),
    /// Homogeneous list (`TAG_List = 9`).
    List(Vec<Tag>),
    /// Key-sorted compound map (`TAG_Compound = 10`).
    Compound(BTreeMap<String, Tag>),
    /// 32-bit integer array (`TAG_Int_Array = 11`).
    IntArray(Vec<i32>),
    /// 64-bit integer array (`TAG_Long_Array = 12`).
    LongArray(Vec<i64>),
}

impl Tag {
    /// Returns the numeric NBT tag type ID (`1..=12`).
    #[must_use]
    pub const fn id(&self) -> u8 {
        match self {
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) | Self::RawString(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }
}

/// Decoded `level.dat` wrapper containing the 8-byte header and root compound.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelDat {
    /// Storage version header (`i32 LE`, typically `10` in modern `1.21.x` worlds).
    pub storage_version: i32,
    /// Root unnamed compound tag.
    pub root: BTreeMap<String, Tag>,
}

/// Decodes a `level.dat` buffer (8-byte LE header + uncompressed Disk LE NBT compound).
pub fn decode_level_dat(bytes: &[u8]) -> Result<LevelDat> {
    let mut r = ByteReader::new(bytes);
    let storage_version = r.read_i32_le()?;
    let declared_len = r.read_i32_le()?;
    if declared_len < 0 {
        return Err(NbtError::InvalidLength(i64::from(declared_len)));
    }
    let declared = declared_len as usize;
    let actual = r.remaining();
    if declared != actual {
        return Err(NbtError::LevelDatLengthMismatch { declared, actual });
    }
    let (_, tag) = read_named_root(&mut r, NbtEncoding::LittleEndian, DEFAULT_MAX_DEPTH)?;
    if !r.is_empty() {
        return Err(NbtError::Codec(CodecError::TrailingBytes(r.remaining())));
    }
    match tag {
        Tag::Compound(root) => Ok(LevelDat {
            storage_version,
            root,
        }),
        other => Err(NbtError::ExpectedCompoundRoot(other.id())),
    }
}

/// Encodes a [`LevelDat`] with an exact `nbt_payload_len` 8-byte header.
pub fn encode_level_dat(dat: &LevelDat) -> Result<Vec<u8>> {
    let mut payload = ByteWriter::new();
    write_disk_compound(&mut payload, &dat.root, i32::MAX as usize)?;
    let mut out = ByteWriter::with_capacity(8 + payload.len());
    out.write_i32_le(dat.storage_version);
    out.write_i32_le(payload.len() as i32);
    out.write_bytes(payload.as_bytes());
    Ok(out.into_bytes())
}

/// Computes the Bedrock canonical block-state FNV-1a 32-bit hash.
///
/// Per `RES-005` (`EV-011` / Cloudburst `PaletteHashTest`):
/// - `"minecraft:unknown"` returns `-2`.
/// - Otherwise hashes uncompressed Disk Little-Endian NBT containing **only**
///   `"name"` (string) and `"states"` (recursively sorted compound), with no
///   `"version"` tag.
pub fn canonical_block_state_hash(name: &str, states: &BTreeMap<String, Tag>) -> Result<i32> {
    if name == "minecraft:unknown" {
        return Ok(-2);
    }
    let mut budget = Budget::default();
    budget.string(name.len())?;
    // Count the enclosing root and name in addition to the states compound.
    budget.node()?;
    budget.node()?;
    budget.compound(states, DEFAULT_MAX_DEPTH - 1)?;
    budget.check_arrays()?;
    let mut w = ByteWriter::new();
    // Root unnamed compound: name before states.
    w.write_u8(10);
    w.write_string_u16_le("");
    w.write_u8(8);
    w.write_string_u16_le("name");
    w.write_string_u16_le(name);
    w.write_u8(10);
    w.write_string_u16_le("states");
    write_compound_body(&mut w, states, NbtEncoding::LittleEndian);
    w.write_u8(0); // TAG_End root
    Ok(fnv1a_32(w.as_bytes()) as i32)
}

/// Encodes a named root using the same limits as the default reader.
/// Validation errors leave the writer unchanged.
pub fn write_named_root(w: &mut ByteWriter, name: &str, tag: &Tag, enc: NbtEncoding) -> Result<()> {
    let mut budget = Budget::default();
    budget.string(name.len())?;
    budget.tag(tag, DEFAULT_MAX_DEPTH)?;
    budget.check_arrays()?;
    w.write_u8(tag.id());
    write_string(w, name, enc);
    write_tag_payload(w, tag, enc);
    Ok(())
}

/// Appends a borrowed unnamed Disk LE compound. The size limit covers the
/// entire output including any earlier roots. No bytes are appended on error.
pub fn write_disk_compound(
    w: &mut ByteWriter,
    map: &BTreeMap<String, Tag>,
    limit: usize,
) -> Result<()> {
    let mut budget = Budget::default();
    budget.compound(map, DEFAULT_MAX_DEPTH)?;
    let len = w.len().saturating_add(3).saturating_add(budget.disk_bytes);
    if len > limit {
        return Err(NbtError::OutputTooLarge { len, limit });
    }
    budget.check_arrays()?;
    w.write_u8(10);
    w.write_u16_le(0);
    write_compound_body(w, map, NbtEncoding::LittleEndian);
    debug_assert_eq!(w.len(), len);
    Ok(())
}

/// Decodes a named root NBT tag from `r`, enforcing `max_depth`, array limits,
/// and the global [`DEFAULT_MAX_NODES`] budget. Duplicate names within a
/// compound are rejected before reading the second value. Separate compounds
/// may use the same field names.
/// The requested recursion limit is capped at [`DEFAULT_MAX_DEPTH`].
pub fn read_named_root(
    r: &mut ByteReader<'_>,
    enc: NbtEncoding,
    max_depth: usize,
) -> Result<(String, Tag)> {
    let max_depth = max_depth.min(DEFAULT_MAX_DEPTH);
    let tag_id = r.read_u8()?;
    if tag_id == 0 {
        return Err(NbtError::ExpectedCompoundRoot(0));
    }
    let name = read_string(r, enc)?;
    let mut nodes_left = DEFAULT_MAX_NODES;
    let tag = read_tag_payload(r, tag_id, enc, max_depth, max_depth, &mut nodes_left)?;
    Ok((name, tag))
}

fn write_string(w: &mut ByteWriter, s: &str, enc: NbtEncoding) {
    match enc {
        NbtEncoding::LittleEndian => w.write_string_u16_le(s),
        NbtEncoding::NetworkLittleEndian => w.write_string_var(s),
    }
}

fn write_raw_string(w: &mut ByteWriter, bytes: &[u8], enc: NbtEncoding) {
    match enc {
        NbtEncoding::LittleEndian => {
            let len = u16::try_from(bytes.len())
                .expect("raw NBT string exceeds u16::MAX bytes for Disk LE length prefix");
            w.write_u16_le(len);
        }
        NbtEncoding::NetworkLittleEndian => {
            let len = u32::try_from(bytes.len())
                .expect("raw NBT string exceeds u32::MAX bytes for Network LE length prefix");
            w.write_var_u32(len);
        }
    }
    w.write_bytes(bytes);
}

fn read_string(r: &mut ByteReader<'_>, enc: NbtEncoding) -> Result<String> {
    let s = match enc {
        NbtEncoding::LittleEndian => r.read_string_u16_le()?,
        NbtEncoding::NetworkLittleEndian => r.read_string_var(DEFAULT_MAX_STRING_LEN)?,
    };
    Ok(s.to_owned())
}

fn read_string_tag(r: &mut ByteReader<'_>, enc: NbtEncoding) -> Result<Tag> {
    let bytes = match enc {
        NbtEncoding::LittleEndian => {
            let len = usize::from(r.read_u16_le()?);
            r.read_slice(len)?
        }
        NbtEncoding::NetworkLittleEndian => {
            let len = r.read_var_u32()? as usize;
            if len > DEFAULT_MAX_STRING_LEN {
                return Err(CodecError::LengthLimitExceeded {
                    actual: len,
                    limit: DEFAULT_MAX_STRING_LEN,
                }
                .into());
            }
            r.read_slice(len)?
        }
    };
    Ok(match std::str::from_utf8(bytes) {
        Ok(s) => Tag::String(s.to_owned()),
        Err(_) => Tag::RawString(bytes.to_vec()),
    })
}

fn read_len(r: &mut ByteReader<'_>, enc: NbtEncoding) -> Result<usize> {
    let raw = match enc {
        NbtEncoding::LittleEndian => r.read_i32_le()?,
        NbtEncoding::NetworkLittleEndian => r.read_var_i32()?,
    };
    if raw < 0 || raw as usize > DEFAULT_MAX_ARRAY_LEN {
        return Err(NbtError::InvalidLength(i64::from(raw)));
    }
    Ok(raw as usize)
}

fn write_len(w: &mut ByteWriter, len: usize, enc: NbtEncoding) {
    match enc {
        NbtEncoding::LittleEndian => w.write_i32_le(len as i32),
        NbtEncoding::NetworkLittleEndian => w.write_var_i32(len as i32),
    }
}

fn write_compound_body(w: &mut ByteWriter, map: &BTreeMap<String, Tag>, enc: NbtEncoding) {
    for (k, v) in map {
        w.write_u8(v.id());
        write_string(w, k, enc);
        write_tag_payload(w, v, enc);
    }
    w.write_u8(0); // TAG_End
}

fn write_tag_payload(w: &mut ByteWriter, tag: &Tag, enc: NbtEncoding) {
    match tag {
        Tag::Byte(v) => w.write_i8(*v),
        Tag::Short(v) => w.write_i16_le(*v),
        Tag::Int(v) => match enc {
            NbtEncoding::LittleEndian => w.write_i32_le(*v),
            NbtEncoding::NetworkLittleEndian => w.write_var_i32(*v),
        },
        Tag::Long(v) => match enc {
            NbtEncoding::LittleEndian => w.write_i64_le(*v),
            NbtEncoding::NetworkLittleEndian => w.write_var_i64(*v),
        },
        Tag::Float(v) => w.write_f32_le(*v),
        Tag::Double(v) => w.write_f64_le(*v),
        Tag::ByteArray(bytes) => {
            write_len(w, bytes.len(), enc);
            w.write_bytes(bytes);
        }
        Tag::String(s) => write_string(w, s, enc),
        Tag::RawString(bytes) => write_raw_string(w, bytes, enc),
        Tag::List(items) => {
            let elem_id = items.first().map_or(0, Tag::id);
            w.write_u8(elem_id);
            write_len(w, items.len(), enc);
            for item in items {
                debug_assert_eq!(item.id(), elem_id);
                write_tag_payload(w, item, enc);
            }
        }
        Tag::Compound(map) => write_compound_body(w, map, enc),
        Tag::IntArray(vals) => {
            write_len(w, vals.len(), enc);
            for v in vals {
                match enc {
                    NbtEncoding::LittleEndian => w.write_i32_le(*v),
                    NbtEncoding::NetworkLittleEndian => w.write_var_i32(*v),
                }
            }
        }
        Tag::LongArray(vals) => {
            write_len(w, vals.len(), enc);
            for v in vals {
                match enc {
                    NbtEncoding::LittleEndian => w.write_i64_le(*v),
                    NbtEncoding::NetworkLittleEndian => w.write_var_i64(*v),
                }
            }
        }
    }
}

fn read_tag_payload(
    r: &mut ByteReader<'_>,
    tag_id: u8,
    enc: NbtEncoding,
    max_depth: usize,
    depth_left: usize,
    nodes_left: &mut usize,
) -> Result<Tag> {
    if *nodes_left == 0 {
        return Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES));
    }
    *nodes_left -= 1;
    match tag_id {
        1 => Ok(Tag::Byte(r.read_i8()?)),
        2 => Ok(Tag::Short(r.read_i16_le()?)),
        3 => Ok(Tag::Int(match enc {
            NbtEncoding::LittleEndian => r.read_i32_le()?,
            NbtEncoding::NetworkLittleEndian => r.read_var_i32()?,
        })),
        4 => Ok(Tag::Long(match enc {
            NbtEncoding::LittleEndian => r.read_i64_le()?,
            NbtEncoding::NetworkLittleEndian => r.read_var_i64()?,
        })),
        5 => Ok(Tag::Float(r.read_f32_le()?)),
        6 => Ok(Tag::Double(r.read_f64_le()?)),
        7 => {
            let len = read_len(r, enc)?;
            Ok(Tag::ByteArray(r.read_slice(len)?.to_vec()))
        }
        8 => read_string_tag(r, enc),
        9 => {
            if depth_left == 0 {
                return Err(NbtError::MaxDepthExceeded(max_depth));
            }
            let elem_id = r.read_u8()?;
            let len = read_len(r, enc)?;
            // TAG_End is a valid element type only for an empty list.
            if elem_id > 12 || (elem_id == 0 && len != 0) {
                return Err(NbtError::UnknownTag(elem_id));
            }
            // Even scalar items cost one node each. Reject impossible counts
            // before allocating a vector or reading the first payload.
            if len > *nodes_left {
                return Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES));
            }
            let mut items = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                items.push(read_tag_payload(
                    r,
                    elem_id,
                    enc,
                    max_depth,
                    depth_left - 1,
                    nodes_left,
                )?);
            }
            Ok(Tag::List(items))
        }
        10 => {
            if depth_left == 0 {
                return Err(NbtError::MaxDepthExceeded(max_depth));
            }
            let mut map = BTreeMap::new();
            loop {
                let child_id = r.read_u8()?;
                if child_id == 0 {
                    break;
                }
                let key = read_string(r, enc)?;
                let std::collections::btree_map::Entry::Vacant(field) = map.entry(key) else {
                    return Err(NbtError::DuplicateCompoundKey);
                };
                let val =
                    read_tag_payload(r, child_id, enc, max_depth, depth_left - 1, nodes_left)?;
                field.insert(val);
            }
            Ok(Tag::Compound(map))
        }
        11 => {
            let len = read_len(r, enc)?;
            let mut vals = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                vals.push(match enc {
                    NbtEncoding::LittleEndian => r.read_i32_le()?,
                    NbtEncoding::NetworkLittleEndian => r.read_var_i32()?,
                });
            }
            Ok(Tag::IntArray(vals))
        }
        12 => {
            let len = read_len(r, enc)?;
            let mut vals = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                vals.push(match enc {
                    NbtEncoding::LittleEndian => r.read_i64_le()?,
                    NbtEncoding::NetworkLittleEndian => r.read_var_i64()?,
                });
            }
            Ok(Tag::LongArray(vals))
        }
        other => Err(NbtError::UnknownTag(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_compound() -> Tag {
        let mut m = BTreeMap::new();
        m.insert("b".into(), Tag::Byte(1));
        m.insert("s".into(), Tag::Short(-12));
        m.insert("i".into(), Tag::Int(-123_456));
        m.insert("l".into(), Tag::Long(9_876_543_210));
        m.insert("f".into(), Tag::Float(3.5));
        m.insert("d".into(), Tag::Double(-2.25));
        m.insert("ba".into(), Tag::ByteArray(vec![1, 2, 3]));
        m.insert("str".into(), Tag::String("pale_garden".into()));
        m.insert(
            "raw_str".into(),
            Tag::RawString(vec![0xFF, 0x00, 0x80, 0x41]),
        );
        m.insert("list".into(), Tag::List(vec![Tag::Int(1), Tag::Int(2)]));
        m.insert("ia".into(), Tag::IntArray(vec![-5, 0, 5]));
        m.insert("la".into(), Tag::LongArray(vec![-9, 9]));
        Tag::Compound(m)
    }

    #[test]
    fn truncated_roots_never_decode_as_complete() {
        for enc in [NbtEncoding::LittleEndian, NbtEncoding::NetworkLittleEndian] {
            let mut w = ByteWriter::new();
            write_named_root(&mut w, "world", &sample_compound(), enc).unwrap();
            for n in 0..w.len() {
                assert!(
                    read_named_root(
                        &mut ByteReader::new(&w.as_bytes()[..n]),
                        enc,
                        DEFAULT_MAX_DEPTH
                    )
                    .is_err(),
                    "{enc:?} at {n}"
                );
            }
        }
    }

    #[test]
    fn caller_cannot_disable_the_depth_budget() {
        let mut data = [10, 0, 0].repeat(DEFAULT_MAX_DEPTH + 1);
        data.extend(vec![0; DEFAULT_MAX_DEPTH + 1]);
        assert!(matches!(
            read_named_root(
                &mut ByteReader::new(&data),
                NbtEncoding::LittleEndian,
                usize::MAX
            ),
            Err(NbtError::MaxDepthExceeded(DEFAULT_MAX_DEPTH))
        ));
    }

    #[test]
    fn roundtrip_disk_and_network_le() {
        let tag = sample_compound();
        for enc in [NbtEncoding::LittleEndian, NbtEncoding::NetworkLittleEndian] {
            let mut w = ByteWriter::new();
            write_named_root(&mut w, "root", &tag, enc).unwrap();
            let mut r = ByteReader::new(w.as_bytes());
            let (name, decoded) = read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH).unwrap();
            assert_eq!(name, "root");
            assert_eq!(decoded, tag);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn level_dat_header_roundtrip_and_mismatch_error() {
        let mut root = BTreeMap::new();
        root.insert("StorageVersion".into(), Tag::Int(10));
        root.insert("LevelName".into(), Tag::String("Test".into()));
        let dat = LevelDat {
            storage_version: 10,
            root,
        };
        let mut bytes = encode_level_dat(&dat).unwrap();
        assert_eq!(decode_level_dat(&bytes).unwrap(), dat);
        bytes.push(0xFF);
        assert!(matches!(
            decode_level_dat(&bytes),
            Err(NbtError::LevelDatLengthMismatch { .. })
        ));
    }

    #[test]
    fn canonical_hash_handles_unknown_and_sorted_states() {
        let empty = BTreeMap::new();
        assert_eq!(
            canonical_block_state_hash("minecraft:unknown", &empty),
            Ok(-2)
        );
        let mut s1 = BTreeMap::new();
        s1.insert("z_prop".into(), Tag::Byte(1));
        s1.insert("a_prop".into(), Tag::Int(2));
        let mut s2 = BTreeMap::new();
        s2.insert("a_prop".into(), Tag::Int(2));
        s2.insert("z_prop".into(), Tag::Byte(1));
        assert_eq!(
            canonical_block_state_hash("minecraft:test", &s1).unwrap(),
            canonical_block_state_hash("minecraft:test", &s2).unwrap()
        );
    }

    #[test]
    fn disk_budget_matches_encoded_length_and_includes_prior_roots() {
        let tag = sample_compound();
        let Tag::Compound(ref map) = tag else {
            panic!("expected compound")
        };
        let mut expected = ByteWriter::new();
        write_named_root(&mut expected, "", &tag, NbtEncoding::LittleEndian).unwrap();
        let mut w = ByteWriter::new();
        write_disk_compound(&mut w, map, expected.len()).unwrap();
        assert_eq!(w.as_bytes(), expected.as_bytes());
        let len = 2 * expected.len();
        assert_eq!(
            write_disk_compound(&mut w, map, len - 1),
            Err(NbtError::OutputTooLarge {
                len,
                limit: len - 1
            })
        );
        assert_eq!(w.as_bytes(), expected.as_bytes());
        write_disk_compound(&mut w, map, len).unwrap();
        assert_eq!(w.len(), len);
    }

    #[test]
    fn invalid_values_leave_existing_bytes_unchanged() {
        let large = "é".repeat(32768);
        let mixed = Tag::List(vec![Tag::Byte(1), Tag::Int(2)]);
        let invalid = [
            Tag::String(large.clone()),
            Tag::RawString(vec![0xff; DEFAULT_MAX_STRING_LEN + 1]),
            Tag::Compound(BTreeMap::from([(large.clone(), Tag::Byte(0))])),
            Tag::ByteArray(vec![0; DEFAULT_MAX_ARRAY_LEN + 1]),
        ];
        for enc in [NbtEncoding::LittleEndian, NbtEncoding::NetworkLittleEndian] {
            let mut w = ByteWriter::new();
            w.write_u8(0xab);
            assert_eq!(
                write_named_root(&mut w, "", &mixed, enc),
                Err(NbtError::MixedList {
                    index: 1,
                    expected: 1,
                    actual: 3
                })
            );
            assert!(write_named_root(&mut w, &large, &Tag::Int(1), enc).is_err());
            for tag in &invalid {
                assert!(write_named_root(&mut w, "", tag, enc).is_err());
            }
            assert_eq!(w.as_bytes(), &[0xab]);
        }
        let map = BTreeMap::from([("field".to_owned(), mixed)]);
        assert!(matches!(
            canonical_block_state_hash("test", &map),
            Err(NbtError::MixedList { .. })
        ));
        assert!(canonical_block_state_hash(&large, &BTreeMap::new()).is_err());
        assert!(matches!(
            encode_level_dat(&LevelDat {
                storage_version: 10,
                root: map
            }),
            Err(NbtError::MixedList { .. })
        ));
    }

    #[test]
    fn valid_string_limits_and_shared_wire_type_roundtrip() {
        let tag = Tag::List(vec![
            Tag::String("s".repeat(DEFAULT_MAX_STRING_LEN)),
            Tag::RawString(vec![0xff; DEFAULT_MAX_STRING_LEN]),
        ]);
        for enc in [NbtEncoding::LittleEndian, NbtEncoding::NetworkLittleEndian] {
            let mut w = ByteWriter::new();
            write_named_root(&mut w, "", &tag, enc).unwrap();
            let mut r = ByteReader::new(w.as_bytes());
            assert_eq!(
                read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH).unwrap().1,
                tag
            );
            assert!(r.is_empty());
        }
    }

    #[test]
    fn writer_counts_the_root_and_limits_nested_containers() {
        let enc = NbtEncoding::LittleEndian;
        let mut tag = Tag::Byte(1);
        for _ in 0..DEFAULT_MAX_DEPTH {
            tag = Tag::List(vec![tag]);
        }
        let mut w = ByteWriter::new();
        write_named_root(&mut w, "", &tag, enc).unwrap();
        let mut reader = ByteReader::new(w.as_bytes());
        assert_eq!(
            read_named_root(&mut reader, enc, DEFAULT_MAX_DEPTH)
                .unwrap()
                .1,
            tag
        );
        let before = w.len();
        let nested = Tag::Compound(BTreeMap::from([("deep".into(), tag)]));
        assert_eq!(
            write_named_root(&mut w, "", &nested, enc),
            Err(NbtError::MaxDepthExceeded(DEFAULT_MAX_DEPTH))
        );
        let many = Tag::List(vec![Tag::Byte(0); DEFAULT_MAX_NODES]);
        assert_eq!(
            write_named_root(&mut w, "", &many, enc),
            Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES))
        );
        assert_eq!(w.len(), before);
    }

    #[test]
    fn rejects_excessive_nesting() {
        let mut raw = Vec::new();
        for _ in 0..80 {
            raw.extend_from_slice(&[10, 0, 0]);
        }
        let mut r = ByteReader::new(&raw);
        assert!(matches!(
            read_named_root(&mut r, NbtEncoding::LittleEndian, 16),
            Err(NbtError::MaxDepthExceeded(_))
        ));
    }
}
