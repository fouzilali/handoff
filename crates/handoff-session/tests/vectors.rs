//! The frozen ratchet vector in `crates/handoff-core/test-vectors.json`.
//!
//! It holds a recipient device's complete ratchet store, one pre-key message
//! sent to it, and the message key that message carries. Decrypting it proves
//! that this build still reads what the pinned libsignal wrote when the vector
//! was made: the record formats in the store, the pre-key message on the wire,
//! and the key agreement behind it. A libsignal upgrade that breaks any of
//! those fails here. Never regenerate the vector to make this test pass.
//!
//! The vector names the two devices by id only. A session also belongs to an
//! account, so this test gives each device a fixed handle of its own. The
//! handles reach nothing that is frozen: the vector's store holds no session
//! record, which is the only record keyed by a peer, and libsignal puts the
//! two addresses into a message only when both are Signal service ids, which
//! the name of a peer never is.

mod common;

use common::{Device, bundle};
use handoff_core::encoding::{b64_decode, b64_encode};
use handoff_core::ids::{DeviceId, Handle};
use handoff_session::{
    DeviceIdentity, MemoryStore, Peer, RatchetMessage, RatchetStore, RecordKind, SessionError,
    decrypt,
};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../handoff-core/test-vectors.json");

/// The handles this test gives the vector's two devices.
const RECIPIENT_ACCOUNT: &str = "recipient";
const SENDER_ACCOUNT: &str = "sender";

struct RatchetVector {
    recipient_account: Handle,
    recipient_device: DeviceId,
    sender_account: Handle,
    sender_device: DeviceId,
    sender_box_pk: Vec<u8>,
    recipient_identity: DeviceIdentity,
    recipient_store: MemoryStore,
    message: RatchetMessage,
    key: Vec<u8>,
}

fn peer<'a>(account: &'a Handle, device: &'a DeviceId) -> Peer<'a> {
    Peer { account, device }
}

fn text<'a>(value: &'a Value, member: &str) -> &'a str {
    value[member]
        .as_str()
        .unwrap_or_else(|| panic!("ratchet vector has no string member {member}"))
}

fn bytes(value: &Value, member: &str) -> Vec<u8> {
    b64_decode("ratchet vector", text(value, member)).unwrap()
}

fn load_vector() -> RatchetVector {
    let all: Value = serde_json::from_str(VECTORS).unwrap();
    let vector = &all["ratchet"];

    let mut recipient_store = MemoryStore::new();
    for record in vector["recipient_store"].as_array().unwrap() {
        let kind = RecordKind::from_name(text(record, "kind")).unwrap();
        recipient_store
            .store(kind, text(record, "key"), &bytes(record, "value"))
            .unwrap();
    }
    RatchetVector {
        recipient_account: Handle::parse(RECIPIENT_ACCOUNT).unwrap(),
        recipient_device: DeviceId::parse(text(vector, "recipient_device")).unwrap(),
        sender_account: Handle::parse(SENDER_ACCOUNT).unwrap(),
        sender_device: DeviceId::parse(text(vector, "sender_device")).unwrap(),
        sender_box_pk: bytes(vector, "sender_box_pk"),
        recipient_identity: DeviceIdentity::from_bytes(&bytes(vector, "recipient_identity"))
            .unwrap(),
        recipient_store,
        message: RatchetMessage {
            message_type: u8::try_from(vector["message"]["type"].as_u64().unwrap()).unwrap(),
            body: bytes(&vector["message"], "body"),
        },
        key: bytes(vector, "key"),
    }
}

#[test]
fn frozen_ratchet_message_decrypts_to_the_frozen_key() {
    let mut vector = load_vector();
    assert_eq!(vector.message.message_type, 3);
    assert_eq!(vector.key.len(), 32);
    assert!(
        vector
            .recipient_store
            .keys(RecordKind::Session)
            .unwrap()
            .is_empty(),
        "nothing in the frozen store is keyed by a peer"
    );

    let key = decrypt(
        &vector.recipient_identity,
        peer(&vector.recipient_account, &vector.recipient_device),
        peer(&vector.sender_account, &vector.sender_device),
        &vector.sender_box_pk,
        &vector.message,
        &mut vector.recipient_store,
    )
    .unwrap();

    assert_eq!(key.as_slice(), vector.key.as_slice());
    // The session this message started is kept for the sender as this test
    // named it.
    assert_eq!(
        vector.recipient_store.keys(RecordKind::Session).unwrap(),
        [format!("{SENDER_ACCOUNT}/{}", vector.sender_device)]
    );
}

#[test]
fn frozen_ratchet_message_decrypts_only_once() {
    let mut vector = load_vector();
    let attempt = |store: &mut MemoryStore| {
        decrypt(
            &vector.recipient_identity,
            peer(&vector.recipient_account, &vector.recipient_device),
            peer(&vector.sender_account, &vector.sender_device),
            &vector.sender_box_pk,
            &vector.message,
            store,
        )
    };

    assert!(attempt(&mut vector.recipient_store).is_ok());
    assert_eq!(
        attempt(&mut vector.recipient_store),
        Err(SessionError::Duplicate)
    );
}

#[test]
fn frozen_ratchet_message_is_refused_for_another_sender_identity() {
    let mut vector = load_vector();
    let other = DeviceIdentity::generate().public_key();

    let result = decrypt(
        &vector.recipient_identity,
        peer(&vector.recipient_account, &vector.recipient_device),
        peer(&vector.sender_account, &vector.sender_device),
        &other,
        &vector.message,
        &mut vector.recipient_store,
    );

    assert_eq!(result, Err(SessionError::UntrustedIdentity));
}

/// Prints a new ratchet vector. It was run once to create the `"ratchet"`
/// member of `test-vectors.json`. Its output differs on every run because
/// libsignal's keys are random, so running it again is never the way to fix a
/// failing test above.
#[test]
#[ignore = "run once to create the vector; never to repair a failing test"]
fn generate_ratchet_vector() {
    let mut sender = Device::new();
    let mut recipient = Device::new();
    let published = recipient.publish(1);
    let recipient_store: Vec<Value> = recipient
        .store
        .entries()
        .map(|(kind, key, value)| {
            json!({ "kind": kind.as_str(), "key": key, "value": b64_encode(value) })
        })
        .collect();

    let key: Vec<u8> = (0u8..32).collect();
    let message = sender
        .send(
            &recipient.contact(),
            Some(&bundle(&published, Some(0))),
            &key,
        )
        .unwrap();

    let vector = json!({
        "recipient_device": recipient.id.as_str(),
        "sender_device": sender.id.as_str(),
        "sender_box_pk": b64_encode(&sender.identity.public_key()),
        "recipient_identity": b64_encode(&recipient.identity.to_bytes()),
        "recipient_store": recipient_store,
        "message": { "type": message.message_type, "body": b64_encode(&message.body) },
        "key": b64_encode(&key),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({ "ratchet": vector })).unwrap()
    );
}
