//! Independent byte fixtures; these must not pass through the encoder.

use bol_codec::ByteReader;
use bol_nbt::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES, NbtEncoding, NbtError, Tag, read_named_root};
use std::collections::BTreeMap;

use NbtEncoding::{LittleEndian as Disk, NetworkLittleEndian as Network};

#[test]
fn duplicate_is_rejected_before_the_second_payload() {
    // Byte x followed by a Short x. Reject even if the Short is truncated.
    let cases: &[(NbtEncoding, &[u8])] = &[
        (Disk, &[10, 0, 0, 1, 1, 0, b'x', 7, 2, 1, 0, b'x']),
        (Network, &[10, 0, 1, 1, b'x', 7, 2, 1, b'x']),
    ];
    for &(enc, prefix) in cases {
        for suffix in [&[][..], &[0x34, 0x12, 0]] {
            let bytes = [prefix, suffix].concat();
            let mut r = ByteReader::new(&bytes);
            assert_eq!(
                read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH),
                Err(NbtError::DuplicateCompoundKey)
            );
            assert_eq!(r.remaining(), suffix.len());
        }
    }
}

#[test]
fn nested_duplicates_are_scoped_to_their_own_compound() {
    // A nested unnamed compound with two unnamed Byte fields.
    let invalid: &[(NbtEncoding, &[u8])] = &[
        (Disk, &[10, 0, 0, 10, 0, 0, 1, 0, 0, 1, 1, 0, 0, 2, 0, 0]),
        (Network, &[10, 0, 10, 0, 1, 0, 1, 1, 0, 2, 0, 0]),
    ];
    for &(enc, bytes) in invalid {
        assert_eq!(
            read_named_root(&mut ByteReader::new(bytes), enc, DEFAULT_MAX_DEPTH),
            Err(NbtError::DuplicateCompoundKey)
        );
    }
    // Two adjacent roots. Each has a child named x containing its own x.
    let valid: &[(NbtEncoding, &[u8])] = &[
        (Disk, &[10, 0, 0, 10, 1, 0, b'x', 1, 1, 0, b'x', 9, 0, 0]),
        (Network, &[10, 0, 10, 1, b'x', 1, 1, b'x', 9, 0, 0]),
    ];
    let inner = Tag::Compound(BTreeMap::from([("x".into(), Tag::Byte(9))]));
    let expected = Tag::Compound(BTreeMap::from([("x".into(), inner)]));
    for &(enc, bytes) in valid {
        let pair = bytes.repeat(2);
        let mut r = ByteReader::new(&pair);
        for _ in 0..2 {
            assert_eq!(
                read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH).unwrap().1,
                expected
            );
        }
        assert!(r.is_empty());
    }
}

#[test]
fn empty_list_accepts_known_types_and_end_only() {
    for id in 0..=u8::MAX {
        let disk = [9, 0, 0, id, 0, 0, 0, 0];
        let network = [9, 0, id, 0];
        for (enc, bytes) in [(Disk, disk.as_slice()), (Network, network.as_slice())] {
            let mut r = ByteReader::new(bytes);
            let result = read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH);
            if id <= 12 {
                assert_eq!(result, Ok((String::new(), Tag::List(Vec::new()))));
            } else {
                assert_eq!(result, Err(NbtError::UnknownTag(id)));
            }
            assert!(r.is_empty());
        }
    }
    for (enc, bytes) in [
        (Disk, &[9, 0, 0, 0, 1, 0, 0, 0][..]),
        (Network, &[9, 0, 0, 2][..]),
    ] {
        assert_eq!(
            read_named_root(&mut ByteReader::new(bytes), enc, DEFAULT_MAX_DEPTH),
            Err(NbtError::UnknownTag(0))
        );
    }
}

#[test]
fn list_budget_accounts_for_enclosing_tags_before_reading_items() {
    // A root compound and its list consume two nodes. 262143 items would
    // exceed the remaining budget by one. The final byte must stay unread.
    assert_eq!(DEFAULT_MAX_NODES, 262_144);
    let cases: &[(NbtEncoding, &[u8])] = &[
        (Disk, &[10, 0, 0, 9, 0, 0, 1, 0xff, 0xff, 3, 0, 42]),
        (Network, &[10, 0, 9, 0, 1, 0xfe, 0xff, 0x1f, 42]),
    ];
    for &(enc, bytes) in cases {
        let mut r = ByteReader::new(bytes);
        assert_eq!(
            read_named_root(&mut r, enc, DEFAULT_MAX_DEPTH),
            Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES))
        );
        assert_eq!(r.read_u8().unwrap(), 42);
    }
    // At the exact limit, the first item is consumed before truncation.
    let mut r = ByteReader::new(&[10, 0, 0, 9, 0, 0, 1, 0xfe, 0xff, 3, 0, 42]);
    assert!(matches!(
        read_named_root(&mut r, Disk, DEFAULT_MAX_DEPTH),
        Err(NbtError::Codec(_))
    ));
    assert!(r.is_empty());
}
