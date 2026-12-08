//! Device identity, pre-key generation and the signed upload a sender starts
//! a session from (section 6, "Device keys", "Pre-keys", "Pre-key upload" and
//! "Starting a session").

mod common;

use std::collections::HashSet;

use common::{Device, NOW, bundle, key, session_key};
use handoff_core::encoding::B64;
use handoff_core::keys::SigningKey;
use handoff_core::prekeys::{
    ONE_TIME_PREKEYS, OneTimePreKey, PreKeyUpload, SignedPreKey, SignedPreKeyUpload,
};
use handoff_session::{
    DeviceIdentity, GeneratedPreKeys, MESSAGE_TYPE_PREKEY, MemoryStore, PreKeyBundle, PublicKey,
    RatchetStore, RecordKind, SessionError, SignedPublicKey, count_one_time_prekeys,
    generate_prekeys, prune_prekeys_before,
};

/// libsignal serialises a Curve25519 public key as a type byte and 32 bytes.
const EC_PUBLIC_KEY_LEN: usize = 33;
/// A Kyber-1024 public key is 1568 bytes, after libsignal's type byte.
const KYBER_PUBLIC_KEY_LEN: usize = 1569;
const SIGNATURE_LEN: usize = 64;

fn all_ids(keys: &GeneratedPreKeys) -> Vec<u32> {
    let mut ids = vec![keys.signed_prekey.id, keys.pq_last_resort.id];
    ids.extend(keys.prekeys.iter().map(|k| k.id));
    ids.extend(keys.pq_prekeys.iter().map(|k| k.id));
    ids
}

#[test]
fn identity_public_key_is_33_bytes_and_round_trips_through_storage() {
    let identity = DeviceIdentity::generate();
    let public = identity.public_key();
    assert_eq!(public.len(), EC_PUBLIC_KEY_LEN);
    assert_eq!(public[0], 0x05, "libsignal's type byte for Curve25519");

    let restored = DeviceIdentity::from_bytes(&identity.to_bytes()).unwrap();
    assert_eq!(restored.public_key(), public);
    assert_ne!(DeviceIdentity::generate().public_key(), public);
}

#[test]
fn identity_from_bytes_refuses_garbage() {
    assert!(matches!(
        DeviceIdentity::from_bytes(b""),
        Err(SessionError::Invalid(_))
    ));
    assert!(matches!(
        DeviceIdentity::from_bytes(b"not an identity key pair"),
        Err(SessionError::Invalid(_))
    ));
}

/// libsignal serialises the pair as two protobuf fields: the public key as a
/// tag, the length 33 and the key, then the private key as a tag, the length
/// 32 and the key. The public half is the first 35 of the 69 bytes.
const IDENTITY_PAIR_LEN: usize = 69;
const IDENTITY_PUBLIC_HALF_LEN: usize = 35;

#[test]
fn identity_from_bytes_refuses_halves_that_do_not_belong_together() {
    let ours = DeviceIdentity::generate().to_bytes();
    let theirs = DeviceIdentity::generate().to_bytes();
    for bytes in [&ours, &theirs] {
        assert_eq!(bytes.len(), IDENTITY_PAIR_LEN);
        assert_eq!(bytes[..2], [0x0a, 33], "the public key field");
        assert_eq!(
            bytes[IDENTITY_PUBLIC_HALF_LEN..IDENTITY_PUBLIC_HALF_LEN + 2],
            [0x12, 32],
            "the private key field"
        );
    }

    // The public half of one pair with the private half of the other, both
    // ways round. Every byte is well-formed, only the pairing is wrong.
    for (public, private) in [(&ours, &theirs), (&theirs, &ours)] {
        let mut mixed = public[..IDENTITY_PUBLIC_HALF_LEN].to_vec();
        mixed.extend_from_slice(&private[IDENTITY_PUBLIC_HALF_LEN..]);
        assert_eq!(mixed.len(), IDENTITY_PAIR_LEN);
        assert!(matches!(
            DeviceIdentity::from_bytes(&mixed),
            Err(SessionError::Invalid(_))
        ));
    }

    assert!(DeviceIdentity::from_bytes(&ours).is_ok());
    assert!(DeviceIdentity::from_bytes(&theirs).is_ok());
}

#[test]
fn identity_from_bytes_refuses_truncated_and_empty_input() {
    let bytes = DeviceIdentity::generate().to_bytes();
    assert_eq!(bytes.len(), IDENTITY_PAIR_LEN);

    // Every shorter input, from nothing to all but the last byte. One of
    // them, the first 35 bytes, is a complete public half with no private
    // half after it.
    for len in 0..bytes.len() {
        assert!(
            matches!(
                DeviceIdentity::from_bytes(&bytes[..len]),
                Err(SessionError::Invalid(_))
            ),
            "the first {len} of {} bytes",
            bytes.len()
        );
    }

    assert!(DeviceIdentity::from_bytes(&bytes).is_ok());
}

#[test]
fn identity_debug_output_shows_no_secret() {
    let identity = DeviceIdentity::generate();
    let secret = identity.to_bytes();
    let shown = format!("{identity:?}");
    let secret_hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();

    assert!(shown.contains("DeviceIdentity"));
    // The private key is the tail of the serialised pair.
    assert!(!shown.contains(&secret_hex[secret_hex.len() - 32..]));
    assert!(!shown.to_lowercase().contains("private"));
}

#[test]
fn generate_prekeys_returns_the_requested_number_of_each_kind() {
    let identity = DeviceIdentity::generate();
    let mut store = MemoryStore::new();

    let keys = generate_prekeys(&identity, &mut store, 50, NOW).unwrap();

    assert_eq!(keys.prekeys.len(), 50);
    assert_eq!(keys.pq_prekeys.len(), 50);
    let counts = count_one_time_prekeys(&store).unwrap();
    assert_eq!((counts.one_time, counts.pq_one_time), (50, 50));
}

#[test]
fn generated_public_keys_and_signatures_have_libsignal_lengths() {
    let identity = DeviceIdentity::generate();
    let mut store = MemoryStore::new();

    let keys = generate_prekeys(&identity, &mut store, 2, NOW).unwrap();

    assert_eq!(keys.signed_prekey.key.len(), EC_PUBLIC_KEY_LEN);
    assert_eq!(keys.signed_prekey.sig.len(), SIGNATURE_LEN);
    assert_eq!(keys.pq_last_resort.key.len(), KYBER_PUBLIC_KEY_LEN);
    assert_eq!(
        keys.pq_last_resort.key[0], 0x08,
        "libsignal's type byte for Kyber-1024"
    );
    assert_eq!(keys.pq_last_resort.sig.len(), SIGNATURE_LEN);
    for prekey in &keys.prekeys {
        assert_eq!(prekey.key.len(), EC_PUBLIC_KEY_LEN);
    }
    for prekey in &keys.pq_prekeys {
        assert_eq!(prekey.key.len(), KYBER_PUBLIC_KEY_LEN);
        assert_eq!(prekey.key[0], 0x08);
        assert_eq!(
            prekey.sig.len(),
            SIGNATURE_LEN,
            "one-time Kyber keys are signed too"
        );
    }
}

#[test]
fn generate_prekeys_never_reuses_an_id() {
    let identity = DeviceIdentity::generate();
    let mut store = MemoryStore::new();

    let first = generate_prekeys(&identity, &mut store, 5, NOW).unwrap();
    let second = generate_prekeys(&identity, &mut store, 5, NOW + 1).unwrap();
    let third = generate_prekeys(&identity, &mut store, 0, NOW + 2).unwrap();

    let mut seen = HashSet::new();
    for id in all_ids(&first)
        .into_iter()
        .chain(all_ids(&second))
        .chain(all_ids(&third))
    {
        assert!(seen.insert(id), "id {id} was handed out twice");
        assert_ne!(id, 0);
    }
    assert_eq!(seen.len(), 12 + 12 + 2);
}

#[test]
fn ids_are_not_reused_after_keys_are_spent_or_pruned() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let first = bob.publish(1);
    let message = alice
        .send(&bob.contact(), Some(&bundle(&first, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &message).unwrap();
    prune_prekeys_before(u32::MAX, &mut bob.store).unwrap();

    let second = bob.publish(1);

    let old: HashSet<u32> = all_ids(&first).into_iter().collect();
    assert!(all_ids(&second).iter().all(|id| !old.contains(id)));
}

#[test]
fn every_generated_key_starts_a_session() {
    let mut bob = Device::new();
    let keys = bob.publish(3);

    for index in [Some(0), Some(1), Some(2), None] {
        let mut alice = Device::new();
        let message = alice
            .send(&bob.contact(), Some(&bundle(&keys, index)), &key(9))
            .unwrap();
        assert_eq!(
            bob.receive(&alice.contact(), &message).unwrap().as_slice(),
            key(9),
            "{index:?}"
        );
    }
}

/// The upload document of section 6, "Pre-key upload", made from what
/// `generate_prekeys` returned.
fn upload_document(keys: &GeneratedPreKeys) -> PreKeyUpload {
    let signed = |key: &SignedPublicKey| SignedPreKey {
        id: key.id,
        key: B64(key.key.clone()),
        sig: B64(key.sig.clone()),
    };
    PreKeyUpload {
        v: 1,
        signed_prekey: signed(&keys.signed_prekey),
        pq_last_resort: signed(&keys.pq_last_resort),
        prekeys: keys
            .prekeys
            .iter()
            .map(|key| OneTimePreKey {
                id: key.id,
                key: B64(key.key.clone()),
            })
            .collect(),
        pq_prekeys: keys.pq_prekeys.iter().map(signed).collect(),
    }
}

/// A signed key of a verified upload, in the form a bundle takes it.
fn signed_key(key: &SignedPreKey) -> SignedPublicKey {
    SignedPublicKey {
        id: key.id,
        key: key.key.as_bytes().to_vec(),
        sig: key.sig.as_bytes().to_vec(),
    }
}

/// Section 6 from "Pre-keys" to "Starting a session", with the pieces of the
/// two crates joined as the client will join them: a device generates its
/// pre-keys, publishes them in one document signed under `handoff-otk-v1`,
/// and a sender verifies that document, takes one bundle out of it and
/// starts a session.
#[test]
fn a_signed_upload_of_generated_prekeys_starts_a_session() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    // The key behind `sign_pk` of Bob's device in his device list.
    let bob_signing_key = SigningKey::generate();

    // Bob's device makes the upload a real device makes: 50 one-time keys of
    // each kind. It fits the limits an upload must keep.
    let generated = bob.publish(ONE_TIME_PREKEYS);
    let upload = upload_document(&generated);
    assert_eq!(upload.prekeys.len(), 50);
    assert_eq!(upload.pq_prekeys.len(), 50);
    upload.validate().unwrap();
    let signed = upload.sign(&bob_signing_key).unwrap();

    // It travels as JSON and stays inside the hub's 1 MiB request limit
    // (section 8).
    let sent = serde_json::to_vec(&signed).unwrap();
    assert!(sent.len() <= 1024 * 1024, "{} bytes", sent.len());
    let received: SignedPreKeyUpload = serde_json::from_slice(&sent).unwrap();

    // Alice checks the device's signature over the exact bytes before she
    // reads a key out of them. Another device's key does not verify them.
    assert!(
        received
            .verify(&SigningKey::generate().verifying_key())
            .is_err()
    );
    let verified = received.verify(&bob_signing_key.verifying_key()).unwrap();
    assert_eq!(verified, upload);

    // A claimed bundle holds one one-time key of each kind from this upload.
    // Alice finds them in the verified upload by id.
    let prekey_id = generated.prekeys[17].id;
    let pq_prekey_id = generated.pq_prekeys[33].id;
    let prekey = verified
        .prekeys
        .iter()
        .find(|key| key.id == prekey_id)
        .unwrap();
    let pq_prekey = verified
        .pq_prekeys
        .iter()
        .find(|key| key.id == pq_prekey_id)
        .unwrap();
    let first_bundle = PreKeyBundle {
        signed_prekey: signed_key(&verified.signed_prekey),
        pq_prekey: signed_key(pq_prekey),
        prekey: Some(PublicKey {
            id: prekey.id,
            key: prekey.key.as_bytes().to_vec(),
        }),
    };

    let message = alice
        .send(&bob.contact(), Some(&first_bundle), &key(1))
        .unwrap();
    assert_eq!(message.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(1)
    );
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(2)
    );

    // Exactly the two one-time keys of that bundle are spent.
    let counts = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!((counts.one_time, counts.pq_one_time), (49, 49));
    let spent = |kind, id: u32| bob.store.load(kind, &id.to_string()).unwrap().is_none();
    assert!(spent(RecordKind::PreKey, prekey_id));
    assert!(spent(RecordKind::KyberPreKey, pq_prekey_id));

    // When the hub has no one-time key left, a bundle holds the last-resort
    // key of the same upload and no one-time key (section 8).
    let mut carol = Device::new();
    let last_resort_bundle = PreKeyBundle {
        signed_prekey: signed_key(&verified.signed_prekey),
        pq_prekey: signed_key(&verified.pq_last_resort),
        prekey: None,
    };
    let message = carol
        .send(&bob.contact(), Some(&last_resort_bundle), &key(3))
        .unwrap();
    assert_eq!(
        bob.receive(&carol.contact(), &message).unwrap().as_slice(),
        key(3)
    );
}

#[test]
fn keys_from_an_earlier_upload_still_work_after_a_new_one() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let old = bob.publish(1);
    // A sender claimed a bundle, then Bob published a fresh set before it was used.
    let _new = bob.publish(1);

    let message = alice
        .send(&bob.contact(), Some(&bundle(&old, Some(0))), &key(4))
        .unwrap();

    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(4)
    );
}

#[test]
fn prune_prekeys_before_removes_only_older_records() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let old = bob.publish(2);
    let new = bob.publish(2);

    // Use the old last-resort key once, so a used-key marker exists for it.
    let via_last_resort = alice
        .send(&bob.contact(), Some(&bundle(&old, None)), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &via_last_resort).unwrap();
    assert_eq!(bob.store.keys(RecordKind::UsedLastResort).unwrap().len(), 1);

    prune_prekeys_before(new.signed_prekey.id, &mut bob.store).unwrap();

    let counts = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!((counts.one_time, counts.pq_one_time), (2, 2));
    assert_eq!(
        bob.store.keys(RecordKind::SignedPreKey).unwrap(),
        vec![new.signed_prekey.id.to_string()]
    );
    assert_eq!(
        bob.store.keys(RecordKind::LastResortKyberPreKey).unwrap(),
        vec![new.pq_last_resort.id.to_string()]
    );
    assert!(
        bob.store
            .keys(RecordKind::UsedLastResort)
            .unwrap()
            .is_empty()
    );

    // The new upload still works, the old one no longer does.
    let mut carol = Device::new();
    let good = carol
        .send(&bob.contact(), Some(&bundle(&new, Some(0))), &key(2))
        .unwrap();
    assert_eq!(
        bob.receive(&carol.contact(), &good).unwrap().as_slice(),
        key(2)
    );
    let mut dave = Device::new();
    let stale = dave
        .send(&bob.contact(), Some(&bundle(&old, Some(0))), &key(3))
        .unwrap();
    assert!(bob.receive(&dave.contact(), &stale).is_err());
}

#[test]
fn prune_keeps_sessions_and_the_id_counter() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let keys = bob.publish(1);
    let message = alice
        .send(&bob.contact(), Some(&bundle(&keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &message).unwrap();

    prune_prekeys_before(u32::MAX, &mut bob.store).unwrap();

    assert!(
        bob.store
            .load(RecordKind::Session, &session_key(alice.peer()))
            .unwrap()
            .is_some()
    );
    assert_eq!(bob.store.keys(RecordKind::Counter).unwrap().len(), 1);
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(2)
    );
}

#[test]
fn record_kind_names_are_stable_and_round_trip() {
    let names: Vec<&str> = RecordKind::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(
        names,
        [
            "session",
            "prekey",
            "signed_prekey",
            "kyber_prekey",
            "last_resort_kyber_prekey",
            "used_last_resort",
            "counter"
        ]
    );
    for kind in RecordKind::ALL {
        assert_eq!(RecordKind::from_name(kind.as_str()), Some(kind));
    }
    assert_eq!(RecordKind::from_name("other"), None);
}

#[test]
fn memory_store_stores_loads_lists_and_removes() {
    let mut store = MemoryStore::new();
    assert_eq!(store.load(RecordKind::Session, "a").unwrap(), None);

    store.store(RecordKind::Session, "a", b"1").unwrap();
    store.store(RecordKind::Session, "b", b"2").unwrap();
    store.store(RecordKind::PreKey, "a", b"3").unwrap();
    store.store(RecordKind::Session, "a", b"4").unwrap();

    assert_eq!(
        store.load(RecordKind::Session, "a").unwrap(),
        Some(b"4".to_vec())
    );
    assert_eq!(
        store.load(RecordKind::PreKey, "a").unwrap(),
        Some(b"3".to_vec())
    );
    assert_eq!(
        store.keys(RecordKind::Session).unwrap(),
        vec!["a".to_owned(), "b".to_owned()]
    );

    let copy = store.clone();
    store.remove(RecordKind::Session, "a").unwrap();
    store.remove(RecordKind::Session, "missing").unwrap();
    assert_eq!(store.load(RecordKind::Session, "a").unwrap(), None);
    assert_eq!(
        copy.load(RecordKind::Session, "a").unwrap(),
        Some(b"4".to_vec())
    );
    assert_eq!(store.entries().count(), 2);
}
