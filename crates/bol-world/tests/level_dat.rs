//! Integration tests for the `level.dat` header/NBT codec, bounded file I/O,
//! and atomic writes (`IMPL-028`).

use bol_core::TargetVersion;
use bol_nbt::{NbtError, Tag};
use bol_world::level_dat::{
    GENERATOR_FLAT, GENERATOR_INFINITE, LEVEL_DAT_FILE_NAME, LEVEL_DAT_HEADER_LEN,
    LEVEL_DAT_NETWORK_VERSION_MODERN, LEVEL_DAT_VERSION_MODERN, LevelDat, LevelDatError,
    LevelDatFileError, MAX_LEVEL_DAT_BYTES, MAX_LEVEL_DAT_FILE_BYTES, WorldCreationOptions,
    WorldGenerator, target_version_array,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Independent clean-room synthetic `level.dat` fixture (no BDS files):
/// header `10` + `321`-byte Disk LE NBT root compound with sorted keys
/// (`Difficulty=2`, `GameType=0`, `Generator=2`, `LastPlayed=1700000000`,
/// `LevelName="BOL Test World"`, `NetworkVersion=766`,
/// `RandomSeed=-123456789`, spawn `(10, 68, -24)`, `StorageVersion=10`,
/// `Time=0`, `generatorName="flat"`, `generatorOptions="2;7,2x3,2;1"`,
/// `lastOpenedWithVersion=[1, 21, 50, 0, 0]`).
const GOLDEN_LEVEL_DAT_HEX: &str = concat!(
    "0a000000410100000a0000030a00446966666963756c74790200000003080047616d6554797065000000000309004765",
    "6e657261746f7202000000040a004c617374506c6179656400f15365000000000809004c6576656c4e616d650e00424f",
    "4c205465737420576f726c64030e004e6574776f726b56657273696f6efe020000040a0052616e646f6d53656564eb32",
    "a4f8ffffffff030600537061776e580a000000030600537061776e5944000000030600537061776e5ae8ffffff030e00",
    "53746f7261676556657273696f6e0a00000004040054696d650000000000000000080d0067656e657261746f724e616d",
    "650400666c617408100067656e657261746f724f7074696f6e730b00323b372c3278332c323b310915006c6173744f70",
    "656e65645769746856657273696f6e0305000000010000001500000032000000000000000000000000",
);

fn hex_bytes(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).expect("ascii hex"), 16)
                .expect("valid hex byte")
        })
        .collect()
}

fn golden_level_dat() -> (Vec<u8>, LevelDat) {
    let bytes = hex_bytes(GOLDEN_LEVEL_DAT_HEX);
    let dat = LevelDat::decode(&bytes).expect("decode golden fixture");
    (bytes, dat)
}

fn temp_dir(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "bol-world-level-dat-{name}-{}-{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn golden_level_dat_roundtrips_and_exposes_metadata() {
    let (bytes, dat) = golden_level_dat();
    assert_eq!(bytes.len(), 329);
    assert_eq!(
        &bytes[..4],
        LEVEL_DAT_VERSION_MODERN.to_le_bytes().as_slice()
    );
    assert_eq!(&bytes[4..8], 321i32.to_le_bytes().as_slice());
    // Root compound marker `TAG_Compound`, empty root name, then tags.
    assert_eq!(
        &bytes[LEVEL_DAT_HEADER_LEN..LEVEL_DAT_HEADER_LEN + 3],
        &[10, 0, 0]
    );
    assert_eq!(*bytes.last().expect("non-empty"), 0, "root TAG_End");

    assert_eq!(dat.format_version, LEVEL_DAT_VERSION_MODERN);
    assert_eq!(dat.level_name(), Some("BOL Test World"));
    assert_eq!(dat.storage_version(), Some(10));
    assert_eq!(dat.network_version(), Some(766));
    assert_eq!(dat.game_type(), Some(0));
    assert_eq!(dat.difficulty(), Some(2));
    assert_eq!(dat.generator(), Some(2));
    assert_eq!(dat.random_seed(), Some(-123_456_789));
    assert_eq!(dat.spawn_position(), Some([10, 68, -24]));
    assert_eq!(dat.time(), Some(0));
    assert_eq!(dat.last_played(), Some(1_700_000_000));
    assert_eq!(dat.generator_name(), Some("flat"));
    assert_eq!(dat.generator_options(), Some("2;7,2x3,2;1"));
    assert_eq!(dat.last_opened_with_version(), Some(vec![1, 21, 50, 0, 0]));

    assert_eq!(dat.encode().expect("encode golden"), bytes);

    // Minimal empty root compound is still a valid `level.dat`.
    let minimal = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: BTreeMap::new(),
    };
    let minimal_bytes = minimal.encode().expect("encode minimal");
    assert_eq!(minimal_bytes, vec![10, 0, 0, 0, 4, 0, 0, 0, 10, 0, 0, 0]);
    assert_eq!(
        LevelDat::decode(&minimal_bytes).expect("decode minimal"),
        minimal
    );
}

#[test]
fn level_dat_accessors_return_none_for_missing_or_wrong_types() {
    let empty = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: BTreeMap::new(),
    };
    assert_eq!(empty.level_name(), None);
    assert_eq!(empty.storage_version(), None);
    assert_eq!(empty.network_version(), None);
    assert_eq!(empty.game_type(), None);
    assert_eq!(empty.difficulty(), None);
    assert_eq!(empty.generator(), None);
    assert_eq!(empty.random_seed(), None);
    assert_eq!(empty.spawn_position(), None);
    assert_eq!(empty.time(), None);
    assert_eq!(empty.last_played(), None);
    assert_eq!(empty.generator_name(), None);
    assert_eq!(empty.generator_options(), None);
    assert_eq!(empty.last_opened_with_version(), None);

    let mut data = BTreeMap::new();
    data.insert("LevelName".to_owned(), Tag::Int(7));
    data.insert("StorageVersion".to_owned(), Tag::Long(10));
    data.insert("NetworkVersion".to_owned(), Tag::String("766".into()));
    data.insert("GameType".to_owned(), Tag::Byte(0));
    data.insert("Difficulty".to_owned(), Tag::Short(2));
    data.insert("Generator".to_owned(), Tag::Long(1));
    data.insert("RandomSeed".to_owned(), Tag::Int(5));
    data.insert("SpawnX".to_owned(), Tag::Int(1));
    data.insert("SpawnY".to_owned(), Tag::Int(2));
    // SpawnZ intentionally missing.
    data.insert("Time".to_owned(), Tag::Int(42)); // legacy Int accepted
    data.insert("LastPlayed".to_owned(), Tag::String("now".into()));
    data.insert("generatorName".to_owned(), Tag::Byte(1));
    data.insert("generatorOptions".to_owned(), Tag::List(vec![]));
    data.insert(
        "lastOpenedWithVersion".to_owned(),
        Tag::List(vec![Tag::Int(1), Tag::String("not-int".into())]),
    );

    let wrong = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data,
    };
    assert_eq!(wrong.level_name(), None);
    assert_eq!(wrong.storage_version(), None);
    assert_eq!(wrong.network_version(), None);
    assert_eq!(wrong.game_type(), None);
    assert_eq!(wrong.difficulty(), None);
    assert_eq!(wrong.generator(), None);
    assert_eq!(wrong.random_seed(), None);
    assert_eq!(wrong.spawn_position(), None);
    assert_eq!(wrong.time(), Some(42));
    assert_eq!(wrong.last_played(), None);
    assert_eq!(wrong.generator_name(), None);
    assert_eq!(wrong.generator_options(), None);
    assert_eq!(wrong.last_opened_with_version(), None);
}

#[test]
fn level_dat_rejects_malformed_headers_and_payloads() {
    assert_eq!(LevelDat::decode(&[]), Err(LevelDatError::TruncatedHeader));
    assert_eq!(
        LevelDat::decode(&[0u8; 7]),
        Err(LevelDatError::TruncatedHeader)
    );

    let mut header_only = Vec::new();
    header_only.extend_from_slice(&10i32.to_le_bytes());
    header_only.extend_from_slice(&0i32.to_le_bytes());
    assert_eq!(
        LevelDat::decode(&header_only),
        Err(LevelDatError::EmptyPayload)
    );

    let mut negative_len = Vec::new();
    negative_len.extend_from_slice(&10i32.to_le_bytes());
    negative_len.extend_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(
        LevelDat::decode(&negative_len),
        Err(LevelDatError::LengthMismatch {
            declared: -1,
            actual: 0
        })
    );

    let mut oversized = Vec::new();
    oversized.extend_from_slice(&10i32.to_le_bytes());
    oversized.extend_from_slice(&((MAX_LEVEL_DAT_BYTES as i32) + 1).to_le_bytes());
    assert_eq!(
        LevelDat::decode(&oversized),
        Err(LevelDatError::PayloadTooLarge {
            len: MAX_LEVEL_DAT_BYTES + 1,
            limit: MAX_LEVEL_DAT_BYTES
        })
    );

    // Declared length does not match the actual buffer.
    let (golden, _) = golden_level_dat();
    let mut wrong_len = golden.clone();
    wrong_len[4..8].copy_from_slice(&322i32.to_le_bytes());
    assert_eq!(
        LevelDat::decode(&wrong_len),
        Err(LevelDatError::LengthMismatch {
            declared: 322,
            actual: 321
        })
    );

    // Extra file bytes without updating the header length.
    let mut extra_file_bytes = golden.clone();
    extra_file_bytes.push(0);
    assert_eq!(
        LevelDat::decode(&extra_file_bytes),
        Err(LevelDatError::LengthMismatch {
            declared: 321,
            actual: 322
        })
    );

    // Header length includes a trailing byte after the root TAG_End.
    let mut trailing_inside_payload = golden;
    trailing_inside_payload.push(0);
    trailing_inside_payload[4..8].copy_from_slice(&322i32.to_le_bytes());
    assert_eq!(
        LevelDat::decode(&trailing_inside_payload),
        Err(LevelDatError::TrailingBytes(1))
    );

    // Root tag is a String, not a Compound.
    let mut non_compound = Vec::new();
    non_compound.extend_from_slice(&10i32.to_le_bytes());
    non_compound.extend_from_slice(&5i32.to_le_bytes());
    non_compound.extend_from_slice(&[0x08, 0, 0, 0, 0]);
    assert_eq!(
        LevelDat::decode(&non_compound),
        Err(LevelDatError::Nbt(NbtError::ExpectedCompoundRoot(8)))
    );

    // Truncated NBT inside a matching declared payload length.
    let mut truncated = Vec::new();
    truncated.extend_from_slice(&10i32.to_le_bytes());
    truncated.extend_from_slice(&3i32.to_le_bytes());
    truncated.extend_from_slice(&[0x0A, 0, 0]);
    assert!(matches!(
        LevelDat::decode(&truncated),
        Err(LevelDatError::Nbt(NbtError::Codec(_)))
    ));

    // Unknown child tag id in the root compound.
    let mut unknown_tag = Vec::new();
    unknown_tag.extend_from_slice(&10i32.to_le_bytes());
    unknown_tag.extend_from_slice(&6i32.to_le_bytes());
    unknown_tag.extend_from_slice(&[0x0A, 0, 0, 0x0D, 0, 0]);
    assert_eq!(
        LevelDat::decode(&unknown_tag),
        Err(LevelDatError::Nbt(NbtError::UnknownTag(13)))
    );
}

#[test]
fn duplicate_fields_fail_without_modifying_the_file() {
    let dir = temp_dir("duplicate-fields");
    let path = dir.join(LEVEL_DAT_FILE_NAME);
    // Format 10, 14-byte payload, two Byte tags with the same name.
    let bytes = [
        10, 0, 0, 0, 14, 0, 0, 0, 10, 0, 0, 1, 1, 0, b'x', 1, 1, 1, 0, b'x', 2, 0,
    ];
    fs::write(&path, bytes).unwrap();
    assert!(matches!(
        LevelDat::read_from_file(&path),
        Err(LevelDatFileError::Codec(LevelDatError::Nbt(
            NbtError::DuplicateCompoundKey
        )))
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn level_dat_encode_cap_and_atomic_write_preserves_existing_file() {
    let dir = temp_dir("atomic");
    let path = dir.join(LEVEL_DAT_FILE_NAME);
    let (golden, dat) = golden_level_dat();
    dat.write_to_file(&path).expect("write golden level.dat");
    assert_eq!(fs::read(&path).expect("read golden file"), golden);

    let mut invalid = dat.clone();
    invalid
        .data
        .insert("mixed".into(), Tag::List(vec![Tag::Int(1), Tag::Long(2)]));
    assert!(matches!(
        invalid.write_to_file(&path),
        Err(LevelDatFileError::Codec(LevelDatError::Nbt(
            NbtError::MixedList { index: 1, .. }
        )))
    ));
    assert_eq!(fs::read(&path).unwrap(), golden);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

    let mut huge_data = BTreeMap::new();
    huge_data.insert(
        "Pad".to_owned(),
        Tag::ByteArray(vec![0u8; MAX_LEVEL_DAT_BYTES]),
    );
    let huge = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: huge_data,
    };
    assert!(matches!(
        huge.encode(),
        Err(LevelDatError::PayloadTooLarge { limit, .. }) if limit == MAX_LEVEL_DAT_BYTES
    ));
    assert!(matches!(
        huge.write_to_file(&path),
        Err(LevelDatFileError::Codec(
            LevelDatError::PayloadTooLarge { .. }
        ))
    ));
    // The existing valid file must be untouched after encode rejection.
    assert_eq!(fs::read(&path).expect("reread golden file"), golden);
    assert_eq!(
        LevelDat::read_from_file(&path).expect("decode preserved file"),
        dat
    );

    // A smaller valid overwrite must leave no stale temp file behind.
    let replacement = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: BTreeMap::new(),
    };
    replacement
        .write_to_file(&path)
        .expect("overwrite level.dat");
    assert_eq!(
        LevelDat::read_from_file(&path).expect("read replacement"),
        replacement
    );
    let entries: Vec<_> = fs::read_dir(&dir)
        .expect("list temp dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from(LEVEL_DAT_FILE_NAME)]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_write_is_private_and_rejects_non_regular_destinations() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = temp_dir("private-replacement");
    let path = dir.join(LEVEL_DAT_FILE_NAME);
    let (golden, dat) = golden_level_dat();
    dat.write_to_file(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    let link = dir.join("link");
    symlink(&path, &link).unwrap();
    let dangling = dir.join("dangling");
    symlink(dir.join("missing"), &dangling).unwrap();
    let replacement = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: BTreeMap::new(),
    };
    for destination in [&link, &dangling, &dir] {
        assert!(
            matches!(replacement.write_to_file(destination), Err(LevelDatFileError::Io(err)) if err.kind() == std::io::ErrorKind::InvalidInput)
        );
    }
    assert!(link.is_symlink() && dangling.is_symlink());
    assert_eq!(fs::read(&path).unwrap(), golden);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    replacement.write_to_file(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(LevelDat::read_from_file(&path).unwrap(), replacement);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn level_dat_file_io_roundtrip_and_bounds() {
    let dir = temp_dir("files");
    let path = dir.join(LEVEL_DAT_FILE_NAME);
    let (golden, dat) = golden_level_dat();

    match LevelDat::read_from_file(&path) {
        Err(LevelDatFileError::Io(err)) => {
            assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("missing level.dat must be an I/O error, got {other:?}"),
    }

    dat.write_to_file(&path).expect("write level.dat");
    assert_eq!(fs::read(&path).expect("read bytes"), golden);
    assert_eq!(
        LevelDat::read_from_file(&path).expect("read level.dat"),
        dat
    );

    // Malformed on-disk file surfaces the codec error.
    let malformed = dir.join("malformed.dat");
    fs::write(&malformed, [0u8; 4]).expect("write malformed file");
    assert!(matches!(
        LevelDat::read_from_file(&malformed),
        Err(LevelDatFileError::Codec(LevelDatError::TruncatedHeader))
    ));

    // Oversized sparse file is rejected from metadata without reading it.
    let sparse = dir.join("oversized.dat");
    let sparse_file = File::create(&sparse).expect("create sparse file");
    sparse_file
        .set_len(MAX_LEVEL_DAT_FILE_BYTES as u64 + 1)
        .expect("set sparse length");
    drop(sparse_file);
    assert!(matches!(
        LevelDat::read_from_file(&sparse),
        Err(LevelDatFileError::TooLarge { len, limit })
            if len == MAX_LEVEL_DAT_FILE_BYTES as u64 + 1 && limit == MAX_LEVEL_DAT_FILE_BYTES
    ));

    // Writing into a missing parent fails cleanly and creates no file.
    let missing_parent = dir.join("missing").join(LEVEL_DAT_FILE_NAME);
    assert!(matches!(
        dat.write_to_file(&missing_parent),
        Err(LevelDatFileError::Io(_))
    ));
    assert!(!missing_parent.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn new_world_metadata_matches_pinned_pmpm_defaults_and_roundtrips() {
    let mut defaults = WorldCreationOptions::new("Default World", 0);
    assert_eq!(defaults.difficulty, 2);
    assert_eq!(defaults.generator, WorldGenerator::Infinite);
    assert_eq!(defaults.spawn, [256, 70, 256]);
    assert_eq!(defaults.generator_options, "");
    assert_eq!(defaults.target, TargetVersion::PRIMARY);
    assert!(defaults.last_played > 0);
    defaults.last_played = 0;
    assert_eq!(GENERATOR_INFINITE, WorldGenerator::Infinite.legacy_id());
    assert_eq!("normal", WorldGenerator::Infinite.name());
    assert_eq!(GENERATOR_FLAT, WorldGenerator::Flat.legacy_id());
    assert_eq!("flat", WorldGenerator::Flat.name());

    let options = WorldCreationOptions::new("Lifecycle World", -42)
        .with_difficulty(3)
        .with_generator(WorldGenerator::Flat)
        .with_generator_options("2;7,2x3,2;1")
        .with_spawn([11, 72, -33])
        .with_last_played(1_700_123_456)
        .with_target(TargetVersion::V1_21_50);
    let dat = LevelDat::new_world(&options);
    assert_eq!(dat.format_version, LEVEL_DAT_VERSION_MODERN);
    assert_eq!(dat.level_name(), Some("Lifecycle World"));
    assert_eq!(dat.random_seed(), Some(-42));
    assert_eq!(dat.difficulty(), Some(3));
    assert_eq!(dat.generator(), Some(GENERATOR_FLAT));
    assert_eq!(dat.generator_name(), Some("flat"));
    assert_eq!(dat.generator_options(), Some("2;7,2x3,2;1"));
    assert_eq!(dat.spawn_position(), Some([11, 72, -33]));
    assert_eq!(dat.last_played(), Some(1_700_123_456));
    assert_eq!(dat.storage_version(), Some(LEVEL_DAT_VERSION_MODERN));
    assert_eq!(dat.network_version(), Some(766));
    assert_eq!(dat.time(), Some(0));
    assert_eq!(dat.game_type(), Some(0));
    assert_eq!(dat.last_opened_with_version(), Some(vec![1, 21, 50, 0, 0]));

    let expected_tags: [(&str, Tag); 28] = [
        ("DayCycleStopTime", Tag::Int(-1)),
        ("Difficulty", Tag::Int(3)),
        ("ForceGameType", Tag::Byte(0)),
        ("GameType", Tag::Int(0)),
        ("Generator", Tag::Int(GENERATOR_FLAT)),
        ("LastPlayed", Tag::Long(1_700_123_456)),
        ("LevelName", Tag::String("Lifecycle World".into())),
        ("NetworkVersion", Tag::Int(766)),
        ("RandomSeed", Tag::Long(-42)),
        ("SpawnX", Tag::Int(11)),
        ("SpawnY", Tag::Int(72)),
        ("SpawnZ", Tag::Int(-33)),
        ("StorageVersion", Tag::Int(LEVEL_DAT_VERSION_MODERN)),
        ("Time", Tag::Long(0)),
        ("commandsEnabled", Tag::Byte(1)),
        ("eduLevel", Tag::Byte(0)),
        ("falldamage", Tag::Byte(1)),
        ("firedamage", Tag::Byte(1)),
        ("generatorName", Tag::String("flat".into())),
        ("generatorOptions", Tag::String("2;7,2x3,2;1".into())),
        ("hasBeenLoadedInCreative", Tag::Byte(1)),
        ("immutableWorld", Tag::Byte(0)),
        (
            "lastOpenedWithVersion",
            Tag::List(vec![
                Tag::Int(1),
                Tag::Int(21),
                Tag::Int(50),
                Tag::Int(0),
                Tag::Int(0),
            ]),
        ),
        ("lightningLevel", Tag::Float(0.0)),
        ("lightningTime", Tag::Int(0)),
        ("pvp", Tag::Byte(1)),
        ("rainLevel", Tag::Float(0.0)),
        ("rainTime", Tag::Int(0)),
    ];
    for (key, expected) in expected_tags {
        assert_eq!(dat.data.get(key), Some(&expected), "tag {key}");
    }
    assert_eq!(dat.data.get("spawnMobs"), Some(&Tag::Byte(1)));
    assert_eq!(dat.data.get("texturePacksRequired"), Some(&Tag::Byte(0)));
    assert_eq!(dat.data.len(), 30);

    let bytes = dat.encode().expect("encode new world");
    assert_eq!(
        &bytes[..4],
        LEVEL_DAT_VERSION_MODERN.to_le_bytes().as_slice()
    );
    let decoded = LevelDat::decode(&bytes).expect("decode new world");
    assert_eq!(decoded, dat);
    decoded.validate_world_metadata().expect("valid new world");

    let mut saved = dat.clone();
    saved.data.insert("Time".to_owned(), Tag::Long(6000));
    saved.mark_saved(TargetVersion::V1_21_51);
    assert_eq!(saved.storage_version(), Some(LEVEL_DAT_VERSION_MODERN));
    assert_eq!(
        saved.network_version(),
        Some(LEVEL_DAT_NETWORK_VERSION_MODERN)
    );
    assert_eq!(
        saved.last_opened_with_version(),
        Some(vec![1, 21, 51, 0, 0])
    );
    assert_eq!(saved.time(), Some(6000));
    assert_eq!(
        target_version_array(TargetVersion::V1_21_50),
        [1, 21, 50, 0, 0]
    );
    assert_eq!(
        target_version_array(TargetVersion::V1_21_51),
        [1, 21, 51, 0, 0]
    );
}

#[test]
fn world_metadata_validation_requires_versions_and_rejects_future_ones() {
    let mut dat =
        LevelDat::new_world(&WorldCreationOptions::new("Validate", 1).with_last_played(0));

    dat.data.remove("StorageVersion");
    assert_eq!(
        dat.validate_world_metadata(),
        Err(LevelDatError::MissingRequiredTag("StorageVersion"))
    );
    dat.data.insert("StorageVersion".to_owned(), Tag::Long(10));
    assert_eq!(
        dat.validate_world_metadata(),
        Err(LevelDatError::MissingRequiredTag("StorageVersion"))
    );

    dat.data.insert("StorageVersion".to_owned(), Tag::Int(11));
    assert_eq!(
        dat.validate_world_metadata(),
        Err(LevelDatError::UnsupportedStorageVersion {
            found: 11,
            supported: LEVEL_DAT_VERSION_MODERN
        })
    );

    dat.data.insert(
        "StorageVersion".to_owned(),
        Tag::Int(LEVEL_DAT_VERSION_MODERN),
    );
    dat.data.remove("NetworkVersion");
    assert_eq!(
        dat.validate_world_metadata(),
        Err(LevelDatError::MissingRequiredTag("NetworkVersion"))
    );

    dat.data.insert("NetworkVersion".to_owned(), Tag::Int(767));
    assert_eq!(
        dat.validate_world_metadata(),
        Err(LevelDatError::UnsupportedNetworkVersion {
            found: 767,
            supported: LEVEL_DAT_NETWORK_VERSION_MODERN
        })
    );

    // Older storage/network versions are accepted for legacy worlds.
    dat.data.insert("StorageVersion".to_owned(), Tag::Int(9));
    dat.data.insert("NetworkVersion".to_owned(), Tag::Int(700));
    assert_eq!(dat.validate_world_metadata(), Ok(()));
    assert_eq!(LEVEL_DAT_NETWORK_VERSION_MODERN, 766);
}
