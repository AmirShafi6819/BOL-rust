//! Integration tests for modern Bedrock actor storage (`IMPL-031`):
//! `digp` chunk digests, global `actorprefix` records, storage-key derivation,
//! non-UTF-8 embedded keys, and (with `leveldb-storage`) on-disk
//! `WorldDirectory` persistence.

use bol_nbt::Tag;
use bol_world::{
    ACTOR_DIGEST_VERSION_TAG, ACTOR_PREFIX, ActorDigest, ActorError, ActorRecord, ActorStorageKey,
    MAX_LEGACY_ENTITY_BYTES, decode_actor_digest, decode_actor_digest_version,
    decode_actor_storage_key, decode_legacy_actors, derive_actor_storage_key, encode_actor_digest,
    encode_actor_digest_version, encode_actor_storage_key, encode_legacy_actors,
};

fn key(suffix: u64) -> ActorStorageKey {
    ActorStorageKey::from_bytes(suffix.to_le_bytes())
}

#[test]
fn modern_actor_storage_codec_roundtrips_and_rejects_malformed_data() {
    let unique_id = 0x0000_0001_0000_000A_i64;
    let mut zombie = ActorRecord::new();
    zombie.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
    let zombie_key = zombie.stamp_new_actor(unique_id).expect("stamp zombie");
    assert_eq!(zombie_key, derive_actor_storage_key(unique_id, true));
    assert_eq!(zombie.unique_id(), Some(unique_id));
    assert_eq!(zombie.storage_key(), Some(zombie_key));

    // Formula A key bytes are non-UTF-8, so the embedded StorageKey survives
    // as a RawString payload and the whole record round-trips byte-for-byte.
    let encoded_record = zombie.encode().expect("encode record");
    let decoded_zombie = ActorRecord::decode(&encoded_record).expect("decode record");
    assert_eq!(decoded_zombie, zombie);
    assert_eq!(decoded_zombie.storage_key(), Some(zombie_key));

    // Formula B (no internalComponents) derives from the low 32 bits LE.
    let mut painting = ActorRecord::new();
    painting.insert("UniqueID", Tag::Long(42));
    let painting_key = painting.storage_key().expect("painting key");
    assert_eq!(painting_key, derive_actor_storage_key(42, false));
    assert_eq!(
        painting_key.to_bytes(),
        [0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );

    // Global actor keys are `actorprefix` + the 8 storage-key bytes.
    let actor_key = encode_actor_storage_key(zombie_key);
    assert_eq!(actor_key.len(), ACTOR_PREFIX.len() + 8);
    assert!(actor_key.starts_with(b"actorprefix"));
    assert_eq!(decode_actor_storage_key(&actor_key), Some(zombie_key));
    assert_eq!(decode_actor_storage_key(b"actorprefix-short"), None);

    // Chunk digests are flat 8-byte concatenations, unique and ordered.
    let raw_digest = encode_actor_digest(&[zombie_key, painting_key]).expect("encode digest");
    assert_eq!(raw_digest.len(), 16);
    let digest = ActorDigest::decode(&raw_digest).expect("decode digest");
    assert_eq!(digest.keys(), &[zombie_key, painting_key]);
    assert_eq!(decode_actor_digest(&raw_digest).unwrap().len(), 2);
    let mut duplicate = raw_digest.clone();
    duplicate.extend_from_slice(&zombie_key.to_bytes());
    assert_eq!(
        ActorDigest::decode(&duplicate),
        Err(ActorError::DuplicateStorageKey(zombie_key))
    );
    assert_eq!(
        decode_actor_digest(&[0; 7]),
        Err(ActorError::DigestLengthNotMultipleOfEight { len: 7 })
    );

    // Digest version is one byte at chunk tag 0x41.
    assert_eq!(ACTOR_DIGEST_VERSION_TAG, 0x41);
    assert_eq!(encode_actor_digest_version(0), vec![0]);
    assert_eq!(decode_actor_digest_version(&[0]), Ok(0));
    assert_eq!(
        decode_actor_digest_version(&[0, 0]),
        Err(ActorError::InvalidDigestVersionLength { len: 2 })
    );

    // Stamping an already-identified record is refused and leaves it intact.
    let before = zombie.clone();
    assert_eq!(
        zombie.stamp_new_actor(7),
        Err(ActorError::AlreadyHasUniqueId)
    );
    assert_eq!(zombie, before);

    // Arbitrary digests above the 512 KiB cap are rejected.
    let overfull = vec![key(1); bol_world::MAX_ACTOR_DIGEST_ENTRIES + 1];
    assert!(matches!(
        encode_actor_digest(&overfull),
        Err(ActorError::DigestTooLarge { .. })
    ));
}

#[test]
fn legacy_inline_actor_list_roundtrips_and_rejects_malformed_payloads() {
    let mut cow = ActorRecord::new();
    cow.insert("UniqueID", Tag::Long(1));
    cow.insert("Identifier", Tag::String("minecraft:cow".to_owned()));
    let mut sheep = ActorRecord::new();
    sheep.insert("UniqueID", Tag::Long(2));
    sheep.insert("Identifier", Tag::String("minecraft:sheep".to_owned()));
    let encoded = encode_legacy_actors(&[cow.clone(), sheep.clone()]).expect("encode legacy");
    assert_eq!(
        decode_legacy_actors(&encoded).expect("decode legacy"),
        vec![cow, sheep]
    );
    let mut truncated = encoded;
    truncated.truncate(truncated.len() / 2);
    assert!(matches!(
        decode_legacy_actors(&truncated),
        Err(ActorError::Nbt(_))
    ));
    assert_eq!(
        decode_legacy_actors(&vec![0u8; MAX_LEGACY_ENTITY_BYTES + 1]),
        Err(ActorError::LegacyEntitiesTooLarge {
            len: MAX_LEGACY_ENTITY_BYTES + 1,
            limit: MAX_LEGACY_ENTITY_BYTES,
        })
    );
}

#[cfg(feature = "leveldb-storage")]
#[test]
fn world_directory_persists_modern_actor_storage_across_reopen() {
    use bol_core::{ChunkPos, DimensionId};
    use bol_world::level_dat::WorldCreationOptions;
    use bol_world::storage::{ActorStoreError, WorldDirectory};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bol-world-actor-storage-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    let parent = temp_dir("reopen");
    let root = parent.join("ActorWorld");
    let mut world = WorldDirectory::create(
        &root,
        &WorldCreationOptions::new("Actor World", 7).with_last_played(0),
    )
    .expect("create world");

    let overworld = (ChunkPos::new(0, 0), DimensionId::Overworld);
    let nether = (ChunkPos::new(-2, 3), DimensionId::Nether);

    let mut zombie = ActorRecord::new();
    zombie.insert("Identifier", Tag::String("minecraft:zombie".to_owned()));
    let zombie_key = zombie.stamp_new_actor(0x0000_0001_0000_000A).unwrap();

    let mut skeleton = ActorRecord::new();
    skeleton.insert("Identifier", Tag::String("minecraft:skeleton".to_owned()));
    let skeleton_key = skeleton.stamp_new_actor(0x0000_0001_0000_000B).unwrap();

    let mut piglin = ActorRecord::new();
    piglin.insert("Identifier", Tag::String("minecraft:piglin".to_owned()));
    let piglin_key = piglin.stamp_new_actor(0x0000_0002_0000_000C).unwrap();

    world
        .store_mut()
        .add_actor(overworld.0, overworld.1, zombie_key, &zombie)
        .expect("add zombie");
    world
        .store_mut()
        .add_actor(overworld.0, overworld.1, skeleton_key, &skeleton)
        .expect("add skeleton");
    world
        .store_mut()
        .add_actor(nether.0, nether.1, piglin_key, &piglin)
        .expect("add piglin");
    world
        .store_mut()
        .save_actor_digest_version(overworld.0, overworld.1, 0)
        .expect("stamp digest version");
    assert!(matches!(
        world
            .store_mut()
            .add_actor(overworld.0, overworld.1, zombie_key, &skeleton),
        Err(ActorStoreError::AlreadyInChunk { key, .. }) if key == zombie_key
    ));
    let mut legacy_bat = ActorRecord::new();
    legacy_bat.insert("UniqueID", Tag::Long(900));
    legacy_bat.insert("Identifier", Tag::String("minecraft:bat".to_owned()));
    world
        .store_mut()
        .save_legacy_chunk_actors(overworld.0, overworld.1, &[legacy_bat.clone()])
        .expect("save legacy bat");
    world.close(true).expect("close world");

    let mut reopened = WorldDirectory::open_existing(&root).expect("reopen world");
    assert_eq!(
        reopened
            .store_mut()
            .load_actor_digest_version(overworld.0, overworld.1)
            .expect("load digest version"),
        Some(0)
    );
    let loaded = reopened
        .store_mut()
        .load_chunk_actors(overworld.0, overworld.1)
        .expect("load overworld actors");
    assert_eq!(
        loaded.present,
        vec![
            (zombie_key, zombie.clone()),
            (skeleton_key, skeleton.clone()),
        ]
    );
    assert!(loaded.missing.is_empty());
    assert_eq!(loaded.legacy, vec![legacy_bat.clone()]);
    assert_eq!(
        reopened
            .store_mut()
            .load_legacy_chunk_actors(overworld.0, overworld.1)
            .expect("load legacy bat"),
        vec![legacy_bat]
    );
    let nether_loaded = reopened
        .store_mut()
        .load_chunk_actors(nether.0, nether.1)
        .expect("load nether actors");
    assert_eq!(nether_loaded.present, vec![(piglin_key, piglin.clone())]);

    // Removing an actor updates both digest and global record.
    assert!(
        reopened
            .store_mut()
            .remove_actor(overworld.0, overworld.1, skeleton_key)
            .expect("remove skeleton")
    );
    assert_eq!(
        reopened
            .store_mut()
            .load_actor_record(skeleton_key)
            .expect("load removed skeleton"),
        None
    );
    reopened.close(true).expect("close reopened world");

    let mut final_open = WorldDirectory::open_existing(&root).expect("reopen after removal");
    assert_eq!(
        final_open
            .store_mut()
            .load_chunk_actors(overworld.0, overworld.1)
            .expect("load after removal")
            .present,
        vec![(zombie_key, zombie)]
    );
    final_open.close(true).expect("close final world");
    let _ = fs::remove_dir_all(&parent);
}
