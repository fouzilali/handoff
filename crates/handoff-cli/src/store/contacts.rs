//! What this device has verified about accounts: their device lists and the
//! pinned account keys of its contacts (section 4).
//!
//! The store only remembers. Whoever stores a device list or a pin has
//! verified it first, and whoever reads one verifies it again before using a
//! field of it (section 11, requirement 3): what comes back are the exact
//! signed bytes with their signature. What the store refuses by itself is a
//! device list older than the one it holds, another list with the version of
//! the one it holds, another account key for a handle that is a contact
//! already, and a pin that is not later than a removal of its contact this
//! device holds: one a person made on it, or one another device of the
//! account signed (section 4).

use handoff_core::devicelist::{DeviceList, SignedDeviceList};
use handoff_core::ids::{DeviceId, Handle};
use handoff_core::keys::{Signature, VerifyingKey};
use handoff_core::pin::{Pin, SignedPin};
use handoff_core::time::Timestamp;
use sqlx::sqlite::SqliteRow;

use super::{StoreError, Tx, column, corrupt};

/// A device list as the store remembers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredDeviceList {
    /// The list that was stored last, as signed by the account key. Verify it
    /// before reading it: `signed.verify_not_rolled_back(handle, account_pk,
    /// highest_version)`.
    pub signed: SignedDeviceList,
    /// The highest version ever stored for this handle, which is the version
    /// of `signed`. A list with a lower version is a rollback and must be
    /// refused, and so must a list with this version that is not `signed`,
    /// byte for byte (section 4): `fetched.verify_against_held(handle,
    /// account_pk, highest_version, &signed)`.
    pub highest_version: u64,
}

/// A contact: an account whose account public key this account has verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    /// The contact's handle.
    pub handle: Handle,
    /// The pinned account public key. Device lists of the contact are
    /// verified against it.
    pub account_pk: VerifyingKey,
    /// The pin as signed by the device of this account that verified the key.
    pub pin: SignedPin,
    /// When the key was verified: the pin's `created_at`.
    pub pinned_at: Timestamp,
}

impl Tx {
    /// Remembers a device list, replacing the one stored for its handle, and
    /// raises the highest version seen for that handle to the list's
    /// version. The highest version never goes down.
    ///
    /// `verified` is what `signed.verify_not_rolled_back(..)` returned: the
    /// signature check and the rollback check are the caller's, made against
    /// [`StoredDeviceList::highest_version`] read in this same transaction.
    ///
    /// A list with a lower version than the highest stored for its handle is
    /// one that check refuses (section 11, requirement 4). Should it get
    /// here all the same, it is not stored: the result is
    /// [`StoreError::OlderDeviceList`], and the stored list stays.
    ///
    /// The same holds for a list with the version of the stored one that is
    /// not that list, byte for byte (section 4: the hub takes each version
    /// once, and a client keeps the list it has). The result is
    /// [`StoreError::OtherDeviceListOfThatVersion`]. The stored list itself,
    /// given again, changes nothing and is no error.
    pub async fn put_device_list(
        &mut self,
        signed: &SignedDeviceList,
        verified: &DeviceList,
    ) -> Result<(), StoreError> {
        let version = i64::try_from(verified.version).map_err(|_| StoreError::OutOfRange {
            what: "the device list version",
        })?;
        // The list replaces the stored one when its version is higher. With
        // the same version it has to be the same bytes under the same
        // signature, and then the row is written as it was.
        let stored = sqlx::query(
            "INSERT INTO device_lists (handle, list, sig, highest_version) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (handle) DO UPDATE SET \
                 list = excluded.list, \
                 sig = excluded.sig, \
                 highest_version = excluded.highest_version \
             WHERE excluded.highest_version > device_lists.highest_version \
                OR (excluded.highest_version = device_lists.highest_version \
                    AND excluded.list = device_lists.list \
                    AND excluded.sig = device_lists.sig)",
        )
        .bind(verified.handle.as_str())
        .bind(signed.list.as_slice())
        .bind(signed.sig.as_bytes().as_slice())
        .bind(version)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if stored > 0 {
            return Ok(());
        }
        // Not stored: the stored list is newer, or it is another list with
        // this same version.
        let highest: i64 =
            sqlx::query_scalar("SELECT highest_version FROM device_lists WHERE handle = $1")
                .bind(verified.handle.as_str())
                .fetch_one(self.conn.get()?)
                .await?;
        Err(if highest == version {
            StoreError::OtherDeviceListOfThatVersion
        } else {
            StoreError::OlderDeviceList
        })
    }

    /// The device list remembered for a handle: the own account's or a
    /// contact's.
    pub async fn device_list(
        &mut self,
        handle: &Handle,
    ) -> Result<Option<StoredDeviceList>, StoreError> {
        let what = "device list";
        let row =
            sqlx::query("SELECT list, sig, highest_version FROM device_lists WHERE handle = $1")
                .bind(handle.as_str())
                .fetch_optional(self.conn.get()?)
                .await?;
        let Some(row) = row else { return Ok(None) };
        let sig: Vec<u8> = column(&row, "sig", what)?;
        let highest_version: i64 = column(&row, "highest_version", what)?;
        Ok(Some(StoredDeviceList {
            signed: SignedDeviceList {
                list: column(&row, "list", what)?,
                sig: signature(&sig, what)?,
            },
            highest_version: u64::try_from(highest_version).map_err(|_| corrupt(what))?,
        }))
    }

    /// Remembers a contact. A pin for a handle that is a contact already
    /// takes the place of the stored pin when it names the same account key:
    /// that is a pin signed again by another device of the account (section
    /// 4).
    ///
    /// A pin that names another key for a handle that is a contact already
    /// is not stored: the result is [`StoreError::OtherContactKey`], and the
    /// contact stays as it is. A device never replaces the key it has pinned
    /// for a handle (section 4). The contact has to be removed first, with
    /// [`Tx::remove_contact`], by a person who means it. Whoever calls this
    /// looks first and says so in its own words: this is what holds when a
    /// caller forgets to.
    ///
    /// A pin for a handle this device holds a removal for, one a person made
    /// on it ([`Tx::remove_contact_and_remember`]) or one another device of
    /// the account signed ([`Tx::accept_removal`]), is stored only when its
    /// `created_at` is later than the removal's `removed_at`. One made
    /// before it, or at that same second, is not stored: the result is
    /// [`StoreError::PinOlderThanRemoval`] (section 4: "A device that holds a
    /// removal for a handle ... does not take the contact back from a pin
    /// whose `created_at` is not later than the removal's `removed_at`").
    ///
    /// `verified` is what `signed.verify(..)` returned against the own
    /// account's current device list.
    pub async fn put_contact(
        &mut self,
        signed: &SignedPin,
        verified: &Pin,
    ) -> Result<(), StoreError> {
        if self
            .contact_removed_at(&verified.contact)
            .await?
            .is_some_and(|removed_at| verified.created_at <= removed_at)
        {
            return Err(StoreError::PinOlderThanRemoval);
        }
        // The key column is never written by the update: a row is changed
        // only where it already holds this key.
        let stored = sqlx::query(
            "INSERT INTO contacts (handle, account_pk, pin, pin_sig, pin_signer, pinned_at) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (handle) DO UPDATE SET \
                 pin = excluded.pin, \
                 pin_sig = excluded.pin_sig, \
                 pin_signer = excluded.pin_signer, \
                 pinned_at = excluded.pinned_at \
             WHERE contacts.account_pk = excluded.account_pk",
        )
        .bind(verified.contact.as_str())
        .bind(verified.contact_account_pk.as_bytes().as_slice())
        .bind(signed.pin.as_slice())
        .bind(signed.sig.as_bytes().as_slice())
        .bind(signed.signer.as_str())
        .bind(verified.created_at.unix())
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if stored == 0 {
            return Err(StoreError::OtherContactKey);
        }
        Ok(())
    }

    /// The contact with this handle, if there is one.
    pub async fn contact(&mut self, handle: &Handle) -> Result<Option<Contact>, StoreError> {
        let row = sqlx::query(
            "SELECT handle, account_pk, pin, pin_sig, pin_signer, pinned_at \
             FROM contacts WHERE handle = $1",
        )
        .bind(handle.as_str())
        .fetch_optional(self.conn.get()?)
        .await?;
        row.as_ref().map(contact_from_row).transpose()
    }

    /// Every contact, ordered by handle.
    pub async fn contacts(&mut self) -> Result<Vec<Contact>, StoreError> {
        let rows = sqlx::query(
            "SELECT handle, account_pk, pin, pin_sig, pin_signer, pinned_at \
             FROM contacts ORDER BY handle",
        )
        .fetch_all(self.conn.get()?)
        .await?;
        rows.iter().map(contact_from_row).collect()
    }

    /// Forgets a contact. Returns whether there was one. The device list
    /// remembered for the handle stays, and with it the highest version seen.
    ///
    /// This is for a contact whose pin no longer counts: the hub holds none
    /// for it any more, or its signer left the own device list. Nothing is
    /// remembered of it, and a pin that verifies brings the contact back. A
    /// contact that a person removes on this device is removed with
    /// [`Tx::remove_contact_and_remember`].
    pub async fn remove_contact(&mut self, handle: &Handle) -> Result<bool, StoreError> {
        let removed = sqlx::query("DELETE FROM contacts WHERE handle = $1")
            .bind(handle.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(removed > 0)
    }

    /// Forgets a contact because a person removed it on this device, and
    /// remembers that, and when (section 4: "A device that removed a contact
    /// does not take it back from a pin made before the removal"). From then
    /// on [`Tx::put_contact`] refuses every pin for the handle that was not
    /// made after the removal, whoever serves it.
    ///
    /// The time that is remembered is `now`, but never earlier than the time
    /// of the pin that is removed, and never earlier than a removal of the
    /// same handle remembered before. The clocks of two devices differ, and
    /// the pin that is removed here must be among those refused, also when
    /// another device made it with a clock that runs ahead.
    ///
    /// That time is [`Tx::removal_time`], which is also the `removed_at` the
    /// signed removal of this contact carries: the caller asks for it first,
    /// signs the removal with it, and gives it here as `now`.
    ///
    /// Returns the time remembered, or `None` when there was no such contact:
    /// then nothing is remembered. What is remembered is never deleted. The
    /// handles a person removes are few, and a pin made after the removal is
    /// stored whether or not the removal is still remembered.
    pub async fn remove_contact_and_remember(
        &mut self,
        handle: &Handle,
        now: Timestamp,
    ) -> Result<Option<Timestamp>, StoreError> {
        let Some(removed_at) = self.removal_time(handle, now).await? else {
            return Ok(None);
        };
        self.remove_contact(handle).await?;
        self.set_meta(&removal_name(handle), &removed_at.unix().to_string())
            .await?;
        Ok(Some(removed_at))
    }

    /// The `removed_at` of a removal of this contact made at `now`: `now`,
    /// but never earlier than the time of the pin this device holds for the
    /// contact, and never earlier than a removal of the same handle this
    /// device holds already. `None` when the handle is no contact.
    ///
    /// So the pin that is removed is among those the removal covers, also
    /// when another device made it with a clock that runs ahead, and a
    /// removal never moves an earlier one back in time (section 4).
    pub async fn removal_time(
        &mut self,
        handle: &Handle,
        now: Timestamp,
    ) -> Result<Option<Timestamp>, StoreError> {
        let Some(contact) = self.contact(handle).await? else {
            return Ok(None);
        };
        let before = self.contact_removed_at(handle).await?;
        Ok(Some(now.max(contact.pinned_at).max(before.unwrap_or(now))))
    }

    /// Takes a removal that another device of the account signed, with the
    /// `removed_at` its verified record carries (section 4: "It then drops
    /// the contact and remembers the removal, as if the person had removed
    /// the contact on it").
    ///
    /// The contact is forgotten, whatever pin this device holds for it, and
    /// the removal is remembered also when the handle was no contact here:
    /// the pin it replaced on the hub may be served to this device later.
    /// The time remembered never goes back: it is the latest `removed_at`
    /// this device has seen for the handle. From then on [`Tx::put_contact`]
    /// refuses every pin for the handle whose `created_at` is not later.
    ///
    /// The caller has verified the removal against the own account's
    /// current device list, over the exact bytes received. Returns whether
    /// anything changed: a contact was forgotten, or a later time is now
    /// remembered.
    pub async fn accept_removal(
        &mut self,
        handle: &Handle,
        removed_at: Timestamp,
    ) -> Result<bool, StoreError> {
        let dropped = self.remove_contact(handle).await?;
        let before = self.contact_removed_at(handle).await?;
        let later = before.is_none_or(|before| removed_at > before);
        if later {
            self.set_meta(&removal_name(handle), &removed_at.unix().to_string())
                .await?;
        }
        Ok(dropped || later)
    }

    /// The `removed_at` of the latest removal of this handle that this
    /// device holds: one a person made on it, or one another device of the
    /// account signed. `None` when it holds none.
    pub async fn contact_removed_at(
        &mut self,
        handle: &Handle,
    ) -> Result<Option<Timestamp>, StoreError> {
        let what = "removal of a contact";
        let Some(text) = self.meta(&removal_name(handle)).await? else {
            return Ok(None);
        };
        let seconds: i64 = text.parse().map_err(|_| corrupt(what))?;
        Timestamp::from_unix(seconds)
            .map(Some)
            .map_err(|_| corrupt(what))
    }
}

/// The name under which the removal of a contact is kept among the store's
/// small named values: the Unix second of the removal's `removed_at`, in
/// decimal. A handle is made of `a-z`, `0-9` and `-` (section 4), so no two
/// names collide.
fn removal_name(handle: &Handle) -> String {
    format!("removed-contact/{handle}")
}

/// Reads a signature column.
pub(super) fn signature(bytes: &[u8], what: &'static str) -> Result<Signature, StoreError> {
    let bytes = bytes.try_into().map_err(|_| corrupt(what))?;
    Ok(Signature::from_bytes(bytes))
}

fn contact_from_row(row: &SqliteRow) -> Result<Contact, StoreError> {
    let what = "contact";
    let handle: String = column(row, "handle", what)?;
    let account_pk: Vec<u8> = column(row, "account_pk", what)?;
    let pin: Vec<u8> = column(row, "pin", what)?;
    let pin_sig: Vec<u8> = column(row, "pin_sig", what)?;
    let pin_signer: String = column(row, "pin_signer", what)?;
    let pinned_at: i64 = column(row, "pinned_at", what)?;
    Ok(Contact {
        handle: Handle::parse(&handle).map_err(|_| corrupt(what))?,
        account_pk: VerifyingKey::from_bytes(
            account_pk
                .as_slice()
                .try_into()
                .map_err(|_| corrupt(what))?,
        ),
        pin: SignedPin {
            pin,
            sig: signature(&pin_sig, what)?,
            signer: DeviceId::parse(&pin_signer).map_err(|_| corrupt(what))?,
        },
        pinned_at: Timestamp::from_unix(pinned_at).map_err(|_| corrupt(what))?,
    })
}

#[cfg(test)]
mod tests {
    use handoff_core::Error as CoreError;

    use super::super::testing::*;
    use super::*;

    #[tokio::test]
    async fn no_device_list_is_remembered_for_a_handle_never_stored() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let handle = Handle::parse("nobody").unwrap();
        assert_eq!(tx.device_list(&handle).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_device_list_comes_back_as_the_exact_signed_bytes_and_still_verifies() {
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let signed = elena.signed_device_list(1);
        let mut tx = test.store.begin().await.unwrap();
        tx.put_device_list(&signed, &elena.device_list(1))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();

        assert_eq!(stored.signed, signed);
        assert_eq!(stored.highest_version, 1);
        let verified = stored
            .signed
            .verify_not_rolled_back(
                &elena.handle,
                &elena.account_key.verifying_key(),
                stored.highest_version,
            )
            .unwrap();
        assert_eq!(verified, elena.device_list(1));
    }

    #[tokio::test]
    async fn a_newer_list_replaces_the_older_one_and_lists_of_other_handles_stay() {
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let finley = Party::new("finley");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_device_list(&elena.signed_device_list(1), &elena.device_list(1))
            .await
            .unwrap();
        tx.put_device_list(&finley.signed_device_list(7), &finley.device_list(7))
            .await
            .unwrap();

        tx.put_device_list(&elena.signed_device_list(2), &elena.device_list(2))
            .await
            .unwrap();

        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();
        assert_eq!(stored.signed, elena.signed_device_list(2));
        assert_eq!(stored.highest_version, 2);
        let other = tx.device_list(&finley.handle).await.unwrap().unwrap();
        assert_eq!(other.signed, finley.signed_device_list(7));
        assert_eq!(other.highest_version, 7);
    }

    #[tokio::test]
    async fn req_04_the_highest_version_seen_is_remembered_so_a_lower_one_is_rejected() {
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let account_pk = elena.account_key.verifying_key();
        let mut tx = test.store.begin().await.unwrap();
        tx.put_device_list(&elena.signed_device_list(3), &elena.device_list(3))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // After a restart the hub serves version 2 again, correctly signed.
        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let highest = tx
            .device_list(&elena.handle)
            .await
            .unwrap()
            .unwrap()
            .highest_version;
        assert_eq!(highest, 3);
        assert_eq!(
            elena
                .signed_device_list(2)
                .verify_not_rolled_back(&elena.handle, &account_pk, highest),
            Err(CoreError::Rollback { seen: 3, got: 2 })
        );
        // The same version again, and a higher one, are accepted.
        assert!(
            elena
                .signed_device_list(3)
                .verify_not_rolled_back(&elena.handle, &account_pk, highest)
                .is_ok()
        );
        assert!(
            elena
                .signed_device_list(4)
                .verify_not_rolled_back(&elena.handle, &account_pk, highest)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn req_04_a_list_with_a_lower_version_is_not_stored() {
        // The rollback check is the caller's. Should a caller skip it, the
        // store still does not put an older list in the place of a newer
        // one, and does not forget how far the account had got.
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_device_list(&elena.signed_device_list(5), &elena.device_list(5))
            .await
            .unwrap();

        let error = tx
            .put_device_list(&elena.signed_device_list(2), &elena.device_list(2))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::OlderDeviceList), "{error:?}");
        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();
        assert_eq!(stored.signed, elena.signed_device_list(5));
        assert_eq!(stored.highest_version, 5);

        // The same version again is stored, and so is a higher one. The
        // transaction went on after the refusal.
        tx.put_device_list(&elena.signed_device_list(5), &elena.device_list(5))
            .await
            .unwrap();
        tx.put_device_list(&elena.signed_device_list(6), &elena.device_list(6))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = test.store.begin().await.unwrap();
        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();
        assert_eq!(stored.signed, elena.signed_device_list(6));
        assert_eq!(stored.highest_version, 6);
        // A lower version of another handle's list is that handle's matter.
        let finley = Party::new("finley");
        tx.put_device_list(&finley.signed_device_list(1), &finley.device_list(1))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn req_04_another_list_with_the_version_of_the_stored_one_is_not_stored() {
        // Section 4: a list with the version of the highest seen is accepted
        // only if it is that same list, byte for byte. The check is the
        // caller's. Should a caller skip it, the store still keeps the list
        // it has.
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let held = elena.signed_device_list(3);
        let mut tx = test.store.begin().await.unwrap();
        tx.put_device_list(&held, &elena.device_list(3))
            .await
            .unwrap();

        // The account key signs another list with version 3: one device
        // more, as a hub would have it made from the list before a
        // revocation.
        let mut other = elena.device_list(3);
        let mut revoked = other.devices[0].clone();
        revoked.id = DeviceId::generate();
        revoked.name = "the device that was revoked".to_owned();
        other.devices.push(revoked);
        let other_signed = other.sign(&elena.account_key).unwrap();
        assert!(
            other_signed
                .verify(&elena.handle, &elena.account_key.verifying_key())
                .is_ok(),
            "it is signed by the account key"
        );

        let error = tx.put_device_list(&other_signed, &other).await.unwrap_err();
        assert!(
            matches!(error, StoreError::OtherDeviceListOfThatVersion),
            "{error:?}"
        );
        // The same list signed at another moment is other bytes too.
        let mut later = elena.device_list(3);
        later.issued_at = time("2026-11-23T10:00:01Z");
        let error = tx
            .put_device_list(&later.sign(&elena.account_key).unwrap(), &later)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::OtherDeviceListOfThatVersion),
            "{error:?}"
        );
        // The same bytes under another signature are not the stored list.
        let resigned = SignedDeviceList {
            list: held.list.clone(),
            sig: Signature::from_bytes([7; 64]),
        };
        let error = tx
            .put_device_list(&resigned, &elena.device_list(3))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::OtherDeviceListOfThatVersion),
            "{error:?}"
        );

        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();
        assert_eq!(stored.signed, held, "the stored list stays");
        assert_eq!(stored.highest_version, 3);

        // The stored list itself, again, is no error, and a higher version
        // replaces it. The transaction went on after the refusals.
        tx.put_device_list(&held, &elena.device_list(3))
            .await
            .unwrap();
        other.version = 4;
        let next = other.sign(&elena.account_key).unwrap();
        tx.put_device_list(&next, &other).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = test.store.begin().await.unwrap();
        let stored = tx.device_list(&elena.handle).await.unwrap().unwrap();
        assert_eq!(stored.signed, next);
        assert_eq!(stored.highest_version, 4);
    }

    #[tokio::test]
    async fn a_version_too_large_for_the_database_is_refused() {
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        let error = tx
            .put_device_list(
                &elena.signed_device_list(u64::MAX),
                &elena.device_list(u64::MAX),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::OutOfRange { .. }), "{error:?}");
        assert_eq!(tx.device_list(&elena.handle).await.unwrap(), None);
    }

    #[tokio::test]
    async fn there_are_no_contacts_at_first() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.contacts().await.unwrap().is_empty());
        assert_eq!(
            tx.contact(&Handle::parse("elena").unwrap()).await.unwrap(),
            None
        );
        assert!(
            !tx.remove_contact(&Handle::parse("elena").unwrap())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_contact_comes_back_with_its_key_its_signed_pin_and_when_it_was_pinned() {
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let signed = me.signed_pin_for(&elena, "2026-11-23T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&signed, &me.pin_for(&elena, "2026-11-23T10:05:00Z"))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let contact = tx.contact(&elena.handle).await.unwrap().unwrap();

        assert_eq!(contact.handle, elena.handle);
        assert_eq!(contact.account_pk, elena.account_key.verifying_key());
        assert_eq!(contact.pin, signed);
        assert_eq!(contact.pinned_at, time("2026-11-23T10:05:00Z"));
        // The stored pin is the signed bytes: it verifies against the own
        // device list and names the same key.
        let pin = contact.pin.verify(&me.device_list(1)).unwrap();
        assert_eq!(pin.contact_account_pk, contact.account_pk);
        assert_eq!(pin.contact, contact.handle);
    }

    #[tokio::test]
    async fn contacts_are_listed_by_handle() {
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let mut tx = test.store.begin().await.unwrap();
        for handle in ["mira", "elena", "zoe", "anna-2", "anna"] {
            let contact = Party::new(handle);
            tx.put_contact(
                &me.signed_pin_for(&contact, "2026-11-23T10:05:00Z"),
                &me.pin_for(&contact, "2026-11-23T10:05:00Z"),
            )
            .await
            .unwrap();
        }

        let handles: Vec<String> = tx
            .contacts()
            .await
            .unwrap()
            .into_iter()
            .map(|contact| contact.handle.to_string())
            .collect();
        assert_eq!(handles, ["anna", "anna-2", "elena", "mira", "zoe"]);
    }

    #[tokio::test]
    async fn a_pin_signed_again_replaces_the_earlier_one() {
        // Section 4: when a device is revoked, the pins it signed are signed
        // again by another device.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let mut other_device = Party::new("finley");
        other_device.account_key = SigningKey::from_seed(&me.account_key.seed());
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(
            &me.signed_pin_for(&elena, "2026-11-23T10:05:00Z"),
            &me.pin_for(&elena, "2026-11-23T10:05:00Z"),
        )
        .await
        .unwrap();

        let again = other_device.signed_pin_for(&elena, "2026-11-25T08:00:00Z");
        tx.put_contact(
            &again,
            &other_device.pin_for(&elena, "2026-11-25T08:00:00Z"),
        )
        .await
        .unwrap();

        let contacts = tx.contacts().await.unwrap();
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].pin, again);
        assert_eq!(contacts[0].pin.signer, other_device.device_id);
        assert_eq!(contacts[0].pinned_at, time("2026-11-25T08:00:00Z"));
    }

    #[tokio::test]
    async fn req_03_a_pin_that_names_another_key_for_a_contact_is_not_stored() {
        // Section 4: "A device never replaces the key it has pinned for a
        // handle." Whether a pin may be stored is the caller's to check.
        // Should a caller skip that, the store still keeps the key it has.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        // Another account key under the same handle: what a hub that lies
        // about an invite gets a device to sign a pin for.
        let impostor = Party::new("elena");
        let first = me.signed_pin_for(&elena, "2026-11-23T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&first, &me.pin_for(&elena, "2026-11-23T10:05:00Z"))
            .await
            .unwrap();

        // A later pin, signed by this account's own device, for another key.
        let other = me.signed_pin_for(&impostor, "2026-11-25T08:00:00Z");
        let other_pin = me.pin_for(&impostor, "2026-11-25T08:00:00Z");
        assert!(other.verify(&me.device_list(1)).is_ok(), "it verifies");
        let error = tx.put_contact(&other, &other_pin).await.unwrap_err();
        assert!(matches!(error, StoreError::OtherContactKey), "{error:?}");

        let contact = tx.contact(&elena.handle).await.unwrap().unwrap();
        assert_eq!(contact.account_pk, elena.account_key.verifying_key());
        assert_eq!(contact.pin, first);
        assert_eq!(contact.pinned_at, time("2026-11-23T10:05:00Z"));
        assert_eq!(tx.contacts().await.unwrap().len(), 1);

        // Removed first, by a person who means it, the handle can be pinned
        // under the other key. The transaction went on after the refusal.
        assert!(tx.remove_contact(&elena.handle).await.unwrap());
        tx.put_contact(&other, &other_pin).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = test.store.begin().await.unwrap();
        let contact = tx.contact(&elena.handle).await.unwrap().unwrap();
        assert_eq!(contact.account_pk, impostor.account_key.verifying_key());
        assert_eq!(contact.pin, other);
    }

    #[tokio::test]
    async fn a_contact_a_person_removed_does_not_come_back_from_a_pin_made_before_the_removal() {
        // Section 4: "A device that removed a contact does not take it back
        // from a pin made before the removal."
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let mira = Party::new("mira");
        let pin_at =
            |contact: &Party, at: &str| (me.signed_pin_for(contact, at), me.pin_for(contact, at));
        let (old, old_pin) = pin_at(&elena, "2026-11-23T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&old, &old_pin).await.unwrap();
        let (miras, miras_pin) = pin_at(&mira, "2026-11-23T10:05:00Z");
        tx.put_contact(&miras, &miras_pin).await.unwrap();
        assert_eq!(tx.contact_removed_at(&elena.handle).await.unwrap(), None);

        // The person removes elena a day later.
        let removed_at = time("2026-11-24T10:05:00Z");
        assert_eq!(
            tx.remove_contact_and_remember(&elena.handle, removed_at)
                .await
                .unwrap(),
            Some(removed_at)
        );
        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        assert_eq!(
            tx.contact_removed_at(&elena.handle).await.unwrap(),
            Some(removed_at)
        );
        tx.commit().await.unwrap();

        // It is remembered across a restart. The pin from before the
        // removal is not stored again, whoever serves it, and neither is
        // one made in the second of the removal or signed again by another
        // device with the record's own time.
        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let at_the_removal = pin_at(&elena, "2026-11-24T10:05:00Z");
        let just_before = pin_at(&elena, "2026-11-24T10:04:59Z");
        for (signed, pin) in [
            &(old.clone(), old_pin.clone()),
            &at_the_removal,
            &just_before,
        ] {
            let error = tx.put_contact(signed, pin).await.unwrap_err();
            assert!(
                matches!(error, StoreError::PinOlderThanRemoval),
                "{error:?}"
            );
        }
        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        // The other contact is untouched, and can be pinned as before.
        tx.put_contact(&miras, &miras_pin).await.unwrap();
        assert_eq!(tx.contacts().await.unwrap().len(), 1);

        // A pin made after the removal is one a person meant: it is stored.
        let (new, new_pin) = pin_at(&elena, "2026-11-24T10:05:01Z");
        tx.put_contact(&new, &new_pin).await.unwrap();
        assert_eq!(tx.contact(&elena.handle).await.unwrap().unwrap().pin, new);
        // The older pin still does not take its place.
        let error = tx.put_contact(&old, &old_pin).await.unwrap_err();
        assert!(
            matches!(error, StoreError::PinOlderThanRemoval),
            "{error:?}"
        );
        assert_eq!(tx.contact(&elena.handle).await.unwrap().unwrap().pin, new);
    }

    #[tokio::test]
    async fn the_removal_that_is_remembered_is_never_earlier_than_the_pin_it_removes() {
        // The clocks of two devices differ. A pin another device made with a
        // clock that runs ahead must still count as made before a removal
        // on this one.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let ahead = "2026-11-23T11:00:00Z";
        let signed = me.signed_pin_for(&elena, ahead);
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&signed, &me.pin_for(&elena, ahead))
            .await
            .unwrap();

        // By this device's clock the removal is an hour before the pin.
        let remembered = tx
            .remove_contact_and_remember(&elena.handle, time("2026-11-23T10:00:00Z"))
            .await
            .unwrap();
        assert_eq!(remembered, Some(time(ahead)));
        let error = tx
            .put_contact(&signed, &me.pin_for(&elena, ahead))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::PinOlderThanRemoval),
            "{error:?}"
        );

        // A removal never moves an earlier one back in time either: the
        // contact comes back through a later pin and is removed again by a
        // clock that was set back.
        let later = "2026-11-23T11:00:01Z";
        tx.put_contact(
            &me.signed_pin_for(&elena, later),
            &me.pin_for(&elena, later),
        )
        .await
        .unwrap();
        let remembered = tx
            .remove_contact_and_remember(&elena.handle, time("2026-11-20T00:00:00Z"))
            .await
            .unwrap();
        assert_eq!(remembered, Some(time(later)));

        // Someone who is no contact is not removed, and nothing is
        // remembered of it.
        let mira = Party::new("mira");
        assert_eq!(
            tx.remove_contact_and_remember(&mira.handle, time(later))
                .await
                .unwrap(),
            None
        );
        assert_eq!(tx.contact_removed_at(&mira.handle).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_time_of_a_removal_is_the_one_the_store_then_remembers() {
        // `contacts remove` signs a removal with this time and then removes
        // the contact with it: both carry the same second.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let ahead = "2026-11-23T11:00:00Z";
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(
            &me.signed_pin_for(&elena, ahead),
            &me.pin_for(&elena, ahead),
        )
        .await
        .unwrap();

        // Never earlier than the pin that is removed.
        let now = time("2026-11-23T10:00:00Z");
        let removed_at = tx.removal_time(&elena.handle, now).await.unwrap().unwrap();
        assert_eq!(removed_at, time(ahead));
        // Asking changes nothing.
        assert!(tx.contact(&elena.handle).await.unwrap().is_some());
        assert_eq!(tx.contact_removed_at(&elena.handle).await.unwrap(), None);
        assert_eq!(
            tx.remove_contact_and_remember(&elena.handle, removed_at)
                .await
                .unwrap(),
            Some(removed_at)
        );

        // Later than the pin: the clock's own time.
        let later = "2026-11-23T11:00:01Z";
        tx.put_contact(
            &me.signed_pin_for(&elena, later),
            &me.pin_for(&elena, later),
        )
        .await
        .unwrap();
        let now = time("2026-11-25T00:00:00Z");
        assert_eq!(
            tx.removal_time(&elena.handle, now).await.unwrap(),
            Some(now)
        );
        // Someone who is no contact has no removal to sign.
        let mira = Party::new("mira");
        assert_eq!(tx.removal_time(&mira.handle, now).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_removal_another_device_signed_drops_the_contact_and_is_remembered() {
        // Section 4: "It then drops the contact and remembers the removal,
        // as if the person had removed the contact on it."
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let mira = Party::new("mira");
        let pin_at =
            |contact: &Party, at: &str| (me.signed_pin_for(contact, at), me.pin_for(contact, at));
        let (old, old_pin) = pin_at(&elena, "2026-11-23T10:05:00Z");
        let (miras, miras_pin) = pin_at(&mira, "2026-11-23T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&old, &old_pin).await.unwrap();
        tx.put_contact(&miras, &miras_pin).await.unwrap();

        let removed_at = time("2026-11-24T10:05:00Z");
        assert!(tx.accept_removal(&elena.handle, removed_at).await.unwrap());
        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        assert_eq!(
            tx.contact_removed_at(&elena.handle).await.unwrap(),
            Some(removed_at)
        );
        // The same removal again changes nothing.
        assert!(!tx.accept_removal(&elena.handle, removed_at).await.unwrap());
        tx.commit().await.unwrap();

        // It is remembered across a restart, and the old pin does not bring
        // the contact back, nor does one made in the second of the removal.
        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        for (signed, pin) in [
            &(old.clone(), old_pin.clone()),
            &pin_at(&elena, "2026-11-24T10:05:00Z"),
        ] {
            let error = tx.put_contact(signed, pin).await.unwrap_err();
            assert!(
                matches!(error, StoreError::PinOlderThanRemoval),
                "{error:?}"
            );
        }
        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        // The other contact is untouched.
        assert_eq!(tx.contacts().await.unwrap().len(), 1);
        assert_eq!(tx.contact_removed_at(&mira.handle).await.unwrap(), None);

        // A pin whose `created_at` is later than `removed_at` counts.
        let (new, new_pin) = pin_at(&elena, "2026-11-24T10:05:01Z");
        tx.put_contact(&new, &new_pin).await.unwrap();
        assert_eq!(tx.contact(&elena.handle).await.unwrap().unwrap().pin, new);
    }

    #[tokio::test]
    async fn a_removal_is_remembered_for_a_handle_that_was_no_contact_here() {
        // This device never fetched the pin. The hub may still serve it
        // after the removal that replaced it.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let removed_at = time("2026-11-24T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.accept_removal(&elena.handle, removed_at).await.unwrap());
        assert_eq!(
            tx.contact_removed_at(&elena.handle).await.unwrap(),
            Some(removed_at)
        );
        let at = "2026-11-23T10:05:00Z";
        let error = tx
            .put_contact(&me.signed_pin_for(&elena, at), &me.pin_for(&elena, at))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::PinOlderThanRemoval),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn the_removal_that_is_remembered_never_goes_back_in_time() {
        // The hub serves an older removal of the handle again, one that a
        // later pin had replaced.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let first = time("2026-11-24T10:05:00Z");
        let second = time("2026-11-26T10:05:00Z");
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.accept_removal(&elena.handle, second).await.unwrap());
        assert!(!tx.accept_removal(&elena.handle, first).await.unwrap());
        assert_eq!(
            tx.contact_removed_at(&elena.handle).await.unwrap(),
            Some(second)
        );
        // A pin made between the two is still refused.
        let between = "2026-11-25T10:05:00Z";
        let error = tx
            .put_contact(
                &me.signed_pin_for(&elena, between),
                &me.pin_for(&elena, between),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::PinOlderThanRemoval),
            "{error:?}"
        );

        // A removal a person makes here after one from another device is
        // not earlier than that one either, whatever this device's clock says.
        let later = "2026-11-26T10:05:01Z";
        tx.put_contact(
            &me.signed_pin_for(&elena, later),
            &me.pin_for(&elena, later),
        )
        .await
        .unwrap();
        assert!(
            tx.accept_removal(&elena.handle, time("2026-11-27T00:00:00Z"))
                .await
                .unwrap()
        );
        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        tx.put_contact(
            &me.signed_pin_for(&elena, "2026-11-27T00:00:01Z"),
            &me.pin_for(&elena, "2026-11-27T00:00:01Z"),
        )
        .await
        .unwrap();
        assert_eq!(
            tx.removal_time(&elena.handle, time("2026-11-20T00:00:00Z"))
                .await
                .unwrap(),
            Some(time("2026-11-27T00:00:01Z"))
        );
    }

    #[tokio::test]
    async fn a_contact_that_is_only_forgotten_comes_back_from_its_pin() {
        // `remove_contact` is for a pin that no longer counts. It remembers
        // nothing: the same pin, served again and verified, is stored.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let at = "2026-11-23T10:05:00Z";
        let signed = me.signed_pin_for(&elena, at);
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(&signed, &me.pin_for(&elena, at))
            .await
            .unwrap();
        assert!(tx.remove_contact(&elena.handle).await.unwrap());
        assert_eq!(tx.contact_removed_at(&elena.handle).await.unwrap(), None);
        tx.put_contact(&signed, &me.pin_for(&elena, at))
            .await
            .unwrap();
        assert!(tx.contact(&elena.handle).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_remembered_removal_that_cannot_be_read_is_an_error() {
        let test = TestStore::new().await;
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("removed-contact/elena", "not a time")
            .await
            .unwrap();
        let error = tx.contact_removed_at(&elena.handle).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn removing_a_contact_keeps_the_others_and_its_device_list() {
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let mira = Party::new("mira");
        let mut tx = test.store.begin().await.unwrap();
        for contact in [&elena, &mira] {
            tx.put_contact(
                &me.signed_pin_for(contact, "2026-11-23T10:05:00Z"),
                &me.pin_for(contact, "2026-11-23T10:05:00Z"),
            )
            .await
            .unwrap();
        }
        tx.put_device_list(&elena.signed_device_list(4), &elena.device_list(4))
            .await
            .unwrap();

        assert!(tx.remove_contact(&elena.handle).await.unwrap());
        assert!(!tx.remove_contact(&elena.handle).await.unwrap());

        assert_eq!(tx.contact(&elena.handle).await.unwrap(), None);
        assert!(tx.contact(&mira.handle).await.unwrap().is_some());
        assert_eq!(tx.contacts().await.unwrap().len(), 1);
        assert_eq!(
            tx.device_list(&elena.handle)
                .await
                .unwrap()
                .unwrap()
                .highest_version,
            4,
            "the highest version seen outlives the contact"
        );
    }

    #[tokio::test]
    async fn a_stored_row_that_cannot_be_read_is_an_error() {
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(
            &me.signed_pin_for(&elena, "2026-11-23T10:05:00Z"),
            &me.pin_for(&elena, "2026-11-23T10:05:00Z"),
        )
        .await
        .unwrap();
        tx.put_device_list(&elena.signed_device_list(1), &elena.device_list(1))
            .await
            .unwrap();
        sqlx::query("UPDATE contacts SET account_pk = x'0102'")
            .execute(tx.conn.raw())
            .await
            .unwrap();
        sqlx::query("UPDATE device_lists SET sig = x'0102'")
            .execute(tx.conn.raw())
            .await
            .unwrap();

        let error = tx.contact(&elena.handle).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
        let error = tx.contacts().await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
        let error = tx.device_list(&elena.handle).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn stored_text_that_is_not_utf_8_is_an_error() {
        // SQLite stores text as it is given, valid or not.
        let test = TestStore::new().await;
        let me = Party::new("finley");
        let elena = Party::new("elena");
        let mut tx = test.store.begin().await.unwrap();
        tx.put_contact(
            &me.signed_pin_for(&elena, "2026-11-23T10:05:00Z"),
            &me.pin_for(&elena, "2026-11-23T10:05:00Z"),
        )
        .await
        .unwrap();
        sqlx::query("UPDATE contacts SET pin_signer = CAST(x'ff' AS TEXT)")
            .execute(tx.conn.raw())
            .await
            .unwrap();

        let error = tx.contact(&elena.handle).await.unwrap_err();
        assert!(
            matches!(error, StoreError::Corrupt { what: "contact" }),
            "{error:?}"
        );
        let error = tx.contacts().await.unwrap_err();
        assert!(
            matches!(error, StoreError::Corrupt { what: "contact" }),
            "{error:?}"
        );
    }

    use handoff_core::keys::SigningKey;
}
