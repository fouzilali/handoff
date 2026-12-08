//! Helpers for the tests of the store. Every store here lives in a temporary
//! folder named by `HANDOFF_HOME`, so its storage key is kept in `device.key`
//! and no test touches a keychain or the real `~/.handoff`.

use std::collections::BTreeMap;
use std::fs;

use handoff_core::api::MessageState;
use handoff_core::crypto::encrypted_file_size;
use handoff_core::devicelist::{Device, DeviceList, SignedDeviceList};
use handoff_core::encoding::{B64, Sha256Hex};
use handoff_core::envelope::{BlobRef, Envelope, KeyEntry};
use handoff_core::header::{Attachment, Header, Status};
use handoff_core::ids::{Address, BlobId, DeviceId, Handle, MessageId};
use handoff_core::keys::SigningKey;
use handoff_core::pin::{Pin, SignedPin};
use handoff_core::time::Timestamp;
use handoff_session::{DeviceIdentity, Peer};
use tempfile::TempDir;

use super::{Direction, Holder, Message, Phase, Store, StoreOptions, Tx};
use crate::paths::Home;
use crate::paths::testing::{home_in, names_in};
use crate::storage_key::StorageKey;

/// A store in a temporary folder of its own.
///
/// The fields are dropped in this order: the store first, the folder last.
pub(crate) struct TestStore {
    /// The open store.
    pub(crate) store: Store,
    /// The handoff folder inside the temporary directory.
    pub(crate) home: Home,
    /// The temporary directory. Dropping it deletes the folder.
    pub(crate) dir: TempDir,
}

impl TestStore {
    /// A new, empty store with a storage key of its own.
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let store = open(&home).await;
        Self { dir, home, store }
    }

    /// Closes the store and opens it again, as a restart of the daemon does.
    pub(crate) async fn reopen(self) -> Self {
        let (dir, home) = self.close().await;
        let store = open(&home).await;
        Self { dir, home, store }
    }

    /// Closes the store and hands back its folder.
    pub(crate) async fn close(self) -> (TempDir, Home) {
        self.store.close().await;
        (self.dir, self.home)
    }
}

/// Opens the store of a folder with the folder's own storage key, making the
/// key first when there is none.
///
/// The store is opened the way tests open one, without the full sync that
/// makes a commit outlast a power cut: a test's folder is deleted when the
/// test ends, and with the full sync these tests take several times as long.
/// A test of what the daemon's store is like opens it with [`Store::open`].
pub(crate) async fn open(home: &Home) -> Store {
    let key = StorageKey::load_or_create(home).unwrap();
    Store::open_with_options(home, key, StoreOptions::for_tests())
        .await
        .unwrap()
}

/// True when `needle` occurs somewhere in `haystack`.
pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    assert!(!needle.is_empty(), "an empty needle is found everywhere");
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The bytes of `store.db` and of every file SQLite keeps beside it: a
/// journal or a write-ahead log, if one is there. What a copy of the store
/// would hold.
pub(crate) fn store_files(home: &Home) -> Vec<u8> {
    let mut bytes = Vec::new();
    for name in names_in(home.root()) {
        if name.starts_with("store.db") {
            bytes.extend_from_slice(&fs::read(home.root().join(name)).unwrap());
        }
    }
    assert!(!bytes.is_empty());
    bytes
}

/// Checks that SQLite left nothing beside `store.db`: no journal and no
/// write-ahead log that could hold an older copy of a page.
pub(crate) fn assert_only_store_db(home: &Home) {
    let beside: Vec<String> = names_in(home.root())
        .into_iter()
        .filter(|name| name.starts_with("store.db"))
        .collect();
    assert_eq!(beside, ["store.db"]);
}

/// Every table of the store with the query that shows its rows: one line of
/// text for each row, in which `quote` writes every value out exactly, a
/// byte string as hex.
const TABLE_DUMPS: &[(&str, &str)] = &[
    (
        "approved_threads",
        "SELECT quote(thread_id) || ',' || quote(expires_at) || ',' || quote(remaining_turns) \
         FROM approved_threads ORDER BY thread_id",
    ),
    (
        "contacts",
        "SELECT quote(handle) || ',' || quote(account_pk) || ',' || quote(pin) || ',' || \
         quote(pin_sig) || ',' || quote(pin_signer) || ',' || quote(pinned_at) \
         FROM contacts ORDER BY handle",
    ),
    (
        "device_account",
        "SELECT quote(id) || ',' || quote(sign_seed) || ',' || quote(identity) \
         FROM device_account ORDER BY id",
    ),
    (
        "device_lists",
        "SELECT quote(handle) || ',' || quote(list) || ',' || quote(sig) || ',' || \
         quote(highest_version) FROM device_lists ORDER BY handle",
    ),
    (
        "inbox_copies",
        "SELECT quote(message_id) || ',' || quote(sha256) || ',' || quote(cleaned) \
         FROM inbox_copies ORDER BY message_id",
    ),
    (
        "message_keys",
        "SELECT quote(message_id) || ',' || quote(sealed) FROM message_keys ORDER BY message_id",
    ),
    (
        "messages",
        "SELECT quote(id) || ',' || quote(thread) || ',' || quote(re) || ',' || quote(status) || \
         ',' || quote(direction) || ',' || quote(peer) || ',' || quote(from_device) || ',' || \
         quote(subject) || ',' || quote(created_at) || ',' || quote(expires_at) || ',' || \
         quote(attachment_sizes) || ',' || quote(envelope) || ',' || quote(sig) || ',' || \
         quote(hub_state) || ',' || quote(delivered) || ',' || quote(phase) || ',' || \
         quote(held_by) || ',' || quote(sent_by_session) || ',' || quote(to_device) || ',' || \
         quote(to_session) || ',' || quote(from_session) || ',' || quote(shared) || ',' || \
         quote(local_target_session) FROM messages ORDER BY id",
    ),
    (
        "meta",
        "SELECT quote(name) || ',' || quote(value) FROM meta ORDER BY name",
    ),
    (
        "named_sessions",
        "SELECT quote(id) || ',' || quote(device) || ',' || quote(name) || ',' || quote(place) || \
         ',' || quote(custom_name) FROM named_sessions ORDER BY id",
    ),
    (
        "outbox",
        "SELECT quote(message_id) || ',' || quote(body) || ',' || quote(attempts) || ',' || \
         quote(next_attempt_at) || ',' || quote(last_error) FROM outbox ORDER BY message_id",
    ),
    (
        "own_account",
        "SELECT quote(id) || ',' || quote(account_pk) FROM own_account ORDER BY id",
    ),
    (
        "own_device_lists",
        "SELECT quote(version) || ',' || quote(list) || ',' || quote(sig) \
         FROM own_device_lists ORDER BY version",
    ),
    (
        "ratchet_records",
        "SELECT quote(kind) || ',' || quote(key) || ',' || quote(sealed) \
         FROM ratchet_records ORDER BY kind, key",
    ),
    (
        "rekeys",
        "SELECT quote(message_id) || ',' || quote(device_id) || ',' || quote(sent) \
         FROM rekeys ORDER BY message_id, device_id",
    ),
    (
        "schema_migrations",
        "SELECT quote(version) FROM schema_migrations ORDER BY version",
    ),
    (
        "storage_key_check",
        "SELECT quote(id) || ',' || quote(sealed) FROM storage_key_check ORDER BY id",
    ),
];

/// Every row of every table of the store, as text. Two stores with the same
/// dump hold the same rows, down to the last byte of every sealed value.
pub(crate) async fn dump(store: &Store) -> Vec<String> {
    let mut tx = store.begin().await.unwrap();
    // A table added to the schema has to be added to the dump as well.
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
         ORDER BY name",
    )
    .fetch_all(tx.conn.raw())
    .await
    .unwrap();
    let dumped: Vec<&str> = TABLE_DUMPS.iter().map(|(table, _)| *table).collect();
    assert_eq!(tables, dumped, "the dump covers every table");

    let mut lines = Vec::new();
    for (table, query) in TABLE_DUMPS {
        let rows: Vec<String> = sqlx::query_scalar(*query)
            .fetch_all(tx.conn.raw())
            .await
            .unwrap();
        lines.extend(rows.into_iter().map(|row| format!("{table}: {row}")));
    }
    lines
}

/// Lets `store.db` grow no further, for as long as the store is open or until
/// [`allow_growth`]. SQLite never sets the limit below the present size of
/// the file, so asking for one page means "as large as it is now".
///
/// A write that needs a new page then fails with `SQLITE_FULL`. That is one of
/// the errors after which SQLite rolls the whole transaction back by itself
/// and goes on without one.
pub(crate) async fn forbid_growth(tx: &mut Tx) {
    let limit: i64 = sqlx::query_scalar("PRAGMA max_page_count = 1")
        .fetch_one(tx.conn.raw())
        .await
        .unwrap();
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(tx.conn.raw())
        .await
        .unwrap();
    assert_eq!(limit, pages, "the file is at its limit");
}

/// Undoes [`forbid_growth`].
pub(crate) async fn allow_growth(tx: &mut Tx) {
    sqlx::query("PRAGMA max_page_count = 4294967294")
        .fetch_all(tx.conn.raw())
        .await
        .unwrap();
}

/// A time written as in section 6.
pub(crate) fn time(text: &str) -> Timestamp {
    Timestamp::parse(text).unwrap()
}

/// An account with one device, with real keys: enough to sign device lists,
/// pins and envelopes and to run ratchet sessions.
pub(crate) struct Party {
    /// The account's handle.
    pub(crate) handle: Handle,
    /// The account's address on the test hub.
    pub(crate) address: Address,
    /// The account key.
    pub(crate) account_key: SigningKey,
    /// The device's id.
    pub(crate) device_id: DeviceId,
    /// The device's signing key.
    pub(crate) device_key: SigningKey,
    /// The device's libsignal identity.
    pub(crate) identity: DeviceIdentity,
}

impl Party {
    /// A new account with this handle and a device with a random id.
    pub(crate) fn new(handle: &str) -> Self {
        let handle = Handle::parse(handle).unwrap();
        Self {
            address: Address::new(handle.clone(), "hub.example").unwrap(),
            handle,
            account_key: SigningKey::generate(),
            device_id: DeviceId::generate(),
            device_key: SigningKey::generate(),
            identity: DeviceIdentity::generate(),
        }
    }

    /// This device as one end of a ratchet session.
    pub(crate) fn peer(&self) -> Peer<'_> {
        Peer {
            account: &self.handle,
            device: &self.device_id,
        }
    }

    /// The account's device list at `version`, naming its one device. Above
    /// version 1 it names a list before it that nobody has: the store
    /// remembers lists and does not walk their chain (section 4).
    pub(crate) fn device_list(&self, version: u64) -> DeviceList {
        DeviceList {
            v: 1,
            handle: self.handle.clone(),
            account_pk: self.account_key.verifying_key(),
            version,
            prev: (version != 1).then_some(handoff_core::encoding::Sha256Hex([0x11; 32])),
            devices: vec![Device {
                id: self.device_id.clone(),
                name: "test device".to_owned(),
                sign_pk: self.device_key.verifying_key(),
                box_pk: B64(self.identity.public_key()),
                added_at: time("2026-11-23T10:00:00Z"),
            }],
            issued_at: time("2026-11-23T10:00:00Z"),
        }
    }

    /// The device list at `version`, signed by the account key.
    pub(crate) fn signed_device_list(&self, version: u64) -> SignedDeviceList {
        self.device_list(version).sign(&self.account_key).unwrap()
    }

    /// The pin this account's device makes for `contact`.
    pub(crate) fn pin_for(&self, contact: &Party, created_at: &str) -> Pin {
        Pin {
            owner: self.handle.clone(),
            contact: contact.handle.clone(),
            contact_account_pk: contact.account_key.verifying_key(),
            created_at: time(created_at),
        }
    }

    /// That pin, signed by this account's device.
    pub(crate) fn signed_pin_for(&self, contact: &Party, created_at: &str) -> SignedPin {
        self.pin_for(contact, created_at)
            .sign(&self.device_id, &self.device_key)
            .unwrap()
    }
}

/// The id of test message number `n`, below 10000. A higher number gives a
/// higher id.
pub(crate) fn message_id(n: u64) -> MessageId {
    assert!(n < 10_000);
    MessageId::parse(&format!("msg_01JDK5Z8Q4T7W9X2R6M3N0{n:04}")).unwrap()
}

/// The number a test message id was made from.
pub(crate) fn number_of(id: &MessageId) -> u64 {
    id.as_str()[id.as_str().len() - 4..].parse().unwrap()
}

/// Test message number `n`: a new conversation from `from` to `to` with one
/// file, in a real envelope signed by `from`'s device. It is waiting on the
/// hub, pending here, and expires 7 days after `created_at`.
///
/// `direction` says how the device that stores it sees it, which decides
/// who the other party is.
pub(crate) fn message(
    from: &Party,
    to: &Party,
    direction: Direction,
    n: u64,
    created_at: &str,
) -> Message {
    build_message(from, to, direction, message_header(from, to, n, created_at))
}

/// The header of test message number `n`, as [`message`] builds it: one
/// file of 2048 bytes.
pub(crate) fn message_header(from: &Party, to: &Party, n: u64, created_at: &str) -> Header {
    let id = message_id(n);
    Header {
        thread: id.clone(),
        id,
        from: from.address.clone(),
        to: to.address.clone(),
        subject: format!("Subject of message {n}"),
        created: time(created_at),
        expires: None,
        re: None,
        status: None,
        to_device: None,
        to_session: None,
        from_session: None,
        approved: None,
        shared: false,
        attachments: vec![Attachment {
            name: format!("file-{n}.csv"),
            size: 2048,
            sha256: Sha256Hex([n as u8; 32]),
        }],
        unknown: Vec::new(),
    }
}

/// Test message number `n`: a reply from `from` to `to` in the conversation
/// of `original`, with two files, written 5 minutes after it.
pub(crate) fn reply_to(
    original: &Message,
    from: &Party,
    to: &Party,
    direction: Direction,
    n: u64,
    status: Option<Status>,
) -> Message {
    let header = reply_header(original, from, to, n, status);
    build_message(from, to, direction, header)
}

/// The header of reply number `n`, as [`reply_to`] builds it: two files, of
/// 100000 and 200000 bytes.
pub(crate) fn reply_header(
    original: &Message,
    from: &Party,
    to: &Party,
    n: u64,
    status: Option<Status>,
) -> Header {
    Header {
        id: message_id(n),
        thread: original.thread.clone(),
        from: from.address.clone(),
        to: to.address.clone(),
        subject: format!("Reply number {n}"),
        created: original.created_at.plus_seconds(300).unwrap(),
        expires: None,
        re: Some(original.id.clone()),
        status,
        to_device: None,
        to_session: None,
        from_session: None,
        approved: None,
        shared: false,
        attachments: (1..=2u8)
            .map(|file| Attachment {
                name: format!("reply-{n}-{file}.txt"),
                size: u64::from(file) * 100_000,
                sha256: Sha256Hex([file; 32]),
            })
            .collect(),
        unknown: Vec::new(),
    }
}

fn build_message(from: &Party, to: &Party, direction: Direction, header: Header) -> Message {
    let blobs = header
        .attachments
        .iter()
        .map(|attachment| BlobRef {
            id: BlobId::generate(),
            size: encrypted_file_size(attachment.size),
            sha256: Sha256Hex::of(attachment.name.as_bytes()),
        })
        .collect();
    let mut keys = BTreeMap::new();
    if to.device_id != from.device_id {
        keys.insert(
            to.device_id.clone(),
            KeyEntry {
                message_type: 3,
                body: B64(vec![1, 2, 3]),
            },
        );
    }
    let envelope = Envelope::for_message(
        &header,
        from.device_id.clone(),
        b"the encrypted body",
        blobs,
        keys,
    )
    .unwrap()
    .sign(&from.device_key)
    .unwrap();

    Message {
        peer: match direction {
            Direction::Incoming | Direction::Own => from.address.clone(),
            Direction::Sent => to.address.clone(),
        },
        direction,
        from_device: from.device_id.clone(),
        created_at: header.created,
        expires_at: header.expires_at().unwrap(),
        id: header.id,
        thread: header.thread,
        re: header.re,
        status: header.status,
        subject: header.subject,
        attachment_sizes: header
            .attachments
            .iter()
            .map(|attachment| attachment.size)
            .collect(),
        envelope,
        hub_state: MessageState::Waiting,
        delivered: false,
        phase: Phase::Pending,
        holder: Holder::Nobody,
        sent_by_session: None,
        to_device: header.to_device,
        to_session: header.to_session,
        from_session: header.from_session,
        shared: matches!(direction, Direction::Own) && header.shared,
        local_target_session: None,
    }
}
