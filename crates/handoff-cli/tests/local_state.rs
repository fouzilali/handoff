//! The client's local state, used through its public interface alone, the way
//! the daemon uses it (section 9, "Daemon"; section 6, "Sending" and
//! "Receiving").
//!
//! Two devices, each with a folder, a storage key and a store of its own,
//! carry one message from sender to recipient: written, encrypted and queued
//! on one side, verified, decrypted, accepted and closed on the other. There
//! is no hub here. What the hub would pass on is handed over directly.
//!
//! Every folder is a temporary one named by `HANDOFF_HOME`, so no test here
//! touches a keychain or the real `~/.handoff`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use handoff_cli::config::Config;
use handoff_cli::paths::{HOME_VAR, Home, create_private_dir, write_private, write_private_new};
use handoff_cli::storage_key::StorageKey;
use handoff_cli::store::{Direction, Holder, Message, Phase, Store, StoreError};
use handoff_core::api::MessageState;
use handoff_core::crypto::{MessageKey, decrypt_body, encrypt_body};
use handoff_core::devicelist::{Device, DeviceList, SignedDeviceList};
use handoff_core::encoding::B64;
use handoff_core::envelope::{Envelope, KeyEntry, SignedEnvelope, WireMessage};
use handoff_core::header::{Header, parse_message, write_message};
use handoff_core::ids::{Address, DeviceId, Handle, MessageId};
use handoff_core::keys::SigningKey;
use handoff_core::pin::Pin;
use handoff_core::time::Timestamp;
use handoff_session::{
    Peer, PreKeyBundle, RatchetMessage, SessionError, decrypt, encrypt, generate_prekeys,
};
use tempfile::TempDir;

/// 2026-11-23T10:15:00Z.
const NOW_SECONDS: i64 = 1_795_428_900;
const NOW_MILLIS: u64 = 1_795_428_900_000;

const BODY: &str = "Point api.example.com at the new load balancer, TTL 300.\n";

/// One install of the client: its folder and its open store. The account key
/// is here only because the test plays the person who keeps it.
struct Install {
    store: Store,
    home: Home,
    config: Config,
    address: Address,
    account_key: SigningKey,
    _dir: TempDir,
}

fn home_in(dir: &Path) -> Home {
    let folder = dir.join("handoff");
    Home::resolve(move |name| (name == HOME_VAR).then(|| OsString::from(folder.as_os_str())))
        .unwrap()
}

/// What `handoff init` does to the folder: a storage key, the store, the
/// device's keys and `config.json`.
async fn init(handle: &str) -> Install {
    let dir = tempfile::tempdir().unwrap();
    let home = home_in(dir.path());
    assert!(Config::load(&home).unwrap().is_none(), "not signed in yet");

    let key = StorageKey::load_or_create(&home).unwrap();
    let store = Store::open(&home, key).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(tx.device_account().await.unwrap().is_none());
    tx.create_device_account(
        &SigningKey::generate(),
        &handoff_session::DeviceIdentity::generate(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let handle = Handle::parse(handle).unwrap();
    let config = Config {
        hub: "http://localhost:8787".to_owned(),
        handle: handle.clone(),
        device_id: DeviceId::generate(),
        device_name: "test device".to_owned(),
    };
    config.save(&home).unwrap();
    Install {
        store,
        home,
        address: Address::new(handle, "localhost").unwrap(),
        config,
        account_key: SigningKey::generate(),
        _dir: dir,
    }
}

impl Install {
    fn peer(&self) -> Peer<'_> {
        Peer {
            account: &self.config.handle,
            device: &self.config.device_id,
        }
    }

    /// The account's device list, version 1, signed by the account key.
    async fn device_list(&self) -> (SignedDeviceList, DeviceList) {
        let mut tx = self.store.begin().await.unwrap();
        let account = tx.device_account().await.unwrap().unwrap();
        let list = DeviceList {
            v: 1,
            handle: self.config.handle.clone(),
            account_pk: self.account_key.verifying_key(),
            version: 1,
            prev: None,
            devices: vec![Device {
                id: self.config.device_id.clone(),
                name: self.config.device_name.clone(),
                sign_pk: account.signing_key.verifying_key(),
                box_pk: B64(account.identity.public_key()),
                added_at: Timestamp::from_unix(NOW_SECONDS).unwrap(),
            }],
            issued_at: Timestamp::from_unix(NOW_SECONDS).unwrap(),
        };
        (list.sign(&self.account_key).unwrap(), list)
    }

    /// Pins `other` as a contact and remembers its device list, as accepting
    /// an invite does (section 4).
    async fn add_contact(&self, other: &Install) {
        let (own_signed, own_list) = self.device_list().await;
        let (their_signed, _) = other.device_list().await;

        let mut tx = self.store.begin().await.unwrap();
        let account = tx.device_account().await.unwrap().unwrap();
        tx.put_device_list(&own_signed, &own_list).await.unwrap();

        let pin = Pin {
            owner: self.config.handle.clone(),
            contact: other.config.handle.clone(),
            contact_account_pk: other.account_key.verifying_key(),
            created_at: Timestamp::from_unix(NOW_SECONDS).unwrap(),
        };
        let signed_pin = pin
            .sign(&self.config.device_id, &account.signing_key)
            .unwrap();
        // The pin is verified against the own device list before it is kept.
        let verified_pin = signed_pin.verify(&own_list).unwrap();
        tx.put_contact(&signed_pin, &verified_pin).await.unwrap();

        // The contact's list is verified against the pinned key and against
        // the highest version seen so far, and then remembered.
        let highest = tx
            .device_list(&other.config.handle)
            .await
            .unwrap()
            .map_or(0, |stored| stored.highest_version);
        let their_list = their_signed
            .verify_not_rolled_back(
                &other.config.handle,
                &verified_pin.contact_account_pk,
                highest,
            )
            .unwrap();
        tx.put_device_list(&their_signed, &their_list)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// The verified device list of a contact, read back from the store.
    async fn verified_list_of(&self, handle: &Handle) -> DeviceList {
        let mut tx = self.store.begin().await.unwrap();
        let contact = tx.contact(handle).await.unwrap().expect("a contact");
        let stored = tx.device_list(handle).await.unwrap().expect("its list");
        stored
            .signed
            .verify_not_rolled_back(handle, &contact.account_pk, stored.highest_version)
            .unwrap()
    }

    async fn restart(self) -> Self {
        self.store.close().await;
        let key = StorageKey::load(&self.home)
            .unwrap()
            .expect("the key of the folder");
        let store = Store::open(&self.home, key).await.unwrap();
        let config = Config::load(&self.home).unwrap().expect("signed in");
        assert_eq!(config, self.config);
        Self {
            store,
            config,
            ..self
        }
    }
}

#[tokio::test]
async fn a_message_goes_from_one_install_to_another_and_is_accepted_and_closed() {
    let alice = init("alice").await;
    let bob = init("bobby").await;
    alice.add_contact(&bob).await;
    bob.add_contact(&alice).await;

    // Bob makes pre-keys. The hub would hand one bundle of them to Alice.
    let bob_keys = {
        let mut tx = bob.store.begin().await.unwrap();
        let account = tx.device_account().await.unwrap().unwrap();
        let keys = tx
            .ratchet(|records| generate_prekeys(&account.identity, records, 2, NOW_MILLIS))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        keys
    };
    let bundle = PreKeyBundle {
        signed_prekey: bob_keys.signed_prekey.clone(),
        pq_prekey: bob_keys.pq_prekeys[0].clone(),
        prekey: Some(bob_keys.prekeys[0].clone()),
    };

    // ---- Alice sends (section 6, "Sending") ----
    let id = MessageId::generate(NOW_MILLIS);
    let header = Header {
        id: id.clone(),
        thread: id.clone(),
        from: alice.address.clone(),
        to: bob.address.clone(),
        subject: "Point api at the new load balancer".to_owned(),
        created: Timestamp::from_unix(NOW_SECONDS).unwrap(),
        expires: None,
        re: None,
        status: None,
        to_device: None,
        to_session: None,
        from_session: None,
        shared: false,
        approved: None,
        attachments: Vec::new(),
        unknown: Vec::new(),
    };
    let markdown = write_message(&header, BODY).unwrap();
    let key = MessageKey::generate();
    let encrypted_body = encrypt_body(&key, &id, markdown.as_bytes());
    let bob_list = alice.verified_list_of(&bob.config.handle).await;
    let bob_device = bob_list.device(&bob.config.device_id).unwrap();

    // One transaction: the session with Bob's device moves on, and the
    // message, its key and its outbox entry are stored. Nothing of it exists
    // unless all of it does.
    let mut tx = alice.store.begin().await.unwrap();
    let account = tx.device_account().await.unwrap().unwrap();
    let ratchet_message = tx
        .ratchet(|records| {
            encrypt(
                &account.identity,
                alice.peer(),
                bob.peer(),
                bob_device.box_pk.as_bytes(),
                Some(&bundle),
                key.as_bytes(),
                records,
                NOW_MILLIS,
            )
        })
        .await
        .unwrap();
    let mut keys = BTreeMap::new();
    keys.insert(
        bob.config.device_id.clone(),
        KeyEntry {
            message_type: ratchet_message.message_type,
            body: B64(ratchet_message.body),
        },
    );
    let envelope = Envelope::for_message(
        &header,
        alice.config.device_id.clone(),
        &encrypted_body,
        Vec::new(),
        keys,
    )
    .unwrap();
    let signed = envelope.sign(&account.signing_key).unwrap();
    let request_body = serde_json::to_vec(&WireMessage {
        signed: signed.clone(),
        body: encrypted_body,
    })
    .unwrap();
    let sent = Message::new(Direction::Sent, &envelope, signed, &header);
    assert_eq!(sent.peer, bob.address);
    tx.insert_message(&sent).await.unwrap();
    tx.put_message_key(&id, &key).await.unwrap();
    tx.queue_outbox(&id, &request_body, NOW_MILLIS)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    create_private_dir(&alice.home.outbox_message_dir(&id)).unwrap();
    write_private(&alice.home.outbox_message_file(&id), markdown.as_bytes()).unwrap();

    // Alice's daemon restarts before it reaches the hub. The message is
    // still queued, byte for byte.
    let alice = alice.restart().await;
    let mut tx = alice.store.begin().await.unwrap();
    let due = tx.outbox_due(NOW_MILLIS).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].body, request_body);
    // "The hub accepted it."
    let posted: WireMessage = serde_json::from_slice(&due[0].body).unwrap();
    assert!(tx.remove_outbox(&id).await.unwrap());
    tx.commit().await.unwrap();

    // ---- Bob receives (section 6, "Receiving") ----
    let alice_list = bob.verified_list_of(&alice.config.handle).await;
    let received: Envelope = posted.signed.verify(&alice.address, &alice_list).unwrap();
    assert_eq!(received.to, bob.address);
    let entry = &received.keys[&bob.config.device_id];
    let from_device = alice_list.device(&received.from_device).unwrap();

    let mut tx = bob.store.begin().await.unwrap();
    assert!(
        tx.message(&received.id).await.unwrap().is_none(),
        "the id is new"
    );
    let account = tx.device_account().await.unwrap().unwrap();
    let sender = Peer {
        account: received.from.handle(),
        device: &received.from_device,
    };
    let opened = tx
        .ratchet(|records| {
            decrypt(
                &account.identity,
                bob.peer(),
                sender,
                from_device.box_pk.as_bytes(),
                &RatchetMessage {
                    message_type: entry.message_type,
                    body: entry.body.as_bytes().to_vec(),
                },
                records,
            )
        })
        .await
        .unwrap();
    let received_key = MessageKey::from_slice(&opened).unwrap();
    assert!(received.body_sha256.matches(&posted.body));
    let plaintext = decrypt_body(&received_key, &received.id, &posted.body).unwrap();
    let (received_header, received_body) = parse_message(&plaintext).unwrap();
    received.check_header(&received_header).unwrap();
    let mut incoming = Message::new(
        Direction::Incoming,
        &received,
        posted.signed.clone(),
        &received_header,
    );
    incoming.delivered = true;
    tx.insert_message(&incoming).await.unwrap();
    tx.put_message_key(&received.id, &received_key)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(received_body, BODY);

    // The same ratchet message never decrypts twice (section 6, "Decrypt
    // once"), so the key in the store is the only copy Bob will ever have.
    let again: Result<_, StoreError> = bob
        .store
        .ratchet(|records| {
            decrypt(
                &account.identity,
                bob.peer(),
                sender,
                from_device.box_pk.as_bytes(),
                &RatchetMessage {
                    message_type: entry.message_type,
                    body: entry.body.as_bytes().to_vec(),
                },
                records,
            )
        })
        .await;
    assert!(
        matches!(again, Err(StoreError::Ratchet(SessionError::Duplicate))),
        "{:?}",
        again.map(|key| key.len())
    );

    // ---- Bob's daemon restarts, and then a person accepts ----
    let bob = bob.restart().await;
    let now = Timestamp::from_unix(NOW_SECONDS + 60).unwrap();
    let mut tx = bob.store.begin().await.unwrap();
    let waiting = tx.messages_waiting(now).await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].id, id);
    assert_eq!(waiting[0].subject, "Point api at the new load balancer");
    assert_eq!(waiting[0].peer, alice.address);
    // The stored envelope still verifies, and the stored key still opens
    // the body that the hub holds.
    let stored_key = tx.message_key(&id).await.unwrap().expect("the kept key");
    waiting[0]
        .envelope
        .verify(&alice.address, &alice_list)
        .unwrap();
    let again = decrypt_body(&stored_key, &id, &posted.body).unwrap();
    assert_eq!(again, markdown.as_bytes());

    // Accepted from the terminal: the content goes to inbox/, and the device
    // holds the message.
    create_private_dir(&bob.home.inbox_files_dir(&id)).unwrap();
    write_private(&bob.home.inbox_message_file(&id), &again).unwrap();
    write_private_new(&bob.home.inbox_files_dir(&id).join("notes.txt"), b"a file").unwrap();
    assert!(tx.set_message_phase(&id, Phase::Accepted).await.unwrap());
    assert!(tx.set_message_holder(&id, &Holder::Device).await.unwrap());
    assert!(
        tx.set_message_hub_state(&id, MessageState::Claimed)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let mut tx = bob.store.begin().await.unwrap();
    assert!(tx.messages_waiting(now).await.unwrap().is_empty());
    assert_eq!(tx.messages_held_by(&Holder::Device).await.unwrap().len(), 1);
    assert!(
        tx.messages_with_a_key_to_delete(now)
            .await
            .unwrap()
            .is_empty()
    );

    // ---- The work is done: the message closes, and its key goes ----
    assert!(
        tx.set_message_hub_state(&id, MessageState::Done)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.messages_with_a_key_to_delete(now).await.unwrap().len(),
        1
    );
    assert!(tx.set_message_phase(&id, Phase::Closed).await.unwrap());
    assert!(tx.set_message_holder(&id, &Holder::Nobody).await.unwrap());
    assert!(tx.delete_message_key(&id).await.unwrap());
    tx.commit().await.unwrap();

    let bob = bob.restart().await;
    let mut tx = bob.store.begin().await.unwrap();
    assert!(tx.message_key(&id).await.unwrap().is_none());
    let closed = tx.message(&id).await.unwrap().expect("the row stays");
    assert_eq!(closed.phase, Phase::Closed);
    assert_eq!(closed.hub_state, MessageState::Done);
    assert!(
        tx.messages_with_a_key_to_delete(now)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        std::fs::read(bob.home.inbox_message_file(&id)).unwrap(),
        markdown.as_bytes()
    );
    drop(tx);

    // ---- Alice hears that it is done, and drops her copy of the key ----
    let mut tx = alice.store.begin().await.unwrap();
    let sent = tx
        .messages_sent_since(Timestamp::from_unix(NOW_SECONDS).unwrap())
        .await
        .unwrap();
    assert_eq!(sent.len(), 1);
    assert!(tx.message_key(&id).await.unwrap().is_some());
    assert!(tx.set_message_delivered(&id, true).await.unwrap());
    assert!(
        tx.set_message_hub_state(&id, MessageState::Done)
            .await
            .unwrap()
    );
    assert!(tx.set_message_phase(&id, Phase::Closed).await.unwrap());
    assert!(tx.delete_message_key(&id).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = alice.store.begin().await.unwrap();
    assert!(tx.message_key(&id).await.unwrap().is_none());
    assert!(tx.message(&id).await.unwrap().unwrap().delivered);
    let _: SignedEnvelope = tx.message(&id).await.unwrap().unwrap().envelope;
}
