//! The storage interface the daemon implements, and an in-memory version.

use std::collections::BTreeMap;

use zeroize::Zeroize;

use crate::error::StoreError;

/// What a stored record is. Together with a text key it names one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordKind {
    /// libsignal's session record with one remote device. The key is
    /// `<handle>/<device id>`: the handle of that device's account, a slash,
    /// and the device's id. A device id alone is not enough, because two
    /// accounts may list the same one.
    Session,
    /// A one-time elliptic-curve pre-key record. The key is its id in decimal.
    PreKey,
    /// A signed pre-key record. The key is its id in decimal.
    SignedPreKey,
    /// A one-time post-quantum pre-key record. The key is its id in decimal.
    KyberPreKey,
    /// A last-resort post-quantum pre-key record. The key is its id in decimal.
    LastResortKyberPreKey,
    /// A note that a last-resort key was used with one base key, kept so the
    /// same pre-key message cannot be replayed. The value is empty.
    UsedLastResort,
    /// The next unused pre-key id.
    Counter,
}

impl RecordKind {
    /// Every kind, in a fixed order.
    pub const ALL: [RecordKind; 7] = [
        RecordKind::Session,
        RecordKind::PreKey,
        RecordKind::SignedPreKey,
        RecordKind::KyberPreKey,
        RecordKind::LastResortKyberPreKey,
        RecordKind::UsedLastResort,
        RecordKind::Counter,
    ];

    /// A stable name for the kind, for use as a database column value. The
    /// names are part of the frozen ratchet test vector and never change.
    pub const fn as_str(self) -> &'static str {
        match self {
            RecordKind::Session => "session",
            RecordKind::PreKey => "prekey",
            RecordKind::SignedPreKey => "signed_prekey",
            RecordKind::KyberPreKey => "kyber_prekey",
            RecordKind::LastResortKyberPreKey => "last_resort_kyber_prekey",
            RecordKind::UsedLastResort => "used_last_resort",
            RecordKind::Counter => "counter",
        }
    }

    /// The kind with that name, as [`RecordKind::as_str`] wrote it.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// Storage for ratchet state, supplied by the daemon.
///
/// Values are opaque bytes and most of them hold private keys. The daemon
/// keeps them encrypted in `store.db` and wraps every call into this crate in
/// one database transaction that commits before the result is used (section
/// 6, "One writer"). When a call into this crate returns an error, the daemon
/// rolls that transaction back.
pub trait RatchetStore {
    /// Returns the record, or `None` when there is none.
    fn load(&self, kind: RecordKind, key: &str) -> Result<Option<Vec<u8>>, StoreError>;

    /// Writes the record, replacing any earlier one.
    fn store(&mut self, kind: RecordKind, key: &str, value: &[u8]) -> Result<(), StoreError>;

    /// Deletes the record. Deleting a record that does not exist succeeds.
    fn remove(&mut self, kind: RecordKind, key: &str) -> Result<(), StoreError>;

    /// Returns the keys of every record of one kind, in any order.
    fn keys(&self, kind: RecordKind) -> Result<Vec<String>, StoreError>;
}

/// A [`RatchetStore`] held in memory, for tests. Cloning it takes a snapshot.
#[derive(Clone, Default)]
pub struct MemoryStore {
    records: BTreeMap<(RecordKind, String), Vec<u8>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every record, ordered by kind and then by key.
    pub fn entries(&self) -> impl Iterator<Item = (RecordKind, &str, &[u8])> {
        self.records
            .iter()
            .map(|((kind, key), value)| (*kind, key.as_str(), value.as_slice()))
    }
}

impl RatchetStore for MemoryStore {
    fn load(&self, kind: RecordKind, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.records.get(&(kind, key.to_owned())).cloned())
    }

    fn store(&mut self, kind: RecordKind, key: &str, value: &[u8]) -> Result<(), StoreError> {
        if let Some(mut old) = self.records.insert((kind, key.to_owned()), value.to_vec()) {
            old.zeroize();
        }
        Ok(())
    }

    fn remove(&mut self, kind: RecordKind, key: &str) -> Result<(), StoreError> {
        if let Some(mut old) = self.records.remove(&(kind, key.to_owned())) {
            old.zeroize();
        }
        Ok(())
    }

    fn keys(&self, kind: RecordKind) -> Result<Vec<String>, StoreError> {
        Ok(self
            .records
            .keys()
            .filter(|(record_kind, _)| *record_kind == kind)
            .map(|(_, key)| key.clone())
            .collect())
    }
}

impl Drop for MemoryStore {
    fn drop(&mut self) {
        for value in self.records.values_mut() {
            value.zeroize();
        }
    }
}
