//! Ratchet state: the records `handoff-session` keeps for libsignal (section
//! 6, "Ratchet sessions").
//!
//! Ratchet state changes with every message, and section 6 gives it one
//! writer: "Only the daemon reads or writes it, inside a database transaction
//! that commits before the result is used." [`Tx::ratchet`] and
//! [`Store::ratchet`] are the only way to it.
//!
//! A call into `handoff-session` is synchronous, and the database is not. So
//! a ratchet operation runs in three steps inside one transaction:
//!
//! 1. every record is read from the table, still sealed;
//! 2. the operation runs against those records in memory, where a record is
//!    opened only when the operation asks for it, and what the operation
//!    stores or removes is noted and not yet written;
//! 3. if the operation succeeded, what it stored is sealed and written, and
//!    what it removed is deleted.
//!
//! An operation that fails therefore writes nothing at all.
//!
//! # A record that does not open
//!
//! A stored record that was damaged, or moved to another place in the table,
//! does not open. What follows depends on what the record is:
//!
//! - A session counts as no session, and the operation goes on as it does
//!   for a device it has no session with. Sending then reports
//!   `SessionError::NoSession`, which makes the caller claim a pre-key bundle,
//!   and a pre-key message that arrives starts the session again over the
//!   damaged record. That is what lets the re-keying of section 6, "Broken
//!   sessions", mend such a session: nothing there has the receiving device
//!   repair its own record first. The record's name is still listed among
//!   the sessions until it is replaced or dropped.
//! - Every other record is the device's own: one of its keys, the note that
//!   a last-resort key was used, or its id counter. Nothing replaces those.
//!   The operation fails with [`StoreError::Unsealable`] and nothing it did
//!   is kept, also when it went on after the read that failed.

use std::cell::Cell;
use std::collections::BTreeMap;

use handoff_session::{RatchetStore, RecordKind, SessionError, StoreError as RecordError};
use zeroize::Zeroizing;

use super::{Store, StoreError, Tx, column, corrupt, slots};
use crate::storage_key::StorageKey;

/// A record's kind and its key within that kind.
type Name = (RecordKind, String);

impl Store {
    /// Runs one ratchet operation in a transaction of its own and commits
    /// it before returning what the operation returned.
    ///
    /// `operation` is one or more calls into `handoff-session`, such as
    /// `generate_prekeys`, `encrypt`, `decrypt` or `discard_session`, made
    /// with the store it is given. When it returns an error, or anything else
    /// fails, the ratchet state stays exactly as it was and the error comes
    /// back as [`StoreError::Ratchet`].
    ///
    /// ```no_run
    /// # use handoff_cli::store::{Store, StoreError};
    /// # use handoff_core::crypto::MessageKey;
    /// # use handoff_session::{DeviceIdentity, Peer, RatchetMessage, encrypt};
    /// # async fn example(
    /// #     store: &Store,
    /// #     identity: &DeviceIdentity,
    /// #     me: Peer<'_>,
    /// #     them: Peer<'_>,
    /// #     box_pk: &[u8],
    /// #     key: &MessageKey,
    /// #     now: u64,
    /// # ) -> Result<RatchetMessage, StoreError> {
    /// let message = store
    ///     .ratchet(|records| encrypt(identity, me, them, box_pk, None, key.as_bytes(), records, now))
    ///     .await?;
    /// # Ok(message)
    /// # }
    /// ```
    ///
    /// When this returns `Ok`, the new state is committed, so the result may
    /// be used: sent to the hub, or shown. Do not drop the returned future half
    /// way. The operation may then have been committed with nobody to receive
    /// its result, and a ratchet message decrypts only once.
    ///
    /// A result that must not be lost belongs in the same transaction as the
    /// ratchet step that produced it: the message key that `decrypt` returns
    /// is kept with [`Tx::put_message_key`]. Use [`Tx::ratchet`] for that.
    ///
    /// This begins a transaction like [`Store::begin`] does, so it waits for
    /// every open [`Tx`] of this store. Calling it while the caller itself
    /// still holds a `Tx` can therefore only time out.
    pub async fn ratchet<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut dyn RatchetStore) -> Result<T, SessionError>,
    {
        let mut tx = self.begin().await?;
        let result = tx.ratchet(operation).await?;
        tx.commit().await?;
        Ok(result)
    }
}

impl Tx {
    /// Runs one ratchet operation as part of this transaction.
    ///
    /// `operation` is one or more calls into `handoff-session` made with the
    /// store it is given. When it returns an error, nothing it did is kept:
    /// the error comes back as [`StoreError::Ratchet`], and the transaction
    /// goes on as if the operation had never run.
    ///
    /// `operation` must hand on the error of a call that failed. A call may
    /// have stored part of its work before it failed, and an operation that
    /// returns `Ok` all the same has that part kept.
    ///
    /// What a successful operation changed is part of this transaction like
    /// everything else, and is kept only by [`Tx::commit`]. **Do not use the
    /// result outside this transaction before `commit` has returned `Ok`**
    /// (section 6, "One writer"). Until then, store what must survive in the
    /// same transaction:
    ///
    /// ```no_run
    /// # use handoff_cli::store::{Message, Store};
    /// # use handoff_core::crypto::MessageKey;
    /// # use handoff_session::{DeviceIdentity, Peer, RatchetMessage, decrypt};
    /// # async fn example(
    /// #     store: &Store,
    /// #     identity: &DeviceIdentity,
    /// #     me: Peer<'_>,
    /// #     sender: Peer<'_>,
    /// #     box_pk: &[u8],
    /// #     ratchet_message: &RatchetMessage,
    /// #     message: &Message,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut tx = store.begin().await?;
    /// let key = tx
    ///     .ratchet(|records| decrypt(identity, me, sender, box_pk, ratchet_message, records))
    ///     .await?;
    /// tx.insert_message(message).await?;
    /// tx.put_message_key(&message.id, &MessageKey::from_slice(&key)?).await?;
    /// tx.commit().await?;
    /// // Only now tell the hub that the message was delivered.
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A ratchet message decrypts only once (section 6, "Decrypt once"). If
    /// the key were committed in a later transaction and the daemon stopped
    /// in between, the key would be gone for good.
    ///
    /// For the same reason, a call that is dropped while it writes, as a
    /// timeout around it does, loses the transaction: its result never
    /// arrived, so what it did must not be committed. Every later call on
    /// this `Tx` then fails with [`StoreError::TransactionLost`].
    pub async fn ratchet<T, F>(&mut self, operation: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut dyn RatchetStore) -> Result<T, SessionError>,
    {
        // Step 1: every record, still sealed.
        let rows = sqlx::query("SELECT kind, key, sealed FROM ratchet_records")
            .fetch_all(self.conn.get()?)
            .await?;
        let what = "ratchet record";
        let mut stored = BTreeMap::new();
        for row in &rows {
            let kind: String = column(row, "kind", what)?;
            let kind = RecordKind::from_name(&kind).ok_or_else(|| corrupt(what))?;
            let key: String = column(row, "key", what)?;
            stored.insert((kind, key), column(row, "sealed", what)?);
        }

        // Step 2: the operation, which never waits.
        let (outcome, changes, unsealable) = {
            let mut records = Records::new(&self.key, stored);
            let outcome = operation(&mut records);
            (outcome, records.changes, records.unsealable.get())
        };

        // One of the device's own records, which the operation asked for,
        // did not open. Whatever the operation made of that, nothing it did
        // is kept.
        if unsealable {
            return Err(StoreError::Unsealable {
                what: "ratchet record",
            });
        }
        // The operation failed: nothing has been written, and nothing is.
        let result = outcome.map_err(StoreError::Ratchet)?;

        // Step 3: what the operation stored and removed, all of it or none.
        if changes.is_empty() {
            return Ok(result);
        }
        // A record that is removed is a pre-key that was used up or pruned,
        // or a session that was dropped. It has to be gone from the file
        // when this transaction commits: see `Tx::commit`. This is noted
        // before the first write, so that it holds also if this call is
        // dropped while writing.
        if changes.values().any(Option::is_none) {
            self.removed_a_sealed_value = true;
        }
        // The writes are one step: if one of them fails, those already made
        // are undone, and this transaction is as it was before the
        // operation. If this call is dropped before the step has ended, the
        // transaction is lost.
        let storage_key = &self.key;
        self.conn
            .step(async move |conn| {
                for ((kind, key), change) in changes {
                    match change {
                        Some(value) => {
                            let sealed = storage_key.seal(&slots::ratchet(kind, &key), &value);
                            sqlx::query(
                                "INSERT INTO ratchet_records (kind, key, sealed) \
                                 VALUES ($1, $2, $3) \
                                 ON CONFLICT (kind, key) DO UPDATE SET sealed = excluded.sealed",
                            )
                            .bind(kind.as_str())
                            .bind(key)
                            .bind(sealed)
                            .execute(&mut *conn)
                            .await?;
                        }
                        None => {
                            sqlx::query("DELETE FROM ratchet_records WHERE kind = $1 AND key = $2")
                                .bind(kind.as_str())
                                .bind(key)
                                .execute(&mut *conn)
                                .await?;
                        }
                    }
                }
                Ok(())
            })
            .await?;
        Ok(result)
    }
}

/// The ratchet records as one operation sees them: what the table holds,
/// with what the operation has stored and removed so far laid over it.
struct Records<'a> {
    key: &'a StorageKey,
    /// The table's records, still sealed.
    stored: BTreeMap<Name, Vec<u8>>,
    /// What the operation did: `Some` for a record it stored, `None` for
    /// one it removed.
    changes: BTreeMap<Name, Option<Zeroizing<Vec<u8>>>>,
    /// Set when a stored record the operation asked for did not open, unless
    /// it was a session: see the module's documentation.
    unsealable: Cell<bool>,
}

impl<'a> Records<'a> {
    fn new(key: &'a StorageKey, stored: BTreeMap<Name, Vec<u8>>) -> Self {
        Self {
            key,
            stored,
            changes: BTreeMap::new(),
            unsealable: Cell::new(false),
        }
    }
}

impl RatchetStore for Records<'_> {
    fn load(&self, kind: RecordKind, key: &str) -> Result<Option<Vec<u8>>, RecordError> {
        let name = (kind, key.to_owned());
        if let Some(change) = self.changes.get(&name) {
            return Ok(change.as_ref().map(|value| value.to_vec()));
        }
        let Some(sealed) = self.stored.get(&name) else {
            return Ok(None);
        };
        match self.key.open(&slots::ratchet(kind, key), sealed) {
            Ok(value) => Ok(Some(value.to_vec())),
            // A session that does not open counts as no session, just as
            // `handoff-session` counts one it cannot read. The device then
            // answers "no session", the sender re-keys it (section 6, "Broken
            // sessions"), and the pre-key message that follows replaces the
            // record. Failing here would leave the session broken for good:
            // libsignal reads the old session before it stores the new one.
            Err(_) if kind == RecordKind::Session => Ok(None),
            // Any other record is the device's own: a key, the note that a
            // last-resort key was used, or the id counter. Nothing replaces
            // those, and without one the answer would be wrong, not merely
            // missing.
            Err(_) => {
                self.unsealable.set(true);
                Err(RecordError("a stored record does not open".to_owned()))
            }
        }
    }

    fn store(&mut self, kind: RecordKind, key: &str, value: &[u8]) -> Result<(), RecordError> {
        self.changes
            .insert((kind, key.to_owned()), Some(Zeroizing::new(value.to_vec())));
        Ok(())
    }

    fn remove(&mut self, kind: RecordKind, key: &str) -> Result<(), RecordError> {
        let name = (kind, key.to_owned());
        if self.stored.contains_key(&name) {
            self.changes.insert(name, None);
        } else {
            self.changes.remove(&name);
        }
        Ok(())
    }

    fn keys(&self, kind: RecordKind) -> Result<Vec<String>, RecordError> {
        let mut keys: Vec<String> = self
            .stored
            .keys()
            .filter(|name| name.0 == kind && !self.changes.contains_key(*name))
            .map(|name| name.1.clone())
            .collect();
        keys.extend(
            self.changes
                .iter()
                .filter(|(name, change)| name.0 == kind && change.is_some())
                .map(|(name, _)| name.1.clone()),
        );
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use handoff_core::crypto::MessageKey;
    use handoff_session::{
        GeneratedPreKeys, PreKeyBundle, RatchetMessage, count_one_time_prekeys, decrypt,
        discard_session, encrypt, generate_prekeys, prune_prekeys_before,
    };
    use sqlx::Row;

    use super::super::testing::*;
    use super::super::{Direction, Phase};
    use super::*;
    use crate::paths::Home;
    use crate::paths::testing::home_in;

    /// 2026-11-23T10:15:00Z in milliseconds.
    const NOW: u64 = 1_795_428_900_000;

    /// A device with its keys and a store of its own.
    struct Device {
        party: Party,
        test: TestStore,
    }

    impl Device {
        async fn new(handle: &str) -> Self {
            Self {
                party: Party::new(handle),
                test: TestStore::new().await,
            }
        }

        fn store(&self) -> &Store {
            &self.test.store
        }

        /// Makes one upload of pre-keys with `one_time` one-time keys of each
        /// kind, as section 6 "Pre-keys" describes.
        async fn publish(&self, one_time: usize) -> GeneratedPreKeys {
            let identity = &self.party.identity;
            self.store()
                .ratchet(|records| generate_prekeys(identity, records, one_time, NOW))
                .await
                .unwrap()
        }

        /// Encrypts a message key for `to`, each call in its own transaction.
        async fn send(
            &self,
            to: &Party,
            bundle: Option<&PreKeyBundle>,
            key: &[u8],
        ) -> Result<RatchetMessage, StoreError> {
            let me = &self.party;
            self.store()
                .ratchet(|records| encrypt_for(me, to, bundle, key, records))
                .await
        }

        /// Decrypts a ratchet message from `from`, in its own transaction.
        async fn receive(
            &self,
            from: &Party,
            message: &RatchetMessage,
        ) -> Result<Zeroizing<Vec<u8>>, StoreError> {
            let me = &self.party;
            self.store()
                .ratchet(|records| decrypt_from(me, from, message, records))
                .await
        }

        async fn restart(self) -> Self {
            Self {
                party: self.party,
                test: self.test.reopen().await,
            }
        }
    }

    fn encrypt_for(
        me: &Party,
        to: &Party,
        bundle: Option<&PreKeyBundle>,
        key: &[u8],
        records: &mut dyn RatchetStore,
    ) -> Result<RatchetMessage, SessionError> {
        encrypt(
            &me.identity,
            me.peer(),
            to.peer(),
            &to.identity.public_key(),
            bundle,
            key,
            records,
            NOW,
        )
    }

    fn decrypt_from(
        me: &Party,
        from: &Party,
        message: &RatchetMessage,
        records: &mut dyn RatchetStore,
    ) -> Result<Zeroizing<Vec<u8>>, SessionError> {
        decrypt(
            &me.identity,
            me.peer(),
            from.peer(),
            &from.identity.public_key(),
            message,
            records,
        )
    }

    /// The bundle the hub would hand out from an upload: its signed pre-key
    /// and the one-time keys at `index`.
    fn bundle(keys: &GeneratedPreKeys, index: usize) -> PreKeyBundle {
        PreKeyBundle {
            signed_prekey: keys.signed_prekey.clone(),
            pq_prekey: keys.pq_prekeys[index].clone(),
            prekey: Some(keys.prekeys[index].clone()),
        }
    }

    /// Every ratchet record as it lies in the table: kind, key, sealed bytes.
    async fn sealed_records(store: &Store) -> Vec<(String, String, Vec<u8>)> {
        let mut tx = store.begin().await.unwrap();
        sqlx::query("SELECT kind, key, sealed FROM ratchet_records ORDER BY kind, key")
            .fetch_all(tx.conn.raw())
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get("kind"), row.get("key"), row.get("sealed")))
            .collect()
    }

    /// Every ratchet record in the clear, read the way an operation reads it.
    async fn plain_records(store: &Store) -> Vec<(RecordKind, String, Vec<u8>)> {
        store
            .ratchet(|records| {
                let mut all = Vec::new();
                for kind in RecordKind::ALL {
                    let mut keys = records.keys(kind)?;
                    keys.sort();
                    for key in keys {
                        let value = records.load(kind, &key)?.expect("a listed record");
                        all.push((kind, key, value));
                    }
                }
                Ok(all)
            })
            .await
            .unwrap()
    }

    fn key_of(byte: u8) -> [u8; 32] {
        [byte; 32]
    }

    #[tokio::test]
    async fn a_message_key_travels_between_two_stores_in_both_directions() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;

        // The first message to a device is a pre-key message.
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        assert_eq!(first.message_type, handoff_session::MESSAGE_TYPE_PREKEY);
        assert_eq!(
            bob.receive(&alice.party, &first).await.unwrap().as_slice(),
            key_of(1)
        );

        // Bob answers through the session Alice started, without a bundle.
        let reply = bob.send(&alice.party, None, &key_of(2)).await.unwrap();
        assert_eq!(reply.message_type, handoff_session::MESSAGE_TYPE_WHISPER);
        assert_eq!(
            alice.receive(&bob.party, &reply).await.unwrap().as_slice(),
            key_of(2)
        );

        for round in 3..9u8 {
            let to_bob = alice.send(&bob.party, None, &key_of(round)).await.unwrap();
            assert_eq!(
                bob.receive(&alice.party, &to_bob).await.unwrap().as_slice(),
                key_of(round)
            );
            let to_alice = bob
                .send(&alice.party, None, &key_of(round ^ 0xff))
                .await
                .unwrap();
            assert_eq!(
                alice
                    .receive(&bob.party, &to_alice)
                    .await
                    .unwrap()
                    .as_slice(),
                key_of(round ^ 0xff)
            );
        }
    }

    #[tokio::test]
    async fn sessions_and_pre_keys_survive_a_restart_of_both_devices() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;

        // Bob restarts between publishing his keys and the first message.
        let bob = bob.restart().await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 1)), &key_of(1))
            .await
            .unwrap();
        // The message is in flight while both restart.
        let (alice, bob) = (alice.restart().await, bob.restart().await);
        assert_eq!(
            bob.receive(&alice.party, &first).await.unwrap().as_slice(),
            key_of(1)
        );

        let (alice, bob) = (alice.restart().await, bob.restart().await);
        let reply = bob.send(&alice.party, None, &key_of(2)).await.unwrap();
        let alice = alice.restart().await;
        assert_eq!(
            alice.receive(&bob.party, &reply).await.unwrap().as_slice(),
            key_of(2)
        );
        let second = alice.send(&bob.party, None, &key_of(3)).await.unwrap();
        assert_eq!(second.message_type, handoff_session::MESSAGE_TYPE_WHISPER);
        let bob = bob.restart().await;
        assert_eq!(
            bob.receive(&alice.party, &second).await.unwrap().as_slice(),
            key_of(3)
        );
    }

    #[tokio::test]
    async fn a_ratchet_message_decrypts_only_once_also_after_a_restart() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();

        let again = bob.receive(&alice.party, &first).await.unwrap_err();
        assert!(
            matches!(again, StoreError::Ratchet(SessionError::Duplicate)),
            "{again:?}"
        );

        let bob = bob.restart().await;
        let again = bob.receive(&alice.party, &first).await.unwrap_err();
        assert!(
            matches!(again, StoreError::Ratchet(SessionError::Duplicate)),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn an_operation_that_fails_leaves_the_store_exactly_as_it_was() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        let second = alice.send(&bob.party, None, &key_of(2)).await.unwrap();
        // Bob also has other things in his store.
        let mut tx = bob.store().begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();

        let rows_before = dump(bob.store()).await;
        let file_before = fs::read(bob.test.home.store_db()).unwrap();

        // The operation decrypts two messages, which moves the session on,
        // uses up pre-keys and stores a session record, and then fails on a
        // third step: the first message again.
        let me = &bob.party;
        let from = &alice.party;
        let error = bob
            .store()
            .ratchet(|records| {
                let one = decrypt_from(me, from, &first, records)?;
                assert_eq!(one.as_slice(), key_of(1));
                let two = decrypt_from(me, from, &second, records)?;
                assert_eq!(two.as_slice(), key_of(2));
                decrypt_from(me, from, &first, records)
            })
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::Ratchet(SessionError::Duplicate)),
            "{error:?}"
        );

        assert_eq!(
            dump(bob.store()).await,
            rows_before,
            "every row of every table"
        );
        assert_eq!(
            fs::read(bob.test.home.store_db()).unwrap(),
            file_before,
            "not one byte of the file changed"
        );
        assert_only_store_db(&bob.test.home);

        // Because nothing was kept, both messages still decrypt.
        assert_eq!(
            bob.receive(&alice.party, &first).await.unwrap().as_slice(),
            key_of(1)
        );
        assert_eq!(
            bob.receive(&alice.party, &second).await.unwrap().as_slice(),
            key_of(2)
        );
    }

    #[tokio::test]
    async fn a_message_that_does_not_decrypt_changes_nothing() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let good = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        let rows_before = dump(bob.store()).await;

        let mut tampered = good.clone();
        let last = tampered.body.len() - 1;
        tampered.body[last] ^= 1;
        assert!(bob.receive(&alice.party, &tampered).await.is_err());

        // A message that claims another sender than the one who made it.
        let mallory = Party::new("mallory");
        let error = bob.receive(&mallory, &good).await.unwrap_err();
        assert!(
            matches!(error, StoreError::Ratchet(SessionError::UntrustedIdentity)),
            "{error:?}"
        );

        assert_eq!(dump(bob.store()).await, rows_before);
        assert_eq!(
            bob.receive(&alice.party, &good).await.unwrap().as_slice(),
            key_of(1)
        );
    }

    #[tokio::test]
    async fn encrypting_without_a_session_reports_it_and_changes_nothing() {
        let alice = Device::new("alice").await;
        let bob = Party::new("bobby");
        let rows_before = dump(alice.store()).await;

        let error = alice.send(&bob, None, &key_of(1)).await.unwrap_err();

        assert!(
            matches!(error, StoreError::Ratchet(SessionError::NoSession)),
            "{error:?}"
        );
        assert_eq!(dump(alice.store()).await, rows_before);
    }

    #[tokio::test]
    async fn a_failed_operation_leaves_its_transaction_usable_and_clean() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        let records_before = sealed_records(bob.store()).await;

        let (me, from) = (&bob.party, &alice.party);
        let mut tx = bob.store().begin().await.unwrap();
        tx.set_meta("before", "kept").await.unwrap();
        let error = tx
            .ratchet(|records| {
                decrypt_from(me, from, &first, records)?;
                decrypt_from(me, from, &first, records)
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Ratchet(_)), "{error:?}");
        tx.set_meta("after", "kept too").await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = bob.store().begin().await.unwrap();
        assert_eq!(tx.meta("before").await.unwrap().as_deref(), Some("kept"));
        assert_eq!(tx.meta("after").await.unwrap().as_deref(), Some("kept too"));
        drop(tx);
        assert_eq!(
            sealed_records(bob.store()).await,
            records_before,
            "the failed operation left no trace in the committed transaction"
        );
    }

    #[tokio::test]
    async fn an_operation_one_of_whose_writes_is_refused_leaves_none_of_them() {
        // The operation itself succeeds, but the database refuses one of the
        // records it stored. The transaction must not keep the others: half
        // of a ratchet step is worse than none.
        let bob = Device::new("bobby").await;
        let mut tx = bob.store().begin().await.unwrap();
        sqlx::query(
            "CREATE TRIGGER refuse_one_record BEFORE INSERT ON ratchet_records \
             WHEN NEW.key = 'refused' \
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )
        .execute(tx.conn.raw())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let rows_before = dump(bob.store()).await;

        let mut tx = bob.store().begin().await.unwrap();
        tx.set_meta("before", "kept").await.unwrap();
        let error = tx
            .ratchet(|records| {
                // Written in this order: "accepted" first, then "refused".
                records.store(RecordKind::PreKey, "accepted", b"the first record")?;
                records.store(RecordKind::PreKey, "refused", b"the second record")?;
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");

        // The transaction goes on as if the operation had never run.
        let seen = tx
            .ratchet(|records| records.keys(RecordKind::PreKey).map_err(Into::into))
            .await
            .unwrap();
        assert!(seen.is_empty(), "{seen:?}");
        tx.set_meta("after", "kept too").await.unwrap();
        tx.commit().await.unwrap();

        let mut expected = rows_before;
        expected.push("meta: 'after','kept too'".to_owned());
        expected.push("meta: 'before','kept'".to_owned());
        expected.sort();
        let mut rows_after = dump(bob.store()).await;
        rows_after.sort();
        assert_eq!(rows_after, expected);

        // On its own, the same failure leaves the store as it was.
        let rows_before = dump(bob.store()).await;
        let error = bob
            .store()
            .ratchet(|records| {
                records.store(RecordKind::PreKey, "accepted", b"the first record")?;
                records.store(RecordKind::PreKey, "refused", b"the second record")?;
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");
        assert_eq!(dump(bob.store()).await, rows_before);
    }

    #[tokio::test]
    async fn a_ratchet_step_after_which_sqlite_rolled_back_ends_its_transaction() {
        // The record needs pages the file may not get. That is not a write
        // SQLite merely refuses: after this error it has rolled the whole
        // transaction back by itself, the part before the step included.
        let bob = Device::new("bobby").await;
        bob.publish(1).await;
        let rows_before = dump(bob.store()).await;

        let mut tx = bob.store().begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();
        forbid_growth(&mut tx).await;
        let error = tx
            .ratchet(|records| {
                records.store(RecordKind::Session, "alice/dev_1", &[7; 1 << 20])?;
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");
        allow_growth(&mut tx).await;

        // Nothing may run now: it would be kept at once and on its own, and
        // a commit would report success for a transaction that is gone.
        let after = tx.set_meta("after", "written").await;
        assert!(
            matches!(after, Err(StoreError::TransactionLost)),
            "{after:?}"
        );
        let again = tx
            .ratchet(|records| records.keys(RecordKind::PreKey).map_err(Into::into))
            .await;
        assert!(
            matches!(again, Err(StoreError::TransactionLost)),
            "{again:?}"
        );
        let committed = tx.commit().await;
        assert!(
            matches!(committed, Err(StoreError::TransactionLost)),
            "{committed:?}"
        );
        assert_eq!(dump(bob.store()).await, rows_before);

        // On its own, the same failure leaves the store as it was and usable.
        let mut tx = bob.store().begin().await.unwrap();
        forbid_growth(&mut tx).await;
        tx.commit().await.unwrap();
        let error = bob
            .store()
            .ratchet(|records| {
                records.store(RecordKind::Session, "alice/dev_1", &[7; 1 << 20])?;
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");
        assert_eq!(dump(bob.store()).await, rows_before);
        let mut tx = bob.store().begin().await.unwrap();
        allow_growth(&mut tx).await;
        tx.commit().await.unwrap();
        bob.publish(1).await;
    }

    #[tokio::test]
    async fn a_ratchet_step_that_is_abandoned_half_way_ends_its_transaction() {
        use std::future::Future;
        use std::pin::pin;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Context, Waker};

        // A caller may give up on a call, as a timeout around it does: the
        // call's future is dropped where it stands. Whether its writes were
        // made is then unknown, and a ratchet message decrypts only once. So
        // nothing more may be done with the transaction, and above all it
        // must not be committed.
        //
        // Whether a step can be caught half way is a matter of timing: on a
        // fast machine the database may have answered before the step is
        // looked at again, and the step is then simply finished. Such a
        // round proves nothing and is not counted. The test needs steps that
        // really were abandoned half way, and fails if it never gets one.
        let mut abandoned = 0;
        for round in 0..400 {
            if abandoned == 20 {
                break;
            }
            let bob = Device::new("bobby").await;
            bob.publish(1).await;
            let rows_before = dump(bob.store()).await;

            let mut tx = bob.store().begin().await.unwrap();
            tx.set_meta("before", "written").await.unwrap();
            let ran = AtomicBool::new(false);
            let mut finished = false;
            {
                let mut step = pin!(tx.ratchet(|records| {
                    records.store(RecordKind::Session, "alice/dev_1", b"a session")?;
                    ran.store(true, Ordering::Release);
                    Ok(())
                }));
                // Driven by hand until the operation has run and its writes
                // have just been asked for, and dropped there.
                let mut context = Context::from_waker(Waker::noop());
                while !ran.load(Ordering::Acquire) && !finished {
                    finished = step.as_mut().poll(&mut context).is_ready();
                    std::thread::yield_now();
                }
            }
            if finished {
                // The step ran to its end before it could be abandoned.
                continue;
            }
            abandoned += 1;

            let after = tx.set_meta("after", "written").await;
            let committed = tx.commit().await;
            let rows_after = dump(bob.store()).await;
            assert_eq!(
                rows_after, rows_before,
                "round {round}: {after:?}, {committed:?}"
            );
            assert!(
                matches!(after, Err(StoreError::TransactionLost)),
                "round {round}: {after:?}"
            );
            assert!(
                matches!(committed, Err(StoreError::TransactionLost)),
                "round {round}: {committed:?}"
            );
        }
        assert!(
            abandoned > 0,
            "no step could be abandoned half way in 400 rounds, so nothing was tested"
        );
    }

    #[tokio::test]
    async fn a_ratchet_step_is_kept_only_when_its_transaction_commits() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        let rows_before = dump(bob.store()).await;
        let (me, from) = (&bob.party, &alice.party);

        // Decrypted, but the daemon stops before the commit.
        {
            let mut tx = bob.store().begin().await.unwrap();
            let key = tx
                .ratchet(|records| decrypt_from(me, from, &first, records))
                .await
                .unwrap();
            assert_eq!(key.as_slice(), key_of(1));
        }
        assert_eq!(dump(bob.store()).await, rows_before);

        // So the message decrypts again, and this time the key is kept in
        // the same transaction as the step that produced it.
        let stored = message(from, me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = bob.store().begin().await.unwrap();
        let key = tx
            .ratchet(|records| decrypt_from(me, from, &first, records))
            .await
            .unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &MessageKey::from_slice(&key).unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let bob = bob.restart().await;
        let mut tx = bob.store().begin().await.unwrap();
        assert_eq!(
            tx.message_key(&stored.id)
                .await
                .unwrap()
                .unwrap()
                .as_bytes(),
            &key_of(1)
        );
        drop(tx);
        let again = bob.receive(&alice.party, &first).await.unwrap_err();
        assert!(
            matches!(again, StoreError::Ratchet(SessionError::Duplicate)),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn several_operations_in_one_transaction_see_each_other() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let (me, to) = (&alice.party, &bob.party);
        let first_bundle = bundle(&bob_keys, 0);

        let mut tx = alice.store().begin().await.unwrap();
        let first = tx
            .ratchet(|records| encrypt_for(me, to, Some(&first_bundle), &key_of(1), records))
            .await
            .unwrap();
        // The second operation finds the session the first one started.
        let second = tx
            .ratchet(|records| encrypt_for(me, to, None, &key_of(2), records))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(
            bob.receive(&alice.party, &first).await.unwrap().as_slice(),
            key_of(1)
        );
        assert_eq!(
            bob.receive(&alice.party, &second).await.unwrap().as_slice(),
            key_of(2)
        );
    }

    #[tokio::test]
    async fn the_new_state_is_in_the_file_before_the_result_is_returned() {
        // Section 6, "One writer": the transaction commits before the result
        // is used. A copy of the file taken the moment the key is returned
        // already holds the session after the message.
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();

        let key = bob.receive(&alice.party, &first).await.unwrap();
        let copy = CopiedStore::of(&bob.test.home).await;
        assert_eq!(key.as_slice(), key_of(1));

        let (me, from) = (&bob.party, &alice.party);
        let again = copy
            .store
            .ratchet(|records| decrypt_from(me, from, &first, records))
            .await
            .unwrap_err();
        assert!(
            matches!(again, StoreError::Ratchet(SessionError::Duplicate)),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn an_operation_that_only_reads_writes_nothing() {
        let bob = Device::new("bobby").await;
        bob.publish(3).await;
        let file_before = fs::read(bob.test.home.store_db()).unwrap();

        let counts = bob
            .store()
            .ratchet(|records| count_one_time_prekeys(records))
            .await
            .unwrap();

        assert_eq!((counts.one_time, counts.pq_one_time), (3, 3));
        assert_eq!(fs::read(bob.test.home.store_db()).unwrap(), file_before);
    }

    #[tokio::test]
    async fn pre_keys_are_counted_used_up_and_pruned_through_the_store() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let first_upload = bob.publish(3).await;
        let second_upload = bob.publish(2).await;
        let count = |device: &Device| {
            let store = device.store().clone();
            async move {
                let counts = store
                    .ratchet(|records| count_one_time_prekeys(records))
                    .await
                    .unwrap();
                (counts.one_time, counts.pq_one_time)
            }
        };
        assert_eq!(count(&bob).await, (5, 5));
        assert!(
            second_upload.signed_prekey.id > first_upload.pq_prekeys[2].id,
            "an id is never used twice, also across uploads"
        );

        // A first message uses up one one-time key of each kind.
        let first = alice
            .send(&bob.party, Some(&bundle(&first_upload, 1)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();
        assert_eq!(count(&bob).await, (4, 4));

        // The keys of the upload before the current one are dropped.
        let first_kept = second_upload.signed_prekey.id;
        bob.store()
            .ratchet(|records| prune_prekeys_before(first_kept, records))
            .await
            .unwrap();
        let bob = bob.restart().await;
        assert_eq!(count(&bob).await, (2, 2));

        // The session that was started before the pruning still works.
        let reply = bob.send(&alice.party, None, &key_of(2)).await.unwrap();
        assert_eq!(
            alice.receive(&bob.party, &reply).await.unwrap().as_slice(),
            key_of(2)
        );
    }

    #[tokio::test]
    async fn a_discarded_session_needs_a_fresh_bundle_and_then_works_again() {
        // Section 6, "Broken sessions".
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();

        let bob_peer = bob.party.peer();
        alice
            .store()
            .ratchet(|records| discard_session(bob_peer, records))
            .await
            .unwrap();
        let error = alice.send(&bob.party, None, &key_of(2)).await.unwrap_err();
        assert!(
            matches!(error, StoreError::Ratchet(SessionError::NoSession)),
            "{error:?}"
        );

        let fresh = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 1)), &key_of(2))
            .await
            .unwrap();
        assert_eq!(
            bob.receive(&alice.party, &fresh).await.unwrap().as_slice(),
            key_of(2)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_operations_never_interleave() {
        // Each operation takes the next pre-key ids from one counter in the
        // store. If two of them ran at the same time, both would read the
        // same counter and hand out the same ids.
        const TASKS: usize = 8;
        const ROUNDS: usize = 6;
        let bob = Device::new("bobby").await;
        let identity = Arc::new(DeviceIdentityForTasks(
            handoff_session::DeviceIdentity::from_bytes(&bob.party.identity.to_bytes()).unwrap(),
        ));
        let inside = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let mut tasks = Vec::new();
        for _ in 0..TASKS {
            let (store, identity, inside) = (
                bob.store().clone(),
                Arc::clone(&identity),
                Arc::clone(&inside),
            );
            tasks.push(tokio::spawn(async move {
                let mut ids = Vec::new();
                for _ in 0..ROUNDS {
                    let keys = store
                        .ratchet(|records| {
                            use std::sync::atomic::Ordering;
                            assert!(
                                !inside.swap(true, Ordering::AcqRel),
                                "two operations ran at the same time"
                            );
                            let keys = generate_prekeys(&identity.0, records, 1, NOW);
                            // Stay inside long enough for another task to
                            // get in, if it could.
                            std::thread::sleep(std::time::Duration::from_millis(2));
                            inside.store(false, Ordering::Release);
                            keys
                        })
                        .await
                        .unwrap();
                    ids.extend([
                        keys.signed_prekey.id,
                        keys.pq_last_resort.id,
                        keys.prekeys[0].id,
                        keys.pq_prekeys[0].id,
                    ]);
                }
                ids
            }));
        }
        let mut ids = Vec::new();
        for task in tasks {
            ids.extend(task.await.unwrap());
        }

        ids.sort_unstable();
        let expected: Vec<u32> = (1..=(TASKS * ROUNDS * 4) as u32).collect();
        assert_eq!(ids, expected, "every id was handed out exactly once");
        let counts = bob
            .store()
            .ratchet(|records| count_one_time_prekeys(records))
            .await
            .unwrap();
        assert_eq!(counts.one_time, TASKS * ROUNDS);
    }

    /// An identity that tasks on other threads may share.
    struct DeviceIdentityForTasks(handoff_session::DeviceIdentity);

    #[tokio::test]
    async fn every_record_is_sealed_for_the_slot_of_its_kind_and_key() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();

        let mut plain = plain_records(bob.store()).await;
        // In the order of the table: by the kind's name, then by key.
        plain.sort_by(|a, b| (a.0.as_str(), &a.1).cmp(&(b.0.as_str(), &b.1)));
        let sealed = sealed_records(bob.store()).await;
        assert_eq!(plain.len(), sealed.len());
        assert!(plain.len() >= 6, "pre-keys, a session and the counter");
        let tx = bob.store().begin().await.unwrap();
        for ((kind, key, value), (sealed_kind, sealed_key, sealed_value)) in
            plain.iter().zip(&sealed)
        {
            assert_eq!((kind.as_str(), key), (sealed_kind.as_str(), sealed_key));
            assert_eq!(
                tx.key
                    .open(&format!("ratchet/{}/{key}", kind.as_str()), sealed_value)
                    .unwrap()
                    .as_slice(),
                value
            );
        }
        // The session with Alice is kept under her account and device.
        let session = format!("{}/{}", alice.party.handle, alice.party.device_id);
        assert!(
            sealed
                .iter()
                .any(|(kind, key, _)| kind == "session" && *key == session)
        );
    }

    #[tokio::test]
    async fn no_ratchet_record_is_in_store_db_in_the_clear() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();
        let reply = bob.send(&alice.party, None, &key_of(2)).await.unwrap();
        alice.receive(&bob.party, &reply).await.unwrap();
        let mut tx = bob.store().begin().await.unwrap();
        tx.set_meta("marker", "a value that is stored in the clear")
            .await
            .unwrap();
        tx.commit().await.unwrap();

        for device in [&alice, &bob] {
            let plain = plain_records(device.store()).await;
            let file = store_files(&device.test.home);
            let mut checked = 0;
            for (kind, key, value) in &plain {
                // The counter and the empty replay notes hold no key
                // material. Everything else is a private key or a session.
                if value.len() < 32 {
                    continue;
                }
                assert!(
                    !contains(&file, value),
                    "{kind:?} {key} is in the file in the clear"
                );
                // Nor a part of it: the first and the last 32 bytes.
                assert!(!contains(&file, &value[..32]), "{kind:?} {key}");
                assert!(
                    !contains(&file, &value[value.len() - 32..]),
                    "{kind:?} {key}"
                );
                checked += 1;
            }
            assert!(checked >= 1, "at least the session was checked");
        }
        assert!(
            contains(
                &store_files(&bob.test.home),
                b"a value that is stored in the clear"
            ),
            "the scan reads the file the store wrote"
        );
    }

    /// Overwrites the sealed bytes of one record in the table.
    async fn set_sealed(store: &Store, kind: &str, key: &str, sealed: &[u8]) {
        let mut tx = store.begin().await.unwrap();
        let changed =
            sqlx::query("UPDATE ratchet_records SET sealed = $1 WHERE kind = $2 AND key = $3")
                .bind(sealed)
                .bind(kind)
                .bind(key)
                .execute(tx.conn.raw())
                .await
                .unwrap()
                .rows_affected();
        assert_eq!(changed, 1);
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn a_record_moved_to_another_key_or_another_kind_does_not_open() {
        let bob = Device::new("bobby").await;
        bob.publish(2).await;
        let sealed = sealed_records(bob.store()).await;
        let of_kind = |kind: &str| -> Vec<&(String, String, Vec<u8>)> {
            sealed.iter().filter(|record| record.0 == kind).collect()
        };
        let prekeys = of_kind("prekey");
        let signed = of_kind("signed_prekey");
        assert_eq!((prekeys.len(), signed.len()), (2, 1));

        // One one-time pre-key is put in the place of the other.
        set_sealed(bob.store(), "prekey", &prekeys[0].1, &prekeys[1].2).await;
        let key = prekeys[0].1.clone();
        let error = bob
            .store()
            .ratchet(|records| Ok(records.load(RecordKind::PreKey, &key)?))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");

        // A signed pre-key is put in the place of a one-time pre-key.
        set_sealed(bob.store(), "prekey", &prekeys[1].1, &signed[0].2).await;
        let key = prekeys[1].1.clone();
        let error = bob
            .store()
            .ratchet(|records| Ok(records.load(RecordKind::PreKey, &key)?))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");

        // Two records of different kinds under the very same key text: the
        // one does not open in the place of the other, in either direction.
        // (The ids handoff-session gives out never coincide across kinds,
        // so the pair is made by hand.)
        bob.store()
            .ratchet(|records| {
                records.store(RecordKind::PreKey, "4242", b"a one-time pre-key record")?;
                records.store(
                    RecordKind::KyberPreKey,
                    "4242",
                    b"a post-quantum pre-key record",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let sealed = sealed_records(bob.store()).await;
        let pair: Vec<&(String, String, Vec<u8>)> =
            sealed.iter().filter(|record| record.1 == "4242").collect();
        assert_eq!(pair.len(), 2);
        assert_eq!(
            (pair[0].0.as_str(), pair[1].0.as_str()),
            ("kyber_prekey", "prekey")
        );
        set_sealed(bob.store(), "kyber_prekey", "4242", &pair[1].2).await;
        set_sealed(bob.store(), "prekey", "4242", &pair[0].2).await;
        for kind in [RecordKind::PreKey, RecordKind::KyberPreKey] {
            let error = bob
                .store()
                .ratchet(|records| Ok(records.load(kind, "4242")?))
                .await
                .unwrap_err();
            assert!(
                matches!(error, StoreError::Unsealable { .. }),
                "{kind:?}: {error:?}"
            );
        }

        // The records that were not touched still open.
        let key = signed[0].1.clone();
        assert!(
            bob.store()
                .ratchet(|records| Ok(records.load(RecordKind::SignedPreKey, &key)?))
                .await
                .unwrap()
                .is_some()
        );
    }

    /// Flips one bit of a stored record, as a failing disk might.
    async fn damage(store: &Store, kind: &str, key: &str) {
        let mut sealed = sealed_records(store)
            .await
            .into_iter()
            .find(|record| record.0 == kind && record.1 == key)
            .unwrap()
            .2;
        sealed[40] ^= 1;
        set_sealed(store, kind, key, &sealed).await;
    }

    #[tokio::test]
    async fn a_session_that_does_not_open_on_the_sender_is_no_session_and_is_started_again() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let carol = Device::new("carol").await;
        let bob_keys = bob.publish(2).await;
        let carol_keys = carol.publish(1).await;
        alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        alice
            .send(&carol.party, Some(&bundle(&carol_keys, 0)), &key_of(2))
            .await
            .unwrap();

        // The session with Bob is damaged in the file.
        let session = format!("{}/{}", bob.party.handle, bob.party.device_id);
        damage(alice.store(), "session", &session).await;
        let rows_before = dump(alice.store()).await;

        // Alice is told that she has no session with Bob, which is what
        // makes a sender claim a bundle. Nothing is changed by the attempt.
        let error = alice.send(&bob.party, None, &key_of(3)).await.unwrap_err();
        assert!(
            matches!(error, StoreError::Ratchet(SessionError::NoSession)),
            "{error:?}"
        );
        assert_eq!(dump(alice.store()).await, rows_before);

        // The session with Carol is not affected.
        let to_carol = alice.send(&carol.party, None, &key_of(4)).await.unwrap();
        // Carol never received the first message, so this one is the
        // second of a session she has not seen yet. It is a pre-key message
        // too, and decrypts.
        assert_eq!(
            carol
                .receive(&alice.party, &to_carol)
                .await
                .unwrap()
                .as_slice(),
            key_of(4)
        );

        // With a fresh bundle the session is started again, over the record
        // that did not open.
        let fresh = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 1)), &key_of(5))
            .await
            .unwrap();
        assert_eq!(
            bob.receive(&alice.party, &fresh).await.unwrap().as_slice(),
            key_of(5)
        );
        let alice = alice.restart().await;
        let next = alice.send(&bob.party, None, &key_of(6)).await.unwrap();
        assert_eq!(
            bob.receive(&alice.party, &next).await.unwrap().as_slice(),
            key_of(6)
        );
    }

    #[tokio::test]
    async fn a_key_of_the_device_that_does_not_open_fails_what_reads_it_and_nothing_else() {
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        // The first of Bob's one-time pre-keys is damaged in the file.
        let prekey = bob_keys.prekeys[0].id.to_string();
        damage(bob.store(), "prekey", &prekey).await;
        let rows_before = dump(bob.store()).await;

        // A session that Alice starts from that key cannot be taken up, and
        // the error is not one of the session: the store is at fault. It
        // says nothing of the record's bytes, and nothing is changed.
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        let error = bob.receive(&alice.party, &first).await.unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::Unsealable {
                    what: "ratchet record"
                }
            ),
            "{error:?}"
        );
        assert_eq!(dump(bob.store()).await, rows_before);

        // What does not read the record goes on: counting, and a session
        // started from Bob's other keys, as after a re-key (section 6,
        // "Broken sessions").
        let counts = bob
            .store()
            .ratchet(|records| count_one_time_prekeys(records))
            .await
            .unwrap();
        assert_eq!((counts.one_time, counts.pq_one_time), (2, 2));
        let bob_peer = bob.party.peer();
        alice
            .store()
            .ratchet(|records| discard_session(bob_peer, records))
            .await
            .unwrap();
        let again = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 1)), &key_of(1))
            .await
            .unwrap();
        assert_eq!(
            bob.receive(&alice.party, &again).await.unwrap().as_slice(),
            key_of(1)
        );

        // And the damaged key goes with the upload it belongs to, unopened.
        let later = bob.publish(1).await;
        let first_kept = later.signed_prekey.id;
        bob.store()
            .ratchet(|records| prune_prekeys_before(first_kept, records))
            .await
            .unwrap();
        let left: Vec<String> = sealed_records(bob.store())
            .await
            .into_iter()
            .filter(|record| record.0 == "prekey")
            .map(|record| record.1)
            .collect();
        assert_eq!(left, [later.prekeys[0].id.to_string()]);
    }

    #[tokio::test]
    async fn a_session_that_does_not_open_on_the_receiver_is_mended_when_the_sender_re_keys() {
        // Section 6, "Broken sessions": a device that cannot decrypt reports
        // it, and the sender discards its session and sends the key again
        // with a fresh bundle. Nothing in that asks the receiver to do
        // anything about its own record, so the fresh pre-key message has to
        // get past a record that does not open, and libsignal reads the old
        // session before it stores the new one.
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), &key_of(1))
            .await
            .unwrap();
        bob.receive(&alice.party, &first).await.unwrap();
        // Bob answers, so that what Alice sends next brings nothing to start
        // a session from and needs the one Bob has.
        let answer = bob.send(&alice.party, None, &key_of(2)).await.unwrap();
        alice.receive(&bob.party, &answer).await.unwrap();

        // Bob's record of the session is damaged in the file.
        let session = format!("{}/{}", alice.party.handle, alice.party.device_id);
        damage(bob.store(), "session", &session).await;
        let rows_before = dump(bob.store()).await;

        // Bob cannot decrypt, and answers as a device without a session.
        let second = alice.send(&bob.party, None, &key_of(3)).await.unwrap();
        assert_eq!(
            second.message_type, 2,
            "a message of an established session"
        );
        let error = bob.receive(&alice.party, &second).await.unwrap_err();
        assert!(
            matches!(error, StoreError::Ratchet(SessionError::NoSession)),
            "{error:?}"
        );
        assert_eq!(dump(bob.store()).await, rows_before);

        // Alice re-keys, and the key arrives.
        let bob_peer = bob.party.peer();
        alice
            .store()
            .ratchet(|records| discard_session(bob_peer, records))
            .await
            .unwrap();
        let again = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 1)), &key_of(3))
            .await
            .unwrap();
        assert_eq!(again.message_type, 3, "a pre-key message");
        assert_eq!(
            bob.receive(&alice.party, &again).await.unwrap().as_slice(),
            key_of(3)
        );

        // The session is whole again, in both directions and after a restart.
        let bob = bob.restart().await;
        let reply = bob.send(&alice.party, None, &key_of(4)).await.unwrap();
        assert_eq!(
            alice.receive(&bob.party, &reply).await.unwrap().as_slice(),
            key_of(4)
        );
        let next = alice.send(&bob.party, None, &key_of(5)).await.unwrap();
        assert_eq!(next.message_type, 2);
        assert_eq!(
            bob.receive(&alice.party, &next).await.unwrap().as_slice(),
            key_of(5)
        );
    }

    #[tokio::test]
    async fn an_operation_that_ignores_a_record_it_could_not_open_is_not_committed() {
        let bob = Device::new("bobby").await;
        bob.publish(1).await;
        let sealed = sealed_records(bob.store()).await;
        let prekey = sealed.iter().find(|record| record.0 == "prekey").unwrap();
        let mut damaged = prekey.2.clone();
        damaged[0] ^= 1;
        set_sealed(bob.store(), "prekey", &prekey.1, &damaged).await;
        let rows_before = dump(bob.store()).await;

        let key = prekey.1.clone();
        let error = bob
            .store()
            .ratchet(|records| {
                // The operation swallows the failure and writes on.
                let _ = records.load(RecordKind::PreKey, &key);
                records.store(RecordKind::Counter, "next_prekey_id", b"1")?;
                Ok(())
            })
            .await
            .unwrap_err();

        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");
        assert_eq!(dump(bob.store()).await, rows_before);
    }

    #[tokio::test]
    async fn a_record_of_a_kind_this_version_does_not_know_is_reported() {
        let bob = Device::new("bobby").await;
        let mut tx = bob.store().begin().await.unwrap();
        sqlx::query("INSERT INTO ratchet_records (kind, key, sealed) VALUES ('from_the_future', '1', x'00')")
            .execute(tx.conn.raw())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let error = bob
            .store()
            .ratchet(|records| count_one_time_prekeys(records))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn a_record_whose_name_is_not_utf_8_is_reported_and_does_not_keep_a_key_from_going() {
        // SQLite stores text as it is given, valid or not.
        let bob = Device::new("bobby").await;
        bob.publish(1).await;
        let elena = Party::new("elena");
        let stored = message(
            &elena,
            &bob.party,
            Direction::Incoming,
            1,
            "2026-11-23T10:15:00Z",
        );
        let mut tx = bob.store().begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &MessageKey::from_slice(&key_of(1)).unwrap())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ratchet_records (kind, key, sealed) \
             VALUES ('prekey', CAST(x'ff01' AS TEXT), x'0a0b0c')",
        )
        .execute(tx.conn.raw())
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // A ratchet operation reads every record's name, and says so.
        let error = bob
            .store()
            .ratchet(|records| count_one_time_prekeys(records))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::Corrupt {
                    what: "ratchet record"
                }
            ),
            "{error:?}"
        );

        // Deleting a message key writes the table of records anew. That
        // judges no record: the key goes, and the odd record is put back as
        // it was.
        let mut tx = bob.store().begin().await.unwrap();
        assert!(tx.delete_message_key(&stored.id).await.unwrap());
        tx.commit().await.unwrap();
        let mut tx = bob.store().begin().await.unwrap();
        assert!(tx.message_key(&stored.id).await.unwrap().is_none());
        let odd: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT sealed FROM ratchet_records \
             WHERE kind = 'prekey' AND CAST(key AS BLOB) = x'ff01' AND typeof(key) = 'text'",
        )
        .fetch_all(tx.conn.raw())
        .await
        .unwrap();
        assert_eq!(odd, [vec![0x0a, 0x0b, 0x0c]]);
    }

    /// A copy of a store's folder, opened as a store of its own: what
    /// someone has who copied `~/.handoff` at one moment.
    struct CopiedStore {
        _dir: tempfile::TempDir,
        home: Home,
        store: Store,
    }

    impl CopiedStore {
        async fn of(original: &Home) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            home.ensure().unwrap();
            for name in crate::paths::testing::names_in(original.root()) {
                let from = original.root().join(&name);
                if from.is_file() {
                    crate::paths::write_private(&home.root().join(&name), &fs::read(from).unwrap())
                        .unwrap();
                }
            }
            let store = open(&home).await;
            Self {
                _dir: dir,
                home,
                store,
            }
        }
    }

    /// The parts of a sealed value that a scan of the file looks for: 48
    /// bytes from the start, and 32 bytes every 512 bytes after that. A part
    /// that lies across two pages of the file is not found by a scan, so a
    /// long value is looked for by all of its parts.
    fn parts(sealed: &[u8]) -> Vec<&[u8]> {
        let mut parts = vec![&sealed[..48.min(sealed.len())]];
        let mut at = 512;
        while at + 32 <= sealed.len() {
            parts.push(&sealed[at..at + 32]);
            at += 512;
        }
        parts
    }

    fn holds_a_part_of(file: &[u8], sealed: &[u8]) -> bool {
        parts(sealed).iter().any(|part| contains(file, part))
    }

    #[tokio::test]
    async fn a_copy_of_the_store_taken_after_a_message_closed_cannot_yield_its_key() {
        // The core of acceptance test 21 (section 12): "A copy of a device's
        // store taken after a message closes cannot decrypt that message's
        // ciphertext saved from the hub." The session here starts from
        // one-time pre-keys, as it does while the hub has any. The test
        // after this one is about a session that starts without them.
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(2).await;
        let (me, from) = (&bob.party, &alice.party);

        // Message 1 travels from Alice to Bob. Whoever copies the store later
        // has its ratchet message `first` too: the hub saw it.
        let key_1 = MessageKey::generate();
        let first = alice
            .send(&bob.party, Some(&bundle(&bob_keys, 0)), key_1.as_bytes())
            .await
            .unwrap();
        let message_1 = message(from, me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = bob.store().begin().await.unwrap();
        let opened = tx
            .ratchet(|records| decrypt_from(me, from, &first, records))
            .await
            .unwrap();
        tx.insert_message(&message_1).await.unwrap();
        tx.put_message_key(&message_1.id, &MessageKey::from_slice(&opened).unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(opened);

        // While the message is open, a copy of the store does hold its key.
        let session_name = format!("{}/{}", from.handle, from.device_id);
        let sealed_now = |records: Vec<(String, String, Vec<u8>)>| {
            records
                .into_iter()
                .find(|(kind, key, _)| kind == "session" && *key == session_name)
                .unwrap()
                .2
        };
        let session_while_open = sealed_now(sealed_records(bob.store()).await);
        let mut tx = bob.store().begin().await.unwrap();
        let sealed_key_1: Vec<u8> =
            sqlx::query_scalar("SELECT sealed FROM message_keys WHERE message_id = $1")
                .bind(message_1.id.as_str())
                .fetch_one(tx.conn.raw())
                .await
                .unwrap();
        drop(tx);
        let early_copy = CopiedStore::of(&bob.test.home).await;
        let mut tx = early_copy.store.begin().await.unwrap();
        assert_eq!(
            tx.message_key(&message_1.id)
                .await
                .unwrap()
                .unwrap()
                .as_bytes(),
            key_1.as_bytes()
        );
        drop(tx);
        let early_file = store_files(&early_copy.home);
        assert!(contains(&early_file, &sealed_key_1));
        assert!(holds_a_part_of(&early_file, &session_while_open));

        // Bob answers and a second message arrives, so the ratchet moves on.
        let reply = bob.send(from, None, &key_of(9)).await.unwrap();
        alice.receive(me, &reply).await.unwrap();
        let key_2 = MessageKey::generate();
        let second = alice.send(me, None, key_2.as_bytes()).await.unwrap();
        let message_2 = message(from, me, Direction::Incoming, 2, "2026-11-23T10:20:00Z");
        let mut tx = bob.store().begin().await.unwrap();
        let opened = tx
            .ratchet(|records| decrypt_from(me, from, &second, records))
            .await
            .unwrap();
        tx.insert_message(&message_2).await.unwrap();
        tx.put_message_key(&message_2.id, &MessageKey::from_slice(&opened).unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // Message 1 closes: its key is deleted, its row stays.
        let mut tx = bob.store().begin().await.unwrap();
        assert!(
            tx.set_message_phase(&message_1.id, Phase::Closed)
                .await
                .unwrap()
        );
        assert!(tx.delete_message_key(&message_1.id).await.unwrap());
        tx.commit().await.unwrap();

        // Now the store is copied, with its storage key.
        assert_only_store_db(&bob.test.home);
        let copy = CopiedStore::of(&bob.test.home).await;

        // The copy knows the message, and has no key for it.
        let mut tx = copy.store.begin().await.unwrap();
        assert!(tx.message(&message_1.id).await.unwrap().is_some());
        assert!(tx.message_key(&message_1.id).await.unwrap().is_none());
        // The message that is still open keeps its key.
        assert_eq!(
            tx.message_key(&message_2.id)
                .await
                .unwrap()
                .unwrap()
                .as_bytes(),
            key_2.as_bytes()
        );
        drop(tx);

        // The ratchet message saved from the hub does not decrypt again with
        // the copy's ratchet state, so the key cannot be had that way either.
        let again = copy
            .store
            .ratchet(|records| decrypt_from(me, from, &first, records))
            .await;
        match again {
            Ok(key) => panic!("the copy yielded a key of {} bytes", key.len()),
            Err(StoreError::Ratchet(_)) => {}
            Err(other) => panic!("{other:?}"),
        }
        // Nor after the session is thrown away, to start it once more from
        // the same message: the one-time pre-keys it was started from were
        // deleted when they were used.
        let alice_peer = from.peer();
        let from_the_start = copy
            .store
            .ratchet(|records| {
                discard_session(alice_peer, records)?;
                decrypt_from(me, from, &first, records)
            })
            .await;
        match from_the_start {
            Ok(key) => panic!("the copy yielded a key of {} bytes", key.len()),
            Err(StoreError::Ratchet(_)) => {}
            Err(other) => panic!("{other:?}"),
        }

        // And the bytes of the copy hold neither the key, sealed or not, nor
        // the ratchet state from which it could be derived once more.
        let file = store_files(&copy.home);
        assert!(!contains(&file, key_1.as_bytes()));
        assert!(!contains(&file, &sealed_key_1));
        assert!(!contains(&file, &sealed_key_1[..24]));
        assert!(!contains(&file, &sealed_key_1[24..56]));
        assert!(
            !holds_a_part_of(&file, &session_while_open),
            "the session as it was while the message was open is still in the file"
        );
    }

    #[tokio::test]
    async fn a_session_started_from_the_last_resort_keys_stays_open_to_a_copy_until_they_are_pruned()
     {
        // The limit of acceptance test 21, which is the protocol's and not
        // the store's. When the hub has no one-time pre-key left, a session
        // starts from keys the device keeps: its identity key, its signed
        // pre-key and its last-resort key (section 6, "Pre-keys"). Whoever
        // has a copy of the store, and the first ratchet message from the
        // hub, can then start that session once more and read the key. That
        // ends when the device has pruned the upload those keys belong to.
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let (me, from) = (&bob.party, &alice.party);
        // An upload whose one-time keys are all used up, as the hub hands
        // it out then.
        let bob_keys = bob.publish(0).await;
        let last_resort_only = PreKeyBundle {
            signed_prekey: bob_keys.signed_prekey.clone(),
            pq_prekey: bob_keys.pq_last_resort.clone(),
            prekey: None,
        };

        let key_1 = MessageKey::generate();
        let first = alice
            .send(me, Some(&last_resort_only), key_1.as_bytes())
            .await
            .unwrap();
        let message_1 = message(from, me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = bob.store().begin().await.unwrap();
        let opened = tx
            .ratchet(|records| decrypt_from(me, from, &first, records))
            .await
            .unwrap();
        tx.insert_message(&message_1).await.unwrap();
        tx.put_message_key(&message_1.id, &MessageKey::from_slice(&opened).unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(opened);
        // The message closes, and its key is deleted.
        let mut tx = bob.store().begin().await.unwrap();
        assert!(tx.delete_message_key(&message_1.id).await.unwrap());
        tx.commit().await.unwrap();

        /// What someone with a copy can try: throw away the session and the
        /// note that the last-resort key was used, and start again from the
        /// first message.
        async fn start_again(
            copy: &CopiedStore,
            me: &Party,
            from: &Party,
            first: &RatchetMessage,
        ) -> Result<Zeroizing<Vec<u8>>, StoreError> {
            let sender = from.peer();
            copy.store
                .ratchet(|records| {
                    discard_session(sender, records)?;
                    for note in records.keys(RecordKind::UsedLastResort)? {
                        records.remove(RecordKind::UsedLastResort, &note)?;
                    }
                    decrypt_from(me, from, first, records)
                })
                .await
        }

        let copy = CopiedStore::of(&bob.test.home).await;
        let mut tx = copy.store.begin().await.unwrap();
        assert!(tx.message_key(&message_1.id).await.unwrap().is_none());
        drop(tx);
        let recovered = start_again(&copy, me, from, &first).await.unwrap();
        assert_eq!(
            recovered.as_slice(),
            key_1.as_bytes(),
            "the limit: the keys that started the session are still there"
        );

        // Bob uploads new keys and prunes the old upload.
        let old_keys: Vec<Vec<u8>> = sealed_records(bob.store())
            .await
            .into_iter()
            .filter(|(kind, _, _)| kind == "signed_prekey" || kind == "last_resort_kyber_prekey")
            .map(|(_, _, sealed)| sealed)
            .collect();
        assert_eq!(old_keys.len(), 2);
        let later = bob.publish(1).await;
        let first_kept = later.signed_prekey.id;
        bob.store()
            .ratchet(|records| prune_prekeys_before(first_kept, records))
            .await
            .unwrap();

        let copy = CopiedStore::of(&bob.test.home).await;
        match start_again(&copy, me, from, &first).await {
            Ok(key) => panic!("the copy yielded a key of {} bytes", key.len()),
            Err(StoreError::Ratchet(_)) => {}
            Err(other) => panic!("{other:?}"),
        }
        // The two keys are not in the copy's bytes either, sealed as they
        // were.
        let file = store_files(&copy.home);
        for sealed in &old_keys {
            assert!(!holds_a_part_of(&file, sealed));
        }
    }

    #[tokio::test]
    async fn a_transaction_that_removed_a_ratchet_record_writes_the_sealed_tables_anew() {
        // A removed record may be one of the device's keys, which must be
        // gone from the file when it is pruned, and not only once the next
        // message key is deleted. SQLite counts the rows a statement
        // changed: writing a table anew changes every row of it twice.
        async fn changes(store: &Store) -> i64 {
            let mut tx = store.begin().await.unwrap();
            sqlx::query_scalar("SELECT total_changes()")
                .fetch_one(tx.conn.raw())
                .await
                .unwrap()
        }
        let bob = Device::new("bobby").await;
        let first = bob.publish(3).await;
        let second = bob.publish(3).await;
        let rows = sealed_records(bob.store()).await.len() as i64;
        assert!(rows > 12, "{rows}");
        // Two messages with keys, so that both tables have rows.
        let elena = Party::new("elena");
        let mut tx = bob.store().begin().await.unwrap();
        for n in 1..=2 {
            let stored = message(
                &elena,
                &bob.party,
                Direction::Incoming,
                n,
                "2026-11-23T10:15:00Z",
            );
            tx.insert_message(&stored).await.unwrap();
            tx.put_message_key(&stored.id, &MessageKey::generate())
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();

        // Adding a record, or replacing one, is no reason to write the
        // tables anew: one row changes each time.
        for value in [&b"1"[..], b"2"] {
            let before = changes(bob.store()).await;
            bob.store()
                .ratchet(|records| Ok(records.store(RecordKind::Counter, "extra", value)?))
                .await
                .unwrap();
            assert_eq!(changes(bob.store()).await - before, 1);
        }

        // Pruning the first upload removes its 8 keys. Every record that is
        // left, and both message keys, are deleted once and put back once.
        let before = changes(bob.store()).await;
        let first_kept = second.signed_prekey.id;
        bob.store()
            .ratchet(|records| prune_prekeys_before(first_kept, records))
            .await
            .unwrap();
        let left = sealed_records(bob.store()).await.len() as i64;
        assert_eq!(left, rows + 1 - 8, "{first:?}");
        assert_eq!(changes(bob.store()).await - before, 8 + 2 * (left + 2));
    }

    #[tokio::test]
    async fn the_sender_too_has_no_key_left_after_its_message_closed() {
        // Section 6, "Sending": the daemon keeps K for a message it sent
        // until that message reaches a final state.
        let alice = Device::new("alice").await;
        let bob = Device::new("bobby").await;
        let bob_keys = bob.publish(1).await;
        let (me, to) = (&alice.party, &bob.party);
        let key = MessageKey::generate();
        let sent = message(me, to, Direction::Sent, 1, "2026-11-23T10:15:00Z");
        let first_bundle = bundle(&bob_keys, 0);

        // One transaction: the session moves on, and the message and its key
        // are stored.
        let mut tx = alice.store().begin().await.unwrap();
        tx.ratchet(|records| encrypt_for(me, to, Some(&first_bundle), key.as_bytes(), records))
            .await
            .unwrap();
        tx.insert_message(&sent).await.unwrap();
        tx.put_message_key(&sent.id, &key).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = alice.store().begin().await.unwrap();
        let sealed: Vec<u8> =
            sqlx::query_scalar("SELECT sealed FROM message_keys WHERE message_id = $1")
                .bind(sent.id.as_str())
                .fetch_one(tx.conn.raw())
                .await
                .unwrap();
        assert!(contains(&store_files(&alice.test.home), &sealed));

        assert!(tx.delete_message_key(&sent.id).await.unwrap());
        tx.commit().await.unwrap();

        let copy = CopiedStore::of(&alice.test.home).await;
        let mut tx = copy.store.begin().await.unwrap();
        assert!(tx.message_key(&sent.id).await.unwrap().is_none());
        drop(tx);
        let file = store_files(&copy.home);
        assert!(!contains(&file, key.as_bytes()));
        assert!(!contains(&file, &sealed));
        assert!(!contains(&file, &sealed[24..56]));
    }

    /// A repeatable stream of numbers: the same sizes and the same choices
    /// on every run, so the pages of the file are laid out the same way.
    struct Sequence(u64);

    impl Sequence {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % limit
        }
    }

    #[tokio::test]
    async fn through_any_sequence_of_operations_the_store_holds_what_a_plain_store_would() {
        // handoff-session's in-memory store is the model again, now for the
        // whole path through the database. An operation that commits changes
        // the model too. One that fails, and one whose transaction is dropped,
        // must leave the store where the model still is.
        use handoff_session::MemoryStore;

        let kinds = [
            RecordKind::Session,
            RecordKind::PreKey,
            RecordKind::KyberPreKey,
            RecordKind::Counter,
        ];
        let names = ["1", "2", "3", "elena/dev_a1b2c3d4e5f6", ""];

        for seed in 1..=3u64 {
            let mut test = TestStore::new().await;
            let mut model = MemoryStore::new();
            let mut sequence = Sequence(seed);

            for step in 0..90 {
                let mut changes: Vec<(RecordKind, &str, Option<Vec<u8>>)> = Vec::new();
                for _ in 0..=sequence.below(3) {
                    let kind = kinds[sequence.below(kinds.len() as u64) as usize];
                    let name = names[sequence.below(names.len() as u64) as usize];
                    let value = (sequence.below(3) > 0).then(|| {
                        let len = sequence.below(6_000) as usize;
                        let mut value = format!("{seed}.{step}.").into_bytes();
                        value.resize(len.max(value.len()), b'x');
                        value
                    });
                    changes.push((kind, name, value));
                }
                let apply = |records: &mut dyn RatchetStore| -> Result<(), SessionError> {
                    for (kind, name, value) in &changes {
                        match value {
                            Some(value) => records.store(*kind, name, value)?,
                            None => records.remove(*kind, name)?,
                        }
                    }
                    Ok(())
                };

                match sequence.below(4) {
                    0 => {
                        // The operation does its work and then fails.
                        let error = test
                            .store
                            .ratchet(|records| {
                                apply(records)?;
                                Err::<(), _>(SessionError::NoSession)
                            })
                            .await
                            .unwrap_err();
                        assert!(
                            matches!(error, StoreError::Ratchet(SessionError::NoSession)),
                            "{error:?}"
                        );
                    }
                    1 => {
                        // The operation succeeds, and its transaction is
                        // dropped before the commit.
                        let mut tx = test.store.begin().await.unwrap();
                        tx.ratchet(apply).await.unwrap();
                    }
                    _ => {
                        test.store.ratchet(apply).await.unwrap();
                        apply(&mut model).unwrap();
                    }
                }

                if step % 15 == 14 {
                    test = test.reopen().await;
                }
                if step % 5 == 4 {
                    let expected: Vec<(RecordKind, String, Vec<u8>)> = model
                        .entries()
                        .map(|(kind, name, value)| (kind, name.to_owned(), value.to_vec()))
                        .collect();
                    assert_eq!(
                        plain_records(&test.store).await,
                        expected,
                        "sequence {seed}, step {step}"
                    );
                }
            }
        }
    }

    /// How many of the needles occur somewhere in the file. Every needle is
    /// at least 8 bytes long.
    fn count_found(file: &[u8], needles: &[Vec<u8>]) -> usize {
        use std::collections::{BTreeSet, HashMap};

        let mut by_start: HashMap<&[u8], Vec<usize>> = HashMap::new();
        for (index, needle) in needles.iter().enumerate() {
            by_start.entry(&needle[..8]).or_default().push(index);
        }
        let mut found = BTreeSet::new();
        for at in 0..file.len().saturating_sub(7) {
            if let Some(candidates) = by_start.get(&file[at..at + 8]) {
                for &index in candidates {
                    if file[at..].starts_with(&needles[index]) {
                        found.insert(index);
                    }
                }
            }
        }
        found.len()
    }

    #[tokio::test]
    async fn no_earlier_ratchet_record_stays_in_the_file_once_a_message_key_is_deleted() {
        // Section 6, "Decrypt once". A session record from before a message
        // was decrypted can derive that message's key again. So when the key
        // of a message is deleted, no earlier version of any ratchet record
        // may be left in the file either, however often the records were
        // replaced, grew, shrank and moved between pages before.
        //
        // SQLite's secure_delete overwrites a record when it is deleted or
        // replaced. It does not clear the unused gap of a page that it
        // rebuilds while rebalancing, where a copy of a record that was
        // current at that moment can stay behind. That is rare: each of
        // these two sequences leaves one or two parts of earlier records in
        // the file, out of several thousand, which is checked first.
        // Deleting a message key therefore rewrites the tables of sealed
        // values (`Tx::commit`).
        for seed in CHURN_SEEDS {
            let churned = churn(seed, CHURN_ROUNDS).await;
            let before = churned.stale();
            assert!(
                before > 0,
                "sequence {seed} leaves nothing behind by itself, so it cannot show that \
                 deleting a key clears it: the test needs another sequence"
            );

            // The message closes.
            let mut tx = churned.test.store.begin().await.unwrap();
            assert!(tx.delete_message_key(&churned.closing).await.unwrap());
            tx.commit().await.unwrap();

            let stale = churned.stale();
            assert_eq!(
                stale,
                0,
                "sequence {seed}: {stale} of {} parts of earlier ratchet records are still in \
                 the file",
                churned.dead.len()
            );
            churned.check_what_is_current().await;
        }
    }

    #[tokio::test]
    async fn no_earlier_ratchet_record_stays_in_the_file_once_a_record_is_removed() {
        // The same for a record that a ratchet operation removes: a pre-key
        // that was used up or pruned, or a session that was dropped. No
        // message key is deleted here.
        for seed in CHURN_SEEDS {
            let mut churned = churn(seed, CHURN_ROUNDS).await;
            assert!(churned.stale() > 0, "sequence {seed} leaves nothing behind");

            let (kind, key) = churned
                .live
                .keys()
                .find(|(kind, _)| kind == "prekey")
                .cloned()
                .unwrap();
            let removed = churned.live.remove(&(kind, key.clone())).unwrap();
            churned
                .dead
                .extend(parts(&removed).into_iter().map(<[u8]>::to_vec));
            churned
                .test
                .store
                .ratchet(|records| Ok(records.remove(RecordKind::PreKey, &key)?))
                .await
                .unwrap();

            let stale = churned.stale();
            assert_eq!(
                stale,
                0,
                "sequence {seed}: {stale} of {} parts of earlier ratchet records are still in \
                 the file",
                churned.dead.len()
            );
            churned.check_what_is_current().await;
        }
    }

    /// The sequences of [`churn`] the two tests above use, and their length.
    /// Each leaves parts of earlier records in the file when nothing clears
    /// them, which the tests check before they go on. Of the sequences 1 to
    /// 40, six do so at this length: 3, 19, 22, 24, 31 and 40.
    const CHURN_SEEDS: [u64; 2] = [3, 22];
    const CHURN_ROUNDS: usize = 400;

    /// A store after [`churn`].
    struct Churned {
        test: TestStore,
        /// A message that has a key.
        closing: handoff_core::ids::MessageId,
        /// The records in the table, by kind and key, as sealed.
        live: BTreeMap<(String, String), Vec<u8>>,
        /// The parts of every earlier version of a record.
        dead: Vec<Vec<u8>>,
    }

    impl Churned {
        /// How many parts of earlier versions are somewhere in the file.
        fn stale(&self) -> usize {
            assert_only_store_db(&self.test.home);
            count_found(&store_files(&self.test.home), &self.dead)
        }

        /// What is current is all in the file and still opens, also after a
        /// restart.
        async fn check_what_is_current(self) {
            let file = store_files(&self.test.home);
            let current: Vec<Vec<u8>> = self
                .live
                .values()
                .map(|sealed| parts(sealed)[0].to_vec())
                .collect();
            assert_eq!(count_found(&file, &current), current.len());
            assert_eq!(plain_records(&self.test.store).await.len(), self.live.len());
            let test = self.test.reopen().await;
            assert_eq!(plain_records(&test.store).await.len(), self.live.len());
        }
    }

    /// Stores and replaces ratchet records `rounds` times in a way that
    /// `seed` fixes. No record is removed and no message key is deleted, so
    /// nothing makes the store write its tables anew.
    async fn churn(seed: u64, rounds: usize) -> Churned {
        let test = TestStore::new().await;
        let store = &test.store;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let closing = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = store.begin().await.unwrap();
        tx.insert_message(&closing).await.unwrap();
        tx.put_message_key(&closing.id, &MessageKey::generate())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // Records of the sizes libsignal's have: sessions of a few kilobytes
        // that change with every message, small elliptic-curve pre-keys, and
        // post-quantum pre-keys of nearly 5 kilobytes.
        let mut names: Vec<(RecordKind, String, u64, u64)> = Vec::new();
        for n in 0..10 {
            let key = format!("peer-{n}/dev_{n:012}");
            names.push((RecordKind::Session, key, 1_500, 9_000));
        }
        for n in 0..40 {
            names.push((RecordKind::PreKey, n.to_string(), 60, 90));
            names.push((RecordKind::KyberPreKey, n.to_string(), 4_700, 5_000));
        }
        names.push((RecordKind::SignedPreKey, "100".to_owned(), 150, 200));
        names.push((
            RecordKind::LastResortKyberPreKey,
            "101".to_owned(),
            4_700,
            5_000,
        ));

        let mut sequence = Sequence(seed);
        let mut live: BTreeMap<(String, String), Vec<u8>> = BTreeMap::new();
        let mut dead: Vec<Vec<u8>> = Vec::new();
        for _ in 0..rounds {
            // One operation stores one to four records, new ones or over
            // those that are there, each of another size than before.
            let mut changes: Vec<(RecordKind, String, Vec<u8>)> = Vec::new();
            for _ in 0..=sequence.below(4) {
                let (kind, key, smallest, largest) =
                    &names[sequence.below(names.len() as u64) as usize];
                let len = smallest + sequence.below(largest - smallest);
                let mut value = vec![0u8; len as usize];
                handoff_core::sodium::random_bytes(&mut value);
                changes.push((*kind, key.clone(), value));
            }
            store
                .ratchet(|records| {
                    for (kind, key, value) in &changes {
                        records.store(*kind, key, value)?;
                    }
                    Ok(())
                })
                .await
                .unwrap();

            // What was in the table before and is not there any more, or is
            // there with other bytes, is an earlier version.
            let now: BTreeMap<(String, String), Vec<u8>> = sealed_records(store)
                .await
                .into_iter()
                .map(|(kind, key, sealed)| ((kind, key), sealed))
                .collect();
            for (name, sealed) in &live {
                if now.get(name) != Some(sealed) {
                    dead.extend(parts(sealed).into_iter().map(<[u8]>::to_vec));
                }
            }
            live = now;
        }
        assert!(dead.len() > 1_000, "{} earlier parts", dead.len());
        assert!(live.len() > 40, "{} records are left", live.len());
        Churned {
            closing: closing.id,
            test,
            live,
            dead,
        }
    }

    mod records {
        //! The in-memory view an operation works on, on its own.

        use super::*;

        fn sealed(key: &StorageKey, kind: RecordKind, name: &str, value: &[u8]) -> (Name, Vec<u8>) {
            (
                (kind, name.to_owned()),
                key.seal(&slots::ratchet(kind, name), value),
            )
        }

        fn sorted(mut keys: Vec<String>) -> Vec<String> {
            keys.sort();
            keys
        }

        #[test]
        fn a_stored_record_is_opened_when_it_is_asked_for() {
            let key = StorageKey::generate();
            let stored = BTreeMap::from([
                sealed(
                    &key,
                    RecordKind::Session,
                    "elena/dev_a1b2c3d4e5f6",
                    b"session state",
                ),
                sealed(&key, RecordKind::PreKey, "7", b"pre-key 7"),
            ]);
            let records = Records::new(&key, stored);

            assert_eq!(
                records
                    .load(RecordKind::Session, "elena/dev_a1b2c3d4e5f6")
                    .unwrap()
                    .as_deref(),
                Some(&b"session state"[..])
            );
            assert_eq!(
                records.load(RecordKind::PreKey, "7").unwrap().as_deref(),
                Some(&b"pre-key 7"[..])
            );
            assert_eq!(records.load(RecordKind::PreKey, "8").unwrap(), None);
            assert_eq!(records.load(RecordKind::SignedPreKey, "7").unwrap(), None);
            assert!(records.changes.is_empty(), "reading changes nothing");
            assert!(!records.unsealable.get());
        }

        #[test]
        fn what_an_operation_stores_and_removes_is_what_it_then_sees() {
            let key = StorageKey::generate();
            let stored = BTreeMap::from([
                sealed(&key, RecordKind::PreKey, "1", b"one"),
                sealed(&key, RecordKind::PreKey, "2", b"two"),
                sealed(&key, RecordKind::KyberPreKey, "1", b"kyber one"),
            ]);
            let mut records = Records::new(&key, stored);

            records.store(RecordKind::PreKey, "3", b"three").unwrap();
            records
                .store(RecordKind::PreKey, "1", b"one, replaced")
                .unwrap();
            records.remove(RecordKind::PreKey, "2").unwrap();
            records.remove(RecordKind::PreKey, "never there").unwrap();

            assert_eq!(
                records.load(RecordKind::PreKey, "1").unwrap().as_deref(),
                Some(&b"one, replaced"[..])
            );
            assert_eq!(records.load(RecordKind::PreKey, "2").unwrap(), None);
            assert_eq!(
                records.load(RecordKind::PreKey, "3").unwrap().as_deref(),
                Some(&b"three"[..])
            );
            assert_eq!(
                sorted(records.keys(RecordKind::PreKey).unwrap()),
                ["1", "3"]
            );
            assert_eq!(records.keys(RecordKind::KyberPreKey).unwrap(), ["1"]);
            assert!(records.keys(RecordKind::Session).unwrap().is_empty());

            // Stored, removed, and stored again.
            records.remove(RecordKind::PreKey, "3").unwrap();
            assert_eq!(records.load(RecordKind::PreKey, "3").unwrap(), None);
            assert_eq!(sorted(records.keys(RecordKind::PreKey).unwrap()), ["1"]);
            records
                .store(RecordKind::PreKey, "2", b"two, again")
                .unwrap();
            assert_eq!(
                records.load(RecordKind::PreKey, "2").unwrap().as_deref(),
                Some(&b"two, again"[..])
            );
            assert_eq!(
                sorted(records.keys(RecordKind::PreKey).unwrap()),
                ["1", "2"]
            );
        }

        #[test]
        fn only_what_differs_from_the_table_is_noted_as_a_change() {
            let key = StorageKey::generate();
            let stored = BTreeMap::from([sealed(&key, RecordKind::PreKey, "1", b"one")]);
            let mut records = Records::new(&key, stored);

            // A record that was never in the table, stored and removed again,
            // leaves nothing to write.
            records.store(RecordKind::PreKey, "9", b"nine").unwrap();
            records.remove(RecordKind::PreKey, "9").unwrap();
            records
                .remove(RecordKind::Session, "nobody/dev_000000000000")
                .unwrap();
            assert!(records.changes.is_empty(), "{:?}", records.changes.keys());

            // A record of the table that is removed has to be deleted.
            records.remove(RecordKind::PreKey, "1").unwrap();
            assert_eq!(records.changes.len(), 1);
            assert!(records.changes[&(RecordKind::PreKey, "1".to_owned())].is_none());
        }

        #[test]
        fn an_empty_value_is_a_record_and_not_an_absent_one() {
            // The note that a last-resort key was used has an empty value.
            let key = StorageKey::generate();
            let stored =
                BTreeMap::from([sealed(&key, RecordKind::UsedLastResort, "5.1.AAAA", b"")]);
            let mut records = Records::new(&key, stored);
            assert_eq!(
                records
                    .load(RecordKind::UsedLastResort, "5.1.AAAA")
                    .unwrap(),
                Some(Vec::new())
            );
            records
                .store(RecordKind::UsedLastResort, "5.1.BBBB", b"")
                .unwrap();
            assert_eq!(
                records
                    .load(RecordKind::UsedLastResort, "5.1.BBBB")
                    .unwrap(),
                Some(Vec::new())
            );
            assert_eq!(
                sorted(records.keys(RecordKind::UsedLastResort).unwrap()),
                ["5.1.AAAA", "5.1.BBBB"]
            );
        }

        #[test]
        fn a_record_that_does_not_open_is_an_error_that_shows_nothing_of_it() {
            let key = StorageKey::generate();
            let other_key = StorageKey::generate();
            // Every kind but a session: the device's own keys and its counter.
            for kind in RecordKind::ALL {
                if kind == RecordKind::Session {
                    continue;
                }
                let stored = BTreeMap::from([
                    sealed(&other_key, kind, "7", b"SECRET-STATE"),
                    sealed(&key, kind, "8", b"eight"),
                ]);
                let mut records = Records::new(&key, stored);

                let error = records.load(kind, "7").unwrap_err();
                assert!(records.unsealable.get(), "{kind:?}");
                let shown = format!("{error} {error:?}");
                assert!(!shown.contains("SECRET"), "{shown}");

                // Its key is still listed, and it can be removed or replaced
                // without being opened.
                assert_eq!(sorted(records.keys(kind).unwrap()), ["7", "8"]);
                records.remove(kind, "7").unwrap();
                assert_eq!(records.load(kind, "7").unwrap(), None);
                assert_eq!(
                    records.load(kind, "8").unwrap().as_deref(),
                    Some(&b"eight"[..])
                );
            }
        }

        #[test]
        fn a_session_that_does_not_open_is_no_session() {
            let key = StorageKey::generate();
            let other_key = StorageKey::generate();
            let name = "elena/dev_a1b2c3d4e5f6";
            let stored = BTreeMap::from([
                sealed(&other_key, RecordKind::Session, name, b"SECRET-STATE"),
                sealed(
                    &key,
                    RecordKind::Session,
                    "elena/dev_000000000000",
                    b"another session",
                ),
            ]);
            let mut records = Records::new(&key, stored);

            assert_eq!(records.load(RecordKind::Session, name).unwrap(), None);
            assert!(
                !records.unsealable.get(),
                "the operation goes on as without a session"
            );
            assert!(records.changes.is_empty(), "reading changes nothing");
            // The session beside it is not affected.
            assert_eq!(
                records
                    .load(RecordKind::Session, "elena/dev_000000000000")
                    .unwrap()
                    .as_deref(),
                Some(&b"another session"[..])
            );

            // The session that takes its place is written over it.
            records
                .store(RecordKind::Session, name, b"a new session")
                .unwrap();
            assert_eq!(
                records.load(RecordKind::Session, name).unwrap().as_deref(),
                Some(&b"a new session"[..])
            );
            assert_eq!(records.changes.len(), 1);
            // And dropping it deletes the row.
            records.remove(RecordKind::Session, name).unwrap();
            assert!(records.changes[&(RecordKind::Session, name.to_owned())].is_none());
        }

        #[test]
        fn through_any_sequence_of_calls_the_records_behave_like_a_plain_store() {
            // handoff-session's own in-memory store is the model. The same
            // long sequence of loads, stores and removals goes to both, and at
            // every step they must answer alike. In the end, the table with
            // the noted changes applied must hold what the model holds.
            use handoff_session::MemoryStore;

            let key = StorageKey::generate();
            let kinds = [
                RecordKind::Session,
                RecordKind::PreKey,
                RecordKind::KyberPreKey,
            ];
            let names = ["1", "2", "3", "a/b", ""];

            for seed in 1..=20u64 {
                let mut sequence = Sequence(seed);
                // Some records are in the table before the operation starts.
                let mut model = MemoryStore::new();
                let mut stored = BTreeMap::new();
                for kind in kinds {
                    for name in names {
                        if sequence.below(2) == 0 {
                            let value = format!("stored {kind:?} {name} {seed}").into_bytes();
                            model.store(kind, name, &value).unwrap();
                            let (name, sealed) = sealed(&key, kind, name, &value);
                            stored.insert(name, sealed);
                        }
                    }
                }
                let table = stored.clone();
                let mut records = Records::new(&key, stored);

                for step in 0..400 {
                    let kind = kinds[sequence.below(kinds.len() as u64) as usize];
                    let name = names[sequence.below(names.len() as u64) as usize];
                    match sequence.below(4) {
                        0 => {
                            let value = format!("value {seed}.{step}").into_bytes();
                            records.store(kind, name, &value).unwrap();
                            model.store(kind, name, &value).unwrap();
                        }
                        1 => {
                            records.remove(kind, name).unwrap();
                            model.remove(kind, name).unwrap();
                        }
                        2 => assert_eq!(
                            records.load(kind, name).unwrap(),
                            model.load(kind, name).unwrap(),
                            "sequence {seed}, step {step}: {kind:?} {name:?}"
                        ),
                        _ => assert_eq!(
                            sorted(records.keys(kind).unwrap()),
                            sorted(model.keys(kind).unwrap()),
                            "sequence {seed}, step {step}: {kind:?}"
                        ),
                    }
                }
                assert!(!records.unsealable.get());

                // What the transaction would write: the table, with every
                // noted change applied to it.
                let mut after: BTreeMap<Name, Vec<u8>> = table
                    .iter()
                    .map(|((kind, name), sealed)| {
                        let value = key.open(&slots::ratchet(*kind, name), sealed).unwrap();
                        ((*kind, name.clone()), value.to_vec())
                    })
                    .collect();
                for (name, change) in &records.changes {
                    match change {
                        Some(value) => after.insert(name.clone(), value.to_vec()),
                        None => after.remove(name),
                    };
                }
                let expected: BTreeMap<Name, Vec<u8>> = model
                    .entries()
                    .map(|(kind, name, value)| ((kind, name.to_owned()), value.to_vec()))
                    .collect();
                assert_eq!(after, expected, "sequence {seed}");

                // And nothing is noted that the table already says.
                for (name, change) in &records.changes {
                    if change.is_none() {
                        assert!(table.contains_key(name), "sequence {seed}: {name:?}");
                    }
                }
            }
        }
    }
}
