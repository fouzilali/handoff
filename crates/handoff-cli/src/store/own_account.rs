//! The public key of the account this device belongs to: the pin for the own
//! account (section 4, "Device list").
//!
//! A device accepts a device list only if its signature verifies against the
//! pinned account public key. For a contact that key comes from an invite.
//! For the own account the device learns it once, when it is set up: it is
//! the public half of the account key that signed the list this device was
//! first put on. It is kept here, and never replaced by another key.
//!
//! A device also keeps every version of its own account's list that it has
//! accepted (section 4). When the hub serves an older version than the device
//! holds, as after the hub was restored from an older copy of its database,
//! the device publishes the later ones again. They are kept here as they were
//! signed, and verified again before they are used.

use handoff_core::devicelist::{DeviceList, SignedDeviceList};
use handoff_core::keys::VerifyingKey;

use super::contacts::signature;
use super::{StoreError, Tx, column, corrupt};

impl Tx {
    /// Remembers `account_pk` as the public key of this device's account.
    ///
    /// It is set once. Setting the same key again changes nothing. Another
    /// key is refused with [`StoreError::AlreadyExists`], and the stored one
    /// stays: a device belongs to one account for good.
    pub async fn set_own_account_pk(
        &mut self,
        account_pk: &VerifyingKey,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO own_account (id, account_pk) VALUES (1, $1) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(account_pk.as_bytes().as_slice())
        .execute(self.conn.get()?)
        .await?;
        // Whatever the statement did, the key the store now holds has to be
        // this one. A public key is no secret, so it is compared as it is.
        match self.own_account_pk().await? {
            Some(stored) if stored == *account_pk => Ok(()),
            _ => Err(StoreError::AlreadyExists {
                what: "the key of another account",
            }),
        }
    }

    /// The public key of this device's account, or `None` when setup has not
    /// got that far yet.
    ///
    /// The own account's device lists are verified against it. A stored key
    /// that cannot be read is an error, never `None`.
    pub async fn own_account_pk(&mut self) -> Result<Option<VerifyingKey>, StoreError> {
        let what = "account key";
        let row = sqlx::query("SELECT account_pk FROM own_account WHERE id = 1")
            .fetch_optional(self.conn.get()?)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let bytes: Vec<u8> = column(&row, "account_pk", what)?;
        let bytes = bytes.as_slice().try_into().map_err(|_| corrupt(what))?;
        Ok(Some(VerifyingKey::from_bytes(bytes)))
    }
}

impl Tx {
    /// Keeps a version of the own account's device list that this device
    /// accepted: `signed` as it was received, and `verified` what verifying
    /// it gave (section 4).
    ///
    /// Each version is kept once. The same list again changes nothing.
    /// Another list with a version that is kept already is refused with
    /// [`StoreError::OtherDeviceListOfThatVersion`], and the kept one stays:
    /// two lists with one version mean that the hub lied or that the account
    /// key was misused.
    pub async fn keep_own_device_list(
        &mut self,
        signed: &SignedDeviceList,
        verified: &DeviceList,
    ) -> Result<(), StoreError> {
        let version = i64::try_from(verified.version).map_err(|_| StoreError::OutOfRange {
            what: "the device list version",
        })?;
        sqlx::query(
            "INSERT INTO own_device_lists (version, list, sig) VALUES ($1, $2, $3) \
             ON CONFLICT (version) DO NOTHING",
        )
        .bind(version)
        .bind(signed.list.as_slice())
        .bind(signed.sig.as_bytes().as_slice())
        .execute(self.conn.get()?)
        .await?;
        // Whatever the statement did, the version kept now has to be this
        // list, byte for byte.
        let same: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM own_device_lists WHERE version = $1 AND list = $2 AND sig = $3",
        )
        .bind(version)
        .bind(signed.list.as_slice())
        .bind(signed.sig.as_bytes().as_slice())
        .fetch_one(self.conn.get()?)
        .await?;
        if same == 1 {
            Ok(())
        } else {
            Err(StoreError::OtherDeviceListOfThatVersion)
        }
    }

    /// The kept versions of the own account's device list that are later
    /// than `version`, oldest first, as they were signed. Verify each before
    /// reading it.
    pub async fn own_device_lists_after(
        &mut self,
        version: u64,
    ) -> Result<Vec<SignedDeviceList>, StoreError> {
        let what = "own device list";
        // No kept version is above what fits the column.
        let Ok(version) = i64::try_from(version) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            "SELECT list, sig FROM own_device_lists WHERE version > $1 ORDER BY version",
        )
        .bind(version)
        .fetch_all(self.conn.get()?)
        .await?;
        rows.iter()
            .map(|row| {
                let sig: Vec<u8> = column(row, "sig", what)?;
                Ok(SignedDeviceList {
                    list: column(row, "list", what)?,
                    sig: signature(&sig, what)?,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use handoff_core::devicelist::{DeviceList, SignedDeviceList};
    use handoff_core::keys::SigningKey;

    use super::super::testing::*;
    use super::*;

    fn key() -> VerifyingKey {
        SigningKey::generate().verifying_key()
    }

    #[tokio::test]
    async fn there_is_no_account_key_before_one_is_set() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_account_key_comes_back_after_a_restart() {
        let test = TestStore::new().await;
        let account_pk = key();
        let mut tx = test.store.begin().await.unwrap();
        tx.set_own_account_pk(&account_pk).await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), Some(account_pk));
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), Some(account_pk));
    }

    #[tokio::test]
    async fn setting_the_same_key_again_changes_nothing() {
        let test = TestStore::new().await;
        let account_pk = key();
        let mut tx = test.store.begin().await.unwrap();
        tx.set_own_account_pk(&account_pk).await.unwrap();
        tx.commit().await.unwrap();
        let before = dump(&test.store).await;

        let mut tx = test.store.begin().await.unwrap();
        tx.set_own_account_pk(&account_pk).await.unwrap();
        tx.set_own_account_pk(&account_pk).await.unwrap();
        tx.commit().await.unwrap();

        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn another_key_is_refused_and_the_first_one_stays() {
        let test = TestStore::new().await;
        let first = key();
        let mut tx = test.store.begin().await.unwrap();
        tx.set_own_account_pk(&first).await.unwrap();
        tx.commit().await.unwrap();
        let before = dump(&test.store).await;

        let mut tx = test.store.begin().await.unwrap();
        let error = tx.set_own_account_pk(&key()).await.unwrap_err();
        assert!(
            matches!(error, StoreError::AlreadyExists { .. }),
            "{error:?}"
        );
        // The transaction goes on after the refusal, and keeps the first key.
        assert_eq!(tx.own_account_pk().await.unwrap(), Some(first));
        tx.set_meta("cursor", "41").await.unwrap();
        tx.remove_meta("cursor").await.unwrap();
        tx.commit().await.unwrap();

        assert_eq!(dump(&test.store).await, before);
        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), Some(first));
    }

    #[tokio::test]
    async fn a_key_that_was_not_committed_is_not_there() {
        let test = TestStore::new().await;
        {
            let mut tx = test.store.begin().await.unwrap();
            tx.set_own_account_pk(&key()).await.unwrap();
        }
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), None);
        // Nothing was kept, so another key can still be the first.
        let account_pk = key();
        tx.set_own_account_pk(&account_pk).await.unwrap();
        assert_eq!(tx.own_account_pk().await.unwrap(), Some(account_pk));
    }

    #[tokio::test]
    async fn a_stored_key_that_cannot_be_read_is_an_error_and_never_no_key() {
        // A caller must not take a damaged store for a device that has no
        // account yet, and pin another key in its place.
        for damaged in ["x'0102'", "x''", "zeroblob(33)"] {
            let test = TestStore::new().await;
            let mut tx = test.store.begin().await.unwrap();
            tx.set_own_account_pk(&key()).await.unwrap();
            let update = match damaged {
                "x'0102'" => "UPDATE own_account SET account_pk = x'0102'",
                "x''" => "UPDATE own_account SET account_pk = x''",
                _ => "UPDATE own_account SET account_pk = zeroblob(33)",
            };
            sqlx::query(update).execute(tx.conn.raw()).await.unwrap();

            let error = tx.own_account_pk().await.unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::Corrupt {
                        what: "account key"
                    }
                ),
                "{damaged}: {error:?}"
            );
            let error = tx.set_own_account_pk(&key()).await.unwrap_err();
            assert!(
                matches!(error, StoreError::Corrupt { .. }),
                "{damaged}: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_account_key_is_the_public_half_and_is_stored_as_its_32_bytes() {
        use sqlx::Row;

        let test = TestStore::new().await;
        let account_key = SigningKey::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.set_own_account_pk(&account_key.verifying_key())
            .await
            .unwrap();
        let rows = sqlx::query("SELECT id, account_pk FROM own_account")
            .fetch_all(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let stored: Vec<u8> = rows[0].get("account_pk");
        assert_eq!(stored, account_key.verifying_key().as_bytes());
        tx.commit().await.unwrap();

        // The private half is nowhere in the file.
        let file = store_files(&test.home);
        assert!(contains(&file, account_key.verifying_key().as_bytes()));
        assert!(!contains(&file, account_key.seed().as_slice()));
    }

    // ----- Every version of the own account's list (section 4) -----

    /// Version 1 to `last` of one account's list, each naming the one before.
    fn chain_of(party: &Party, last: u64) -> Vec<(SignedDeviceList, DeviceList)> {
        let mut chain: Vec<(SignedDeviceList, DeviceList)> = Vec::new();
        for version in 1..=last {
            let list = match chain.last() {
                None => party.device_list(1),
                Some((signed, list)) => list
                    .next(signed, list.devices.clone(), list.issued_at)
                    .unwrap(),
            };
            assert_eq!(list.version, version);
            chain.push((list.sign(&party.account_key).unwrap(), list));
        }
        chain
    }

    #[tokio::test]
    async fn the_versions_of_the_own_list_come_back_in_order_as_the_exact_signed_bytes() {
        let test = TestStore::new().await;
        let finley = Party::new("finley");
        let chain = chain_of(&finley, 4);
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.own_device_lists_after(0).await.unwrap(), []);
        // Kept out of order: the store gives them back by version.
        for index in [1, 0, 3, 2] {
            let (signed, list) = &chain[index];
            tx.keep_own_device_list(signed, list).await.unwrap();
        }
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let all: Vec<SignedDeviceList> = chain.iter().map(|(signed, _)| signed.clone()).collect();
        assert_eq!(tx.own_device_lists_after(0).await.unwrap(), all);
        assert_eq!(tx.own_device_lists_after(2).await.unwrap(), all[2..]);
        assert_eq!(tx.own_device_lists_after(4).await.unwrap(), []);
        assert_eq!(tx.own_device_lists_after(u64::MAX).await.unwrap(), []);
        // Each still verifies under the account key: nothing was re-encoded.
        for signed in tx.own_device_lists_after(0).await.unwrap() {
            signed
                .verify(&finley.handle, &finley.account_key.verifying_key())
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_version_kept_again_changes_nothing_and_another_list_of_it_is_refused() {
        let test = TestStore::new().await;
        let finley = Party::new("finley");
        let chain = chain_of(&finley, 2);
        let mut tx = test.store.begin().await.unwrap();
        for (signed, list) in &chain {
            tx.keep_own_device_list(signed, list).await.unwrap();
        }
        tx.commit().await.unwrap();
        let before = dump(&test.store).await;

        let mut tx = test.store.begin().await.unwrap();
        let (signed, list) = &chain[1];
        tx.keep_own_device_list(signed, list).await.unwrap();
        // Another list with version 2, signed by the account key: the first
        // one stays, byte for byte.
        let mut other = list.clone();
        other.devices[0].name = "another name".to_owned();
        let error = tx
            .keep_own_device_list(&other.sign(&finley.account_key).unwrap(), &other)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::OtherDeviceListOfThatVersion),
            "{error:?}"
        );
        tx.commit().await.unwrap();
        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn a_kept_version_that_cannot_be_read_is_an_error() {
        let test = TestStore::new().await;
        let finley = Party::new("finley");
        let (signed, list) = &chain_of(&finley, 1)[0];
        let mut tx = test.store.begin().await.unwrap();
        tx.keep_own_device_list(signed, list).await.unwrap();
        sqlx::query("UPDATE own_device_lists SET sig = x'0102'")
            .execute(tx.conn.raw())
            .await
            .unwrap();
        let error = tx.own_device_lists_after(0).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
    }
}
