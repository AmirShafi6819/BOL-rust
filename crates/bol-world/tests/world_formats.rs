//! Integration tests for Bedrock `Data3D` (`0x2B`) biome sections and `level.dat` codecs.

use bol_nbt::Tag;
use bol_world::{
    BIOME_SECTION_INHERIT_HEADER, BiomeSection, Data3D, LEVEL_DAT_VERSION_MODERN, LevelDat,
    LevelDatError, MAX_BIOME_SECTIONS, SUBCHUNK_VOLUME, SubChunkError, yzx_index,
};
use std::collections::BTreeMap;

#[test]
fn data3d_round_trip_with_uniform_paletted_and_inherit() {
    let mut heightmap = [0i16; 256];
    heightmap[0] = 64;
    heightmap[(5 << 4) | 3] = 128;

    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(2, 4, 9)] = 2;
    indices[yzx_index(15, 15, 15)] = 1;

    let mut sections = vec![
        BiomeSection::uniform(1), // plains
        BiomeSection::Paletted {
            bits_per_block: 2,
            palette: vec![1, 4, 42], // plains, forest, ocean
            indices,
        },
        BiomeSection::Inherit, // inherits section 1
    ];
    sections.resize(24, BiomeSection::Inherit);

    let data = Data3D {
        heightmap,
        biome_sections: sections,
    };

    let bytes = data.encode().unwrap();
    let decoded = Data3D::decode(&bytes).unwrap();
    assert_eq!(decoded, data);
    assert_eq!(decoded.height_at(3, 5), Some(128));
    assert_eq!(decoded.height_at(16, 0), None);
    assert_eq!(decoded.biome_at(0, 0, 0, 0), Some(1));
    assert_eq!(decoded.biome_at(1, 2, 4, 9), Some(42));
    assert_eq!(decoded.biome_at(2, 2, 4, 9), Some(42));
    assert_eq!(decoded.biome_at(23, 15, 15, 15), Some(4));
    assert_eq!(decoded.biome_at(24, 0, 0, 0), None);
}

#[test]
fn data3d_golden_uniform_and_inherit_bytes() {
    let data = Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![BiomeSection::uniform(1), BiomeSection::Inherit],
    };
    let bytes = data.encode().unwrap();
    // 512-byte heightmap + even bpb=0 header [0x00] + i32 LE biome 1 + inherit header [0xFF]
    assert_eq!(bytes.len(), 512 + 5 + 1);
    assert_eq!(
        &bytes[512..],
        &[0x00, 0x01, 0x00, 0x00, 0x00, BIOME_SECTION_INHERIT_HEADER]
    );

    // PMMP decodes the inherit sentinel from `header >> 1 == 127`, so 0xFE
    // is accepted on read too.
    let mut sentinel_fe = vec![0u8; 512];
    sentinel_fe.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00, 0xFE]);
    let decoded = Data3D::decode(&sentinel_fe).unwrap();
    assert_eq!(
        decoded.biome_sections,
        vec![BiomeSection::uniform(1), BiomeSection::Inherit]
    );
}

#[test]
fn data3d_rejects_truncated_and_excess_sections() {
    assert!(matches!(
        Data3D::decode(&[0u8; 511]),
        Err(SubChunkError::TruncatedHeightmap)
    ));

    let mut too_many = vec![0u8; 512];
    too_many.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00]);
    too_many.extend(std::iter::repeat_n(
        BIOME_SECTION_INHERIT_HEADER,
        MAX_BIOME_SECTIONS,
    ));
    assert!(matches!(
        Data3D::decode(&too_many),
        Err(SubChunkError::TooManyBiomeSections(33))
    ));

    // Invalid bpb value (7 << 1 = 14 -> bpb 7, not a valid width).
    let mut bad_bpb = vec![0u8; 512];
    bad_bpb.push(7 << 1);
    assert!(matches!(
        Data3D::decode(&bad_bpb),
        Err(SubChunkError::InvalidBitsPerBlock(7))
    ));

    // A leading inherit sentinel has no previous section to copy.
    let mut leading_inherit = vec![0u8; 512];
    leading_inherit.push(BIOME_SECTION_INHERIT_HEADER);
    assert!(matches!(
        Data3D::decode(&leading_inherit),
        Err(SubChunkError::InvalidBiomeHeader(
            BIOME_SECTION_INHERIT_HEADER
        ))
    ));

    // A truncated even-header bpb=2 section reports a codec error, not a
    // header-format rejection.
    let mut truncated_bpb2 = vec![0u8; 512];
    truncated_bpb2.push(2 << 1);
    assert!(matches!(
        Data3D::decode(&truncated_bpb2),
        Err(SubChunkError::Codec(_))
    ));
}

#[test]
fn data3d_non_pow2_bpb_and_edge_cases() {
    // 3 bpb => 10 entries/word, 410 words (non-power-of-two padding test).
    let mut indices = vec![0u16; SUBCHUNK_VOLUME];
    indices[yzx_index(0, 0, 0)] = 5;
    indices[yzx_index(15, 15, 15)] = 3;
    let sec3 = BiomeSection::Paletted {
        bits_per_block: 3,
        palette: vec![1, 2, 3, 4, 5, 6],
        indices,
    };
    let d3 = Data3D {
        heightmap: [0i16; 256],
        biome_sections: vec![sec3, BiomeSection::Inherit],
    };
    let decoded = Data3D::decode(&d3.encode().unwrap()).unwrap();
    assert_eq!(decoded.biome_at(0, 0, 0, 0), Some(6));
    assert_eq!(decoded.biome_at(0, 15, 15, 15), Some(4));
    assert_eq!(decoded.biome_at(1, 0, 0, 0), Some(6));
    assert_eq!(decoded.biome_at(1, 15, 15, 15), Some(4));

    // bpb == 0 with non-zero index rejected on encode.
    let bad_zero = BiomeSection::Paletted {
        bits_per_block: 0,
        palette: vec![1],
        indices: {
            let mut v = vec![0u16; SUBCHUNK_VOLUME];
            v[10] = 1;
            v
        },
    };
    assert!(
        Data3D {
            heightmap: [0i16; 256],
            biome_sections: vec![bad_zero],
        }
        .encode()
        .is_err()
    );
}

#[test]
fn level_dat_round_trip_and_accessors() {
    let mut data = BTreeMap::new();
    data.insert("LevelName".to_owned(), Tag::String("BOL Test".to_owned()));
    data.insert(
        "StorageVersion".to_owned(),
        Tag::Int(LEVEL_DAT_VERSION_MODERN),
    );
    data.insert("GameType".to_owned(), Tag::Int(0));
    data.insert("Generator".to_owned(), Tag::Int(1));
    data.insert("RandomSeed".to_owned(), Tag::Long(-123_456_789));
    data.insert("SpawnX".to_owned(), Tag::Int(10));
    data.insert("SpawnY".to_owned(), Tag::Int(68));
    data.insert("SpawnZ".to_owned(), Tag::Int(-24));

    let ld = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data,
    };
    let bytes = ld.encode().unwrap();
    assert_eq!(&bytes[0..4], &10i32.to_le_bytes());
    let declared_len = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
    assert_eq!(declared_len as usize, bytes.len() - 8);

    let decoded = LevelDat::decode(&bytes).unwrap();
    assert_eq!(decoded, ld);
    assert_eq!(decoded.level_name(), Some("BOL Test"));
    assert_eq!(decoded.storage_version(), Some(10));
    assert_eq!(decoded.game_type(), Some(0));
    assert_eq!(decoded.generator(), Some(1));
    assert_eq!(decoded.random_seed(), Some(-123_456_789));
    assert_eq!(decoded.spawn_position(), Some([10, 68, -24]));
}

#[test]
fn level_dat_rejects_bad_headers_and_trailing_bytes() {
    assert!(matches!(
        LevelDat::decode(&[0u8; 7]),
        Err(LevelDatError::TruncatedHeader)
    ));

    let ld = LevelDat {
        format_version: LEVEL_DAT_VERSION_MODERN,
        data: BTreeMap::new(),
    };
    let mut bad_len = ld.encode().unwrap();
    bad_len[4..8].copy_from_slice(&999i32.to_le_bytes());
    assert!(matches!(
        LevelDat::decode(&bad_len),
        Err(LevelDatError::LengthMismatch { .. })
    ));

    let mut trailing = ld.encode().unwrap();
    trailing.push(0x00);
    let new_len = (trailing.len() - 8) as i32;
    trailing[4..8].copy_from_slice(&new_len.to_le_bytes());
    assert!(matches!(
        LevelDat::decode(&trailing),
        Err(LevelDatError::TrailingBytes(1))
    ));
}
