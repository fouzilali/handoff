//! Ratchet sessions between two devices (section 6, "Ratchet sessions").

mod common;

use common::{Device, NOW, bundle, bundle_of, key, session_key};
use handoff_session::{
    MESSAGE_TYPE_PREKEY, MESSAGE_TYPE_WHISPER, MemoryStore, RatchetMessage, RatchetStore,
    RecordKind, SessionError, StoreError, count_one_time_prekeys, decrypt, discard_session,
    encrypt,
};

#[test]
fn first_message_is_a_prekey_message_and_decrypts_to_the_key() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);

    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(7))
        .unwrap();

    assert_eq!(message.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        message.message_type, 3,
        "libsignal's own number for a pre-key message"
    );
    let plaintext = bob.receive(&alice.contact(), &message).unwrap();
    assert_eq!(plaintext.as_slice(), key(7));
}

#[test]
fn reply_is_a_whisper_message_and_a_long_ping_pong_keeps_working() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();

    // Bob never claimed a bundle: he answers through the session Alice started.
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(reply.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        reply.message_type, 2,
        "libsignal's own number for a normal message"
    );
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(2)
    );

    // Once Bob has answered, Alice's messages stop carrying the pre-key part.
    let mut largest = first.body.len().max(reply.body.len());
    for round in 0..60u8 {
        let to_bob = alice.send(&bob.contact(), None, &key(round)).unwrap();
        assert_eq!(to_bob.message_type, MESSAGE_TYPE_WHISPER, "round {round}");
        assert_eq!(
            bob.receive(&alice.contact(), &to_bob).unwrap().as_slice(),
            key(round)
        );

        let to_alice = bob
            .send(&alice.contact(), None, &key(round ^ 0xff))
            .unwrap();
        assert_eq!(to_alice.message_type, MESSAGE_TYPE_WHISPER, "round {round}");
        assert_eq!(
            alice.receive(&bob.contact(), &to_alice).unwrap().as_slice(),
            key(round ^ 0xff)
        );
        largest = largest.max(to_bob.body.len()).max(to_alice.body.len());
    }

    // An envelope carries one of these per device, inside a 1 MiB request
    // (section 8), so a ratchet message for a 32-byte key has to stay small.
    assert!(
        largest <= 4096,
        "largest ratchet message was {largest} bytes"
    );
}

#[test]
fn a_ratchet_message_decrypts_only_once() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    assert!(bob.receive(&alice.contact(), &first).is_ok());
    assert_eq!(
        bob.receive(&alice.contact(), &first),
        Err(SessionError::Duplicate)
    );

    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert!(alice.receive(&bob.contact(), &reply).is_ok());
    assert_eq!(
        alice.receive(&bob.contact(), &reply),
        Err(SessionError::Duplicate)
    );
}

#[test]
fn sender_check_rejects_a_prekey_message_from_another_identity_and_stores_no_session() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let mallory = Device::new();
    let bob_keys = bob.publish(1);

    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    // Bob's verified device list says the sending device has Mallory's box_pk.
    let mut claimed = alice.contact();
    claimed.box_pk = mallory.identity.public_key();
    let before = bob.store.clone();

    assert_eq!(
        bob.receive(&claimed, &message),
        Err(SessionError::UntrustedIdentity)
    );
    assert_eq!(
        bob.store
            .load(RecordKind::Session, &session_key(alice.peer()))
            .unwrap(),
        None
    );
    assert_eq!(
        snapshot(&bob.store),
        snapshot(&before),
        "a refused message changes nothing"
    );

    // The same message is still good once the right identity is supplied.
    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(1)
    );
}

#[test]
fn sender_check_rejects_a_normal_message_when_the_identity_no_longer_matches() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let mallory = Device::new();
    let bob_keys = bob.publish(1);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(reply.message_type, MESSAGE_TYPE_WHISPER);

    let mut claimed = bob.contact();
    claimed.box_pk = mallory.identity.public_key();
    let before = alice.store.clone();
    assert_eq!(
        alice.receive(&claimed, &reply),
        Err(SessionError::UntrustedIdentity)
    );
    assert_eq!(
        snapshot(&alice.store),
        snapshot(&before),
        "a refused message changes nothing"
    );

    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(2)
    );
}

#[test]
fn bundle_with_a_tampered_signed_prekey_signature_is_refused() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let mut bad = bundle(&bob_keys, Some(0));
    bad.signed_prekey.sig[10] ^= 1;

    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));
    assert_eq!(
        alice
            .store
            .load(RecordKind::Session, &session_key(bob.peer()))
            .unwrap(),
        None
    );
}

#[test]
fn bundle_with_a_tampered_kyber_signature_is_refused() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let mut bad = bundle(&bob_keys, Some(0));
    bad.pq_prekey.sig[10] ^= 1;
    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));

    let mut bad = bundle(&bob_keys, None);
    bad.pq_prekey.sig[10] ^= 1;
    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));
    assert_eq!(
        alice
            .store
            .load(RecordKind::Session, &session_key(bob.peer()))
            .unwrap(),
        None
    );
}

#[test]
fn bundle_signed_by_another_identity_is_refused() {
    let mut alice = Device::new();
    let bob = Device::new();
    let mut mallory = Device::new();
    // The hub hands out Mallory's keys for Bob's device.
    let mallory_keys = mallory.publish(1);

    assert!(matches!(
        alice.send(
            &bob.contact(),
            Some(&bundle(&mallory_keys, Some(0))),
            &key(1)
        ),
        Err(SessionError::Invalid(_))
    ));
}

#[test]
fn bundle_with_malformed_keys_is_refused() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let mut bad = bundle(&bob_keys, Some(0));
    bad.signed_prekey.key.truncate(10);
    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));

    let mut bad = bundle(&bob_keys, Some(0));
    bad.pq_prekey.key.truncate(10);
    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));

    let mut bad = bundle(&bob_keys, Some(0));
    bad.prekey.as_mut().unwrap().key = vec![0u8; 3];
    assert!(matches!(
        alice.send(&bob.contact(), Some(&bad), &key(1)),
        Err(SessionError::Invalid(_))
    ));

    // A box_pk that is not a libsignal public key.
    let mut contact = bob.contact();
    contact.box_pk = vec![1, 2, 3];
    assert!(matches!(
        alice.send(&contact, Some(&bundle(&bob_keys, Some(0))), &key(1)),
        Err(SessionError::Invalid(_))
    ));
}

#[test]
fn encrypt_without_a_session_or_a_bundle_reports_no_session() {
    let mut alice = Device::new();
    let bob = Device::new();

    assert_eq!(
        alice.send(&bob.contact(), None, &key(1)),
        Err(SessionError::NoSession)
    );
}

/// Section 6, "Key delivery": a session carries the 32-byte message key `K`
/// and nothing else.
#[test]
fn encrypt_refuses_anything_but_a_32_byte_message_key() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let lengths = [0usize, 31, 33, 100_000];
    let assert_refused = |result: Result<RatchetMessage, SessionError>, len: usize| match result {
        Err(error @ SessionError::Invalid(_)) => {
            // The error holds none of the bytes it refused.
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("KKK"), "{shown}");
            assert!(!shown.contains("75, 75"), "{shown}");
        }
        other => panic!(
            "{len} bytes: {:?}",
            other.map(|message| message.message_type)
        ),
    };

    // With a bundle: refused before a session is started from it.
    for len in lengths {
        let before = snapshot(&alice.store);
        let result = alice.send(
            &bob.contact(),
            Some(&bundle(&bob_keys, Some(0))),
            &vec![b'K'; len],
        );
        assert_refused(result, len);
        assert_eq!(snapshot(&alice.store), before, "{len} bytes");
    }

    // Through a session that is there: refused, and the session does not move.
    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &first).unwrap().as_slice(),
        key(1)
    );
    for len in lengths {
        let before = snapshot(&alice.store);
        let result = alice.send(&bob.contact(), None, &vec![b'K'; len]);
        assert_refused(result, len);
        assert_eq!(snapshot(&alice.store), before, "{len} bytes");
    }
    let next = alice.send(&bob.contact(), None, &key(2)).unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &next).unwrap().as_slice(),
        key(2)
    );
}

#[test]
fn encrypt_reports_no_session_once_an_unanswered_first_message_is_over_30_days_old() {
    const DAY: u64 = 24 * 60 * 60 * 1000;
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);
    alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    // Bob never answers. For 30 days Alice may keep sending pre-key messages.
    let late = alice
        .send_at(&bob.contact(), None, &key(2), NOW + 29 * DAY)
        .unwrap();
    assert_eq!(late.message_type, MESSAGE_TYPE_PREKEY);

    // After that libsignal refuses the old pre-keys, and Alice starts again.
    assert_eq!(
        alice.send_at(&bob.contact(), None, &key(3), NOW + 31 * DAY),
        Err(SessionError::NoSession)
    );
    let fresh = alice
        .send_at(
            &bob.contact(),
            Some(&bundle(&bob_keys, Some(1))),
            &key(3),
            NOW + 31 * DAY,
        )
        .unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &fresh).unwrap().as_slice(),
        key(3)
    );
}

#[test]
fn a_device_never_opens_a_session_with_itself() {
    // The sending device already holds the message key, so it is never one of
    // its own recipients. libsignal has no notion of such a session either.
    let mut alice = Device::new();
    let keys = alice.publish(1);
    let myself = alice.contact();
    let before = snapshot(&alice.store);

    assert!(matches!(
        alice.send(&myself, Some(&bundle(&keys, Some(0))), &key(1)),
        Err(SessionError::Invalid(_))
    ));
    assert!(matches!(
        alice.send(&myself, None, &key(1)),
        Err(SessionError::Invalid(_))
    ));
    let message = RatchetMessage {
        message_type: MESSAGE_TYPE_WHISPER,
        body: vec![0x44; 64],
    };
    assert!(matches!(
        alice.receive(&myself, &message),
        Err(SessionError::Invalid(_))
    ));
    assert_eq!(snapshot(&alice.store), before);
}

/// A device id is unique only within one account's device list (section 4),
/// so the same id under another handle names another device.
#[test]
fn a_device_of_another_account_with_this_devices_id_is_not_this_device() {
    let mut alice = Device::named("alice", "dev_aaaaaaaaaaaa");
    let mut mallory = Device::named("mallory", "dev_aaaaaaaaaaaa");
    assert_eq!(alice.id, mallory.id);
    let alice_keys = alice.publish(1);

    let message = mallory
        .send(
            &alice.contact(),
            Some(&bundle(&alice_keys, Some(0))),
            &key(1),
        )
        .unwrap();
    assert_eq!(
        alice
            .receive(&mallory.contact(), &message)
            .unwrap()
            .as_slice(),
        key(1)
    );
    let reply = alice.send(&mallory.contact(), None, &key(2)).unwrap();
    assert_eq!(
        mallory
            .receive(&alice.contact(), &reply)
            .unwrap()
            .as_slice(),
        key(2)
    );
}

/// Section 6, "Who gets a key": the sender also encrypts the key for its own
/// other devices, each through its own session.
#[test]
fn two_devices_of_one_account_have_a_session() {
    let mut laptop = Device::named("alice", "dev_aaaaaaaaaaaa");
    let mut desktop = Device::named("alice", "dev_bbbbbbbbbbbb");
    assert_eq!(laptop.account, desktop.account);
    let desktop_keys = desktop.publish(1);

    let message = laptop
        .send(
            &desktop.contact(),
            Some(&bundle(&desktop_keys, Some(0))),
            &key(1),
        )
        .unwrap();
    assert_eq!(
        desktop
            .receive(&laptop.contact(), &message)
            .unwrap()
            .as_slice(),
        key(1)
    );
    let reply = desktop.send(&laptop.contact(), None, &key(2)).unwrap();
    assert_eq!(
        laptop
            .receive(&desktop.contact(), &reply)
            .unwrap()
            .as_slice(),
        key(2)
    );
}

#[test]
fn a_session_record_is_stored_under_the_handle_and_device_id_of_the_other_side() {
    let mut alice = Device::named("alice", "dev_aaaaaaaaaaaa");
    let mut bob = Device::named("bobby", "dev_bbbbbbbbbbbb");
    let bob_keys = bob.publish(1);

    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &message).unwrap();

    assert_eq!(
        alice.store.keys(RecordKind::Session).unwrap(),
        ["bobby/dev_bbbbbbbbbbbb"]
    );
    assert_eq!(
        bob.store.keys(RecordKind::Session).unwrap(),
        ["alice/dev_aaaaaaaaaaaa"]
    );
}

/// A device id is unique only within one account's device list, and nothing
/// but the hub stops two accounts from listing the same one. A contact who
/// does that reaches her own session with Alice, and never the session Alice
/// keeps with the other account's device.
#[test]
fn a_contact_who_lists_another_contacts_device_id_cannot_disturb_that_contacts_session() {
    let mut alice = Device::named("alice", "dev_aaaaaaaaaaaa");
    let mut bob = Device::named("bobby", "dev_xxxxxxxxxxxx");
    let mut mallory = Device::named("mallory", "dev_xxxxxxxxxxxx");
    assert_eq!(mallory.id, bob.id);
    let alice_keys = alice.publish(6);
    let bob_keys = bob.publish(1);

    // Alice and Bob's device have a session that carried messages both ways.
    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    alice.receive(&bob.contact(), &reply).unwrap();
    // One more message from Bob is still on its way while Mallory is busy.
    let on_its_way = bob.send(&alice.contact(), None, &key(3)).unwrap();

    // Mallory starts a new session with every message. libsignal keeps one
    // active and three archived sessions in a record, so in a record shared
    // with Bob her fourth session would push Bob's out.
    for round in 0..6u8 {
        let mallory_key = key(0x60 + round);
        let message = mallory
            .send(
                &alice.contact(),
                Some(&bundle(&alice_keys, Some(usize::from(round)))),
                &mallory_key,
            )
            .unwrap();
        assert_eq!(message.message_type, MESSAGE_TYPE_PREKEY);

        // Named as Bob's device, her message is refused and changes nothing.
        let before = snapshot(&alice.store);
        assert_eq!(
            alice.receive(&bob.contact(), &message),
            Err(SessionError::UntrustedIdentity)
        );
        assert_eq!(snapshot(&alice.store), before);

        // Named as her own device, it decrypts.
        assert_eq!(
            alice
                .receive(&mallory.contact(), &message)
                .unwrap()
                .as_slice(),
            mallory_key
        );
    }

    // Bob's messages decrypt as his alone: the one sent before Mallory's and
    // one sent after.
    assert!(alice.receive(&mallory.contact(), &on_its_way).is_err());
    assert_eq!(
        alice
            .receive(&bob.contact(), &on_its_way)
            .unwrap()
            .as_slice(),
        key(3)
    );
    let next = bob.send(&alice.contact(), None, &key(4)).unwrap();
    assert_eq!(
        alice.receive(&bob.contact(), &next).unwrap().as_slice(),
        key(4)
    );

    // Alice still reaches Bob through the session she has, without a bundle.
    let to_bob = alice.send(&bob.contact(), None, &key(5)).unwrap();
    assert_eq!(to_bob.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        bob.receive(&alice.contact(), &to_bob).unwrap().as_slice(),
        key(5)
    );

    // Mallory has a session of her own with Alice, and it works too.
    let to_mallory = alice.send(&mallory.contact(), None, &key(6)).unwrap();
    assert_eq!(to_mallory.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        mallory
            .receive(&alice.contact(), &to_mallory)
            .unwrap()
            .as_slice(),
        key(6)
    );
    assert_eq!(
        alice.store.keys(RecordKind::Session).unwrap(),
        ["bobby/dev_xxxxxxxxxxxx", "mallory/dev_xxxxxxxxxxxx"]
    );
}

#[test]
fn public_types_can_be_shared_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<handoff_session::DeviceIdentity>();
    assert_send_sync::<handoff_session::MemoryStore>();
    assert_send_sync::<handoff_session::GeneratedPreKeys>();
    assert_send_sync::<handoff_session::PreKeyBundle>();
    assert_send_sync::<RatchetMessage>();
    assert_send_sync::<SessionError>();
    assert_send_sync::<handoff_session::Peer<'static>>();
}

#[test]
fn encrypt_reports_no_session_when_the_device_list_shows_a_new_identity() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    // Bob's device id now carries another box_pk in Bob's device list: the
    // old session must not be used.
    let mut replaced = Device::new();
    replaced.account = bob.account.clone();
    replaced.id = bob.id.clone();
    let replaced_keys = replaced.publish(1);

    assert_eq!(
        alice.send(&replaced.contact(), None, &key(2)),
        Err(SessionError::NoSession)
    );

    let message = alice
        .send(
            &replaced.contact(),
            Some(&bundle(&replaced_keys, Some(0))),
            &key(2),
        )
        .unwrap();
    assert_eq!(
        replaced
            .receive(&alice.contact(), &message)
            .unwrap()
            .as_slice(),
        key(2)
    );
}

#[test]
fn normal_message_without_a_session_reports_no_session() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();

    discard_session(bob.peer(), &mut alice.store).unwrap();

    assert_eq!(
        alice.receive(&bob.contact(), &reply),
        Err(SessionError::NoSession)
    );
}

/// Acceptance test 19's core: one device's session breaks, the sender re-keys
/// that device, and the new message decrypts there.
#[test]
fn deleted_session_recovers_after_the_sender_rekeys() {
    broken_session_recovers(|bob, alice_key| {
        bob.store.remove(RecordKind::Session, alice_key).unwrap();
    });
}

#[test]
fn unreadable_session_record_recovers_after_the_sender_rekeys() {
    broken_session_recovers(|bob, alice_key| {
        bob.store
            .store(RecordKind::Session, alice_key, b"not a session record")
            .unwrap();
    });
}

#[test]
fn rolled_back_session_record_recovers_after_the_sender_rekeys() {
    // Bob's record is replaced by an older copy, as after a restored backup.
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let alice_key = session_key(alice.peer());
    let old_record = bob
        .store
        .load(RecordKind::Session, &alice_key)
        .unwrap()
        .unwrap();

    // The conversation moves on, then Bob's record goes back in time.
    for round in 0..3u8 {
        let reply = bob.send(&alice.contact(), None, &key(round)).unwrap();
        alice.receive(&bob.contact(), &reply).unwrap();
        let next = alice.send(&bob.contact(), None, &key(round)).unwrap();
        bob.receive(&alice.contact(), &next).unwrap();
    }
    bob.store
        .store(RecordKind::Session, &alice_key, &old_record)
        .unwrap();
    let reply = bob.send(&alice.contact(), None, &key(9)).unwrap();
    assert!(
        alice.receive(&bob.contact(), &reply).is_err(),
        "Alice cannot read the stale chain"
    );

    // Alice discards the session and starts again from a fresh bundle.
    discard_session(bob.peer(), &mut alice.store).unwrap();
    let rekeyed = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(1))), &key(5))
        .unwrap();
    assert_eq!(rekeyed.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        bob.receive(&alice.contact(), &rekeyed).unwrap().as_slice(),
        key(5)
    );

    let reply = bob.send(&alice.contact(), None, &key(6)).unwrap();
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(6)
    );
}

fn broken_session_recovers(break_session: impl FnOnce(&mut Device, &str)) {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    alice.receive(&bob.contact(), &reply).unwrap();

    break_session(&mut bob, &session_key(alice.peer()));

    // Alice does not know yet, so her next message uses the old session.
    let lost = alice.send(&bob.contact(), None, &key(3)).unwrap();
    assert_eq!(lost.message_type, MESSAGE_TYPE_WHISPER);
    assert!(
        bob.receive(&alice.contact(), &lost).is_err(),
        "Bob reports this to the hub"
    );

    // Section 6, "Broken sessions": discard, claim a fresh bundle, send K again.
    discard_session(bob.peer(), &mut alice.store).unwrap();
    let rekeyed = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(1))), &key(3))
        .unwrap();
    assert_eq!(rekeyed.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        bob.receive(&alice.contact(), &rekeyed).unwrap().as_slice(),
        key(3)
    );

    // And the new session carries on in both directions.
    let reply = bob.send(&alice.contact(), None, &key(4)).unwrap();
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(4)
    );
    let next = alice.send(&bob.contact(), None, &key(5)).unwrap();
    assert_eq!(next.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        bob.receive(&alice.contact(), &next).unwrap().as_slice(),
        key(5)
    );
}

#[test]
fn starting_again_from_a_bundle_replaces_a_healthy_session_too() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();

    let again = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(1))), &key(2))
        .unwrap();
    assert_eq!(again.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        bob.receive(&alice.contact(), &again).unwrap().as_slice(),
        key(2)
    );
}

#[test]
fn bundle_without_a_one_time_prekey_works_and_its_replay_is_rejected() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(0);
    assert!(bob_keys.prekeys.is_empty() && bob_keys.pq_prekeys.is_empty());

    // The hub has no one-time keys left, so it hands out the last-resort keys.
    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, None)), &key(1))
        .unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(1)
    );

    // Replayed while the session is still there.
    assert_eq!(
        bob.receive(&alice.contact(), &message),
        Err(SessionError::Duplicate)
    );

    // Replayed after Bob lost the session: the last-resort key is still in the
    // store, so only the remembered base key stops the replay.
    discard_session(alice.peer(), &mut bob.store).unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &message),
        Err(SessionError::Duplicate)
    );
    assert_eq!(
        bob.store
            .load(RecordKind::Session, &session_key(alice.peer()))
            .unwrap(),
        None
    );

    // A second sender can still use the same last-resort key.
    let mut carol = Device::new();
    let from_carol = carol
        .send(&bob.contact(), Some(&bundle(&bob_keys, None)), &key(2))
        .unwrap();
    assert_eq!(
        bob.receive(&carol.contact(), &from_carol)
            .unwrap()
            .as_slice(),
        key(2)
    );
}

/// The hub hands out one-time keys until none are left and then the
/// last-resort key (section 8). An upload may hold more one-time keys of one
/// kind than of the other, so the hub can run out of one kind first, and a
/// bundle then holds a one-time key of the other kind only.
#[test]
fn bundle_with_a_one_time_prekey_and_the_last_resort_kyber_key_works_and_its_replay_is_rejected() {
    mixed_bundle_works_and_its_replay_is_rejected(Some(0), None);
}

#[test]
fn bundle_with_a_one_time_kyber_key_and_no_one_time_prekey_works_and_its_replay_is_rejected() {
    mixed_bundle_works_and_its_replay_is_rejected(None, Some(0));
}

fn mixed_bundle_works_and_its_replay_is_rejected(prekey: Option<usize>, pq_prekey: Option<usize>) {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let mixed = bundle_of(&bob_keys, prekey, pq_prekey);
    assert_ne!(
        mixed.prekey.is_some(),
        mixed.pq_prekey != bob_keys.pq_last_resort,
        "exactly one of the two keys is a one-time key"
    );

    let first = alice.send(&bob.contact(), Some(&mixed), &key(1)).unwrap();
    assert_eq!(first.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(
        bob.receive(&alice.contact(), &first).unwrap().as_slice(),
        key(1)
    );

    // Replayed while the session is still there.
    let before = snapshot(&bob.store);
    assert_eq!(
        bob.receive(&alice.contact(), &first),
        Err(SessionError::Duplicate)
    );
    assert_eq!(snapshot(&bob.store), before);

    // The session is established: it carries a reply and the message after.
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(reply.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        alice.receive(&bob.contact(), &reply).unwrap().as_slice(),
        key(2)
    );
    let next = alice.send(&bob.contact(), None, &key(3)).unwrap();
    assert_eq!(next.message_type, MESSAGE_TYPE_WHISPER);
    assert_eq!(
        bob.receive(&alice.contact(), &next).unwrap().as_slice(),
        key(3)
    );

    // Only the one-time key that was in the bundle is spent.
    let counts = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!(
        (counts.one_time, counts.pq_one_time),
        (
            usize::from(prekey.is_none()),
            usize::from(pq_prekey.is_none())
        )
    );

    // Replayed after Bob lost the session: the one-time key the message
    // names is gone, so it cannot start a session again.
    discard_session(alice.peer(), &mut bob.store).unwrap();
    let before = snapshot(&bob.store);
    assert!(bob.receive(&alice.contact(), &first).is_err());
    assert_eq!(
        snapshot(&bob.store),
        before,
        "a refused replay changes nothing"
    );
    assert_eq!(
        bob.store
            .load(RecordKind::Session, &session_key(alice.peer()))
            .unwrap(),
        None
    );
}

/// Acceptance test 21's core: a copy of the store taken after the message was
/// decrypted cannot decrypt it again.
#[test]
fn store_copy_taken_after_decrypting_cannot_decrypt_the_message_again() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    alice.receive(&bob.contact(), &reply).unwrap();
    let second = alice.send(&bob.contact(), None, &key(3)).unwrap();
    bob.receive(&alice.contact(), &second).unwrap();

    let mut thief = Device {
        account: bob.account.clone(),
        id: bob.id.clone(),
        identity: handoff_session::DeviceIdentity::from_bytes(&bob.identity.to_bytes()).unwrap(),
        store: bob.store.clone(),
    };
    assert!(thief.receive(&alice.contact(), &first).is_err());
    assert!(thief.receive(&alice.contact(), &second).is_err());

    // Even without the session record the one-time keys are gone.
    discard_session(alice.peer(), &mut thief.store).unwrap();
    assert!(thief.receive(&alice.contact(), &first).is_err());
    assert!(thief.receive(&alice.contact(), &second).is_err());
}

#[test]
fn one_time_prekeys_are_deleted_once_used() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(3);
    let before = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!((before.one_time, before.pq_one_time), (3, 3));

    let used = bundle(&bob_keys, Some(1));
    let message = alice.send(&bob.contact(), Some(&used), &key(1)).unwrap();
    bob.receive(&alice.contact(), &message).unwrap();

    let after = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!((after.one_time, after.pq_one_time), (2, 2));
    let used_ec = used.prekey.unwrap().id.to_string();
    let used_pq = used.pq_prekey.id.to_string();
    assert_eq!(bob.store.load(RecordKind::PreKey, &used_ec).unwrap(), None);
    assert_eq!(
        bob.store.load(RecordKind::KyberPreKey, &used_pq).unwrap(),
        None
    );
}

/// Acceptance test 20's core: two messages leave one device before any answer
/// comes back, and both decrypt, in either order.
#[test]
fn two_messages_sent_before_any_reply_decrypt_in_order() {
    let (mut bob, alice, first, second) = two_unanswered_messages();
    assert_eq!(bob.receive(&alice, &first).unwrap().as_slice(), key(1));
    assert_eq!(bob.receive(&alice, &second).unwrap().as_slice(), key(2));
}

#[test]
fn two_messages_sent_before_any_reply_decrypt_in_reverse_order() {
    let (mut bob, alice, first, second) = two_unanswered_messages();
    assert_eq!(bob.receive(&alice, &second).unwrap().as_slice(), key(2));
    assert_eq!(bob.receive(&alice, &first).unwrap().as_slice(), key(1));
}

fn two_unanswered_messages() -> (Device, common::Contact, RatchetMessage, RatchetMessage) {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);

    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    // The second send finds the session the first one started.
    let second = alice.send(&bob.contact(), None, &key(2)).unwrap();
    assert_eq!(first.message_type, MESSAGE_TYPE_PREKEY);
    assert_eq!(second.message_type, MESSAGE_TYPE_PREKEY, "still unanswered");
    (bob, alice.contact(), first, second)
}

#[test]
fn both_sides_starting_a_session_at_once_still_talk() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let alice_keys = alice.publish(1);
    let bob_keys = bob.publish(1);

    let from_alice = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    let from_bob = bob
        .send(
            &alice.contact(),
            Some(&bundle(&alice_keys, Some(0))),
            &key(2),
        )
        .unwrap();

    assert_eq!(
        bob.receive(&alice.contact(), &from_alice)
            .unwrap()
            .as_slice(),
        key(1)
    );
    assert_eq!(
        alice.receive(&bob.contact(), &from_bob).unwrap().as_slice(),
        key(2)
    );

    for round in 10..20u8 {
        let to_bob = alice.send(&bob.contact(), None, &key(round)).unwrap();
        assert_eq!(
            bob.receive(&alice.contact(), &to_bob).unwrap().as_slice(),
            key(round)
        );
        let to_alice = bob.send(&alice.contact(), None, &key(round)).unwrap();
        assert_eq!(
            alice.receive(&bob.contact(), &to_alice).unwrap().as_slice(),
            key(round)
        );
    }
}

#[test]
fn decrypt_refuses_unknown_types_and_malformed_bodies() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    for message_type in [0u8, 1, 4, 7, 8, 255] {
        let wrong = RatchetMessage {
            message_type,
            body: message.body.clone(),
        };
        assert!(
            matches!(
                bob.receive(&alice.contact(), &wrong),
                Err(SessionError::Invalid(_))
            ),
            "type {message_type}"
        );
    }
    for body in [Vec::new(), vec![0u8; 5], vec![0x44; 200]] {
        for message_type in [MESSAGE_TYPE_PREKEY, MESSAGE_TYPE_WHISPER] {
            let garbage = RatchetMessage {
                message_type,
                body: body.clone(),
            };
            assert!(
                matches!(
                    bob.receive(&alice.contact(), &garbage),
                    Err(SessionError::Invalid(_))
                ),
                "type {message_type}, {} bytes",
                body.len()
            );
        }
    }
    // A pre-key message relabelled as a normal one is not readable either.
    let relabelled = RatchetMessage {
        message_type: MESSAGE_TYPE_WHISPER,
        body: message.body.clone(),
    };
    assert!(bob.receive(&alice.contact(), &relabelled).is_err());

    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(1)
    );
}

#[test]
fn changed_ciphertext_does_not_decrypt_and_leaves_the_session_usable() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    let mut changed = message.clone();
    let last = changed.body.len() - 1;
    changed.body[last] ^= 1;
    assert!(bob.receive(&alice.contact(), &changed).is_err());
    assert_eq!(
        bob.store
            .load(RecordKind::Session, &session_key(alice.peer()))
            .unwrap(),
        None
    );
    let counts = count_one_time_prekeys(&bob.store).unwrap();
    assert_eq!(
        (counts.one_time, counts.pq_one_time),
        (1, 1),
        "no pre-key is spent on a forgery"
    );

    assert_eq!(
        bob.receive(&alice.contact(), &message).unwrap().as_slice(),
        key(1)
    );
}

#[test]
fn a_message_for_another_device_does_not_decrypt() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let mut carol = Device::new();
    let bob_keys = bob.publish(1);
    carol.publish(1);

    let message = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();

    assert!(carol.receive(&alice.contact(), &message).is_err());
}

#[test]
fn discard_session_removes_only_that_session() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let mut carol = Device::new();
    let bob_keys = bob.publish(1);
    let carol_keys = carol.publish(1);
    alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    alice
        .send(
            &carol.contact(),
            Some(&bundle(&carol_keys, Some(0))),
            &key(1),
        )
        .unwrap();

    discard_session(bob.peer(), &mut alice.store).unwrap();
    // Discarding again, or discarding what never existed, is not an error.
    discard_session(bob.peer(), &mut alice.store).unwrap();

    assert_eq!(
        alice.send(&bob.contact(), None, &key(2)),
        Err(SessionError::NoSession)
    );
    assert!(alice.send(&carol.contact(), None, &key(2)).is_ok());
}

/// Section 6, "Broken sessions": a device that reports it could not decrypt
/// makes the sender discard the session with that device. A contact can
/// report that at will, so it must cost her own session only.
#[test]
fn discard_session_leaves_the_session_with_the_same_device_id_on_another_account() {
    let mut alice = Device::named("alice", "dev_aaaaaaaaaaaa");
    let mut bob = Device::named("bobby", "dev_xxxxxxxxxxxx");
    let mut mallory = Device::named("mallory", "dev_xxxxxxxxxxxx");
    let bob_keys = bob.publish(1);
    let mallory_keys = mallory.publish(1);
    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    alice
        .send(
            &mallory.contact(),
            Some(&bundle(&mallory_keys, Some(0))),
            &key(1),
        )
        .unwrap();

    discard_session(mallory.peer(), &mut alice.store).unwrap();

    assert_eq!(
        alice.send(&mallory.contact(), None, &key(2)),
        Err(SessionError::NoSession)
    );
    assert_eq!(
        alice.store.keys(RecordKind::Session).unwrap(),
        ["bobby/dev_xxxxxxxxxxxx"]
    );
    let second = alice.send(&bob.contact(), None, &key(2)).unwrap();
    assert_eq!(
        bob.receive(&alice.contact(), &first).unwrap().as_slice(),
        key(1)
    );
    assert_eq!(
        bob.receive(&alice.contact(), &second).unwrap().as_slice(),
        key(2)
    );
}

#[test]
fn a_store_failure_is_reported_as_a_store_error() {
    struct FailingStore;
    impl RatchetStore for FailingStore {
        fn load(
            &self,
            _: RecordKind,
            _: &str,
        ) -> Result<Option<Vec<u8>>, handoff_session::StoreError> {
            Err(handoff_session::StoreError("disk is gone".to_owned()))
        }
        fn store(
            &mut self,
            _: RecordKind,
            _: &str,
            _: &[u8],
        ) -> Result<(), handoff_session::StoreError> {
            Err(handoff_session::StoreError("disk is gone".to_owned()))
        }
        fn remove(&mut self, _: RecordKind, _: &str) -> Result<(), handoff_session::StoreError> {
            Err(handoff_session::StoreError("disk is gone".to_owned()))
        }
        fn keys(&self, _: RecordKind) -> Result<Vec<String>, handoff_session::StoreError> {
            Err(handoff_session::StoreError("disk is gone".to_owned()))
        }
    }

    let alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let result = encrypt(
        &alice.identity,
        alice.peer(),
        bob.peer(),
        &bob.identity.public_key(),
        Some(&bundle(&bob_keys, Some(0))),
        &key(1),
        &mut FailingStore,
        NOW,
    );

    assert_eq!(
        result,
        Err(SessionError::Store(handoff_session::StoreError(
            "disk is gone".to_owned()
        )))
    );
}

/// A store in which one chosen write fails. `store` and `remove` are the
/// writes, counted from 1 in the order the crate makes them.
struct FlakyStore {
    inner: MemoryStore,
    /// The writes asked for so far, with those that failed.
    writes: usize,
    /// The write that fails, if any.
    failing_write: Option<usize>,
    /// Whether every write after the failing one fails as well, as on a disk
    /// that is gone, or works again, as after one refused statement.
    keeps_failing: bool,
}

impl FlakyStore {
    /// A store that never fails and counts the writes of a call.
    fn counting(inner: MemoryStore) -> Self {
        Self {
            inner,
            writes: 0,
            failing_write: None,
            keeps_failing: false,
        }
    }

    fn failing(inner: MemoryStore, failing_write: usize, keeps_failing: bool) -> Self {
        Self {
            inner,
            writes: 0,
            failing_write: Some(failing_write),
            keeps_failing,
        }
    }

    fn write(&mut self) -> Result<(), StoreError> {
        self.writes += 1;
        match self.failing_write {
            Some(failing)
                if self.writes == failing || (self.keeps_failing && self.writes > failing) =>
            {
                Err(StoreError(format!("write {} failed", self.writes)))
            }
            _ => Ok(()),
        }
    }
}

impl RatchetStore for FlakyStore {
    fn load(&self, kind: RecordKind, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.inner.load(kind, key)
    }

    fn store(&mut self, kind: RecordKind, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.write()?;
        self.inner.store(kind, key, value)
    }

    fn remove(&mut self, kind: RecordKind, key: &str) -> Result<(), StoreError> {
        self.write()?;
        self.inner.remove(kind, key)
    }

    fn keys(&self, kind: RecordKind) -> Result<Vec<String>, StoreError> {
        self.inner.keys(kind)
    }
}

/// Runs `call` once for every write it makes, with that write failing, on a
/// copy of `before` each time. `call` returns what the caller would get.
///
/// Section 6, "One writer": the daemon runs each call inside one database
/// transaction and rolls it back when the call fails. So whichever write
/// fails, the call must report the store's failure and hand out nothing, and
/// the same call on the state from before it, which is what the rollback
/// leaves, must succeed. Returns the number of writes the call makes.
fn every_failed_write_is_reported_and_a_retry_after_rollback_succeeds<T>(
    before: &MemoryStore,
    call: impl Fn(&mut dyn RatchetStore) -> Result<T, SessionError>,
    check: impl Fn(T),
) -> usize {
    let mut counting = FlakyStore::counting(before.clone());
    check(call(&mut counting).expect("the call succeeds when no write fails"));
    let writes = counting.writes;

    for failing_write in 1..=writes {
        for keeps_failing in [false, true] {
            let mut flaky = FlakyStore::failing(before.clone(), failing_write, keeps_failing);
            let result = call(&mut flaky);
            assert!(
                flaky.writes >= failing_write,
                "write {failing_write} of {writes} was never made"
            );
            match result {
                Err(SessionError::Store(StoreError(text))) => {
                    assert_eq!(text, format!("write {failing_write} failed"));
                }
                Err(other) => panic!("write {failing_write} of {writes}: reported as {other:?}"),
                Ok(_) => panic!("write {failing_write} of {writes} failed and the call succeeded"),
            }

            let mut rolled_back = before.clone();
            check(call(&mut rolled_back).expect("the call succeeds after a rollback"));
        }
    }
    writes
}

#[test]
fn a_failed_write_while_decrypting_a_prekey_message_never_yields_the_key() {
    // Each shape of bundle makes the recipient write different records: a
    // spent one-time key of either kind, or the note that guards a
    // last-resort key against replay.
    let shapes = [
        (Some(0), Some(0)),
        (None, None),
        (Some(0), None),
        (None, Some(0)),
    ];
    for (prekey, pq_prekey) in shapes {
        let mut alice = Device::new();
        let mut bob = Device::new();
        let bob_keys = bob.publish(1);
        let message = alice
            .send(
                &bob.contact(),
                Some(&bundle_of(&bob_keys, prekey, pq_prekey)),
                &key(1),
            )
            .unwrap();
        assert_eq!(message.message_type, MESSAGE_TYPE_PREKEY);

        let writes = every_failed_write_is_reported_and_a_retry_after_rollback_succeeds(
            &bob.store,
            |store| {
                decrypt(
                    &bob.identity,
                    bob.peer(),
                    alice.peer(),
                    &alice.identity.public_key(),
                    &message,
                    store,
                )
            },
            |plaintext| assert_eq!(plaintext.as_slice(), key(1)),
        );
        assert!(
            writes >= 2,
            "{prekey:?} {pq_prekey:?}: the session, and a spent key or a replay note"
        );
    }
}

#[test]
fn a_failed_write_while_encrypting_with_a_bundle_never_yields_a_message() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(2);

    // Once on first contact, and once when a bundle replaces a session.
    for round in 0..2 {
        let fresh_bundle = bundle(&bob_keys, Some(round));
        let writes = every_failed_write_is_reported_and_a_retry_after_rollback_succeeds(
            &alice.store,
            |store| {
                encrypt(
                    &alice.identity,
                    alice.peer(),
                    bob.peer(),
                    &bob.identity.public_key(),
                    Some(&fresh_bundle),
                    &key(1),
                    store,
                    NOW,
                )
            },
            |message| {
                // The message a successful call returns is one Bob can read.
                let mut bob_store = bob.store.clone();
                let plaintext = decrypt(
                    &bob.identity,
                    bob.peer(),
                    alice.peer(),
                    &alice.identity.public_key(),
                    &message,
                    &mut bob_store,
                )
                .unwrap();
                assert_eq!(plaintext.as_slice(), key(1));
            },
        );
        assert!(
            writes >= 2,
            "one write starts the session and one moves it on"
        );

        let first = alice
            .send(&bob.contact(), Some(&fresh_bundle), &key(1))
            .unwrap();
        bob.receive(&alice.contact(), &first).unwrap();
    }
}

#[test]
fn a_failed_write_in_an_established_session_never_yields_the_key_or_a_message() {
    let mut alice = Device::new();
    let mut bob = Device::new();
    let bob_keys = bob.publish(1);
    let first = alice
        .send(&bob.contact(), Some(&bundle(&bob_keys, Some(0))), &key(1))
        .unwrap();
    bob.receive(&alice.contact(), &first).unwrap();
    let reply = bob.send(&alice.contact(), None, &key(2)).unwrap();
    assert_eq!(reply.message_type, MESSAGE_TYPE_WHISPER);

    // Alice decrypts a normal message.
    let writes = every_failed_write_is_reported_and_a_retry_after_rollback_succeeds(
        &alice.store,
        |store| {
            decrypt(
                &alice.identity,
                alice.peer(),
                bob.peer(),
                &bob.identity.public_key(),
                &reply,
                store,
            )
        },
        |plaintext| assert_eq!(plaintext.as_slice(), key(2)),
    );
    assert!(writes >= 1);
    alice.receive(&bob.contact(), &reply).unwrap();

    // Alice encrypts through the session she has.
    let writes = every_failed_write_is_reported_and_a_retry_after_rollback_succeeds(
        &alice.store,
        |store| {
            encrypt(
                &alice.identity,
                alice.peer(),
                bob.peer(),
                &bob.identity.public_key(),
                None,
                &key(3),
                store,
                NOW,
            )
        },
        |message| {
            let mut bob_store = bob.store.clone();
            let plaintext = decrypt(
                &bob.identity,
                bob.peer(),
                alice.peer(),
                &alice.identity.public_key(),
                &message,
                &mut bob_store,
            )
            .unwrap();
            assert_eq!(plaintext.as_slice(), key(3));
        },
    );
    assert!(writes >= 1);
}

fn snapshot(store: &handoff_session::MemoryStore) -> Vec<(RecordKind, String, Vec<u8>)> {
    store
        .entries()
        .map(|(kind, key, value)| (kind, key.to_owned(), value.to_vec()))
        .collect()
}
