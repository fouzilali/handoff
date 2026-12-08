//! The device account: the two private keys that make this install a device
//! (section 4, "Device").
//!
//! Both are generated on the device and never leave it. They are the only
//! copy, so the store adds them once and never replaces them.

use handoff_core::keys::SigningKey;
use handoff_core::sodium;
use handoff_session::DeviceIdentity;
use zeroize::Zeroizing;

use super::{StoreError, Tx, column, corrupt, slots};

/// The private keys of this device.
///
/// `Debug` shows the public halves only.
#[derive(Debug)]
pub struct DeviceAccount {
    /// The Ed25519 key that signs envelopes, pins and requests. Its public
    /// half is the device's `sign_pk`.
    pub signing_key: SigningKey,
    /// The libsignal identity key pair. Its public half is the device's
    /// `box_pk`.
    pub identity: DeviceIdentity,
}

impl Tx {
    /// Stores the device's keys, each sealed with the storage key.
    ///
    /// A device has one account for good. When one is stored already this
    /// fails with [`StoreError::AlreadyExists`] and the stored keys stay.
    pub async fn create_device_account(
        &mut self,
        signing_key: &SigningKey,
        identity: &DeviceIdentity,
    ) -> Result<(), StoreError> {
        let sign_seed = self.seal(slots::SIGN_SEED, signing_key.seed().as_slice());
        let sealed_identity = self.seal(slots::IDENTITY, &identity.to_bytes());
        let added = sqlx::query(
            "INSERT INTO device_account (id, sign_seed, identity) VALUES (1, $1, $2) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(sign_seed)
        .bind(sealed_identity)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(StoreError::AlreadyExists {
                what: "a device account",
            });
        }
        Ok(())
    }

    /// The device's keys, or `None` when this device has no account yet.
    ///
    /// A stored account that cannot be opened is an error, never `None`: a
    /// caller must not take a damaged store for a device that has not signed
    /// in and make new keys over the old ones.
    pub async fn device_account(&mut self) -> Result<Option<DeviceAccount>, StoreError> {
        let row = sqlx::query("SELECT sign_seed, identity FROM device_account WHERE id = 1")
            .fetch_optional(self.conn.get()?)
            .await?;
        let Some(row) = row else { return Ok(None) };
        let sign_seed: Vec<u8> = column(&row, "sign_seed", "signing key")?;
        let sealed_identity: Vec<u8> = column(&row, "identity", "identity key")?;

        let seed = self.unseal(slots::SIGN_SEED, &sign_seed, "signing key")?;
        if seed.len() != sodium::SIGN_SEED_LEN {
            return Err(corrupt("signing key"));
        }
        let mut seed_array = Zeroizing::new([0u8; sodium::SIGN_SEED_LEN]);
        seed_array.copy_from_slice(&seed);

        let identity_bytes = self.unseal(slots::IDENTITY, &sealed_identity, "identity key")?;
        let identity =
            DeviceIdentity::from_bytes(&identity_bytes).map_err(|_| corrupt("identity key"))?;

        Ok(Some(DeviceAccount {
            signing_key: SigningKey::from_seed(&seed_array),
            identity,
        }))
    }
}

#[cfg(test)]
mod tests {
    use handoff_core::keys::SignContext;
    use sqlx::Row;

    use super::super::testing::*;
    use super::*;

    #[tokio::test]
    async fn there_is_no_account_before_one_is_created() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.device_account().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_account_comes_back_with_both_keys_after_a_restart() {
        let test = TestStore::new().await;
        let signing_key = SigningKey::generate();
        let identity = DeviceIdentity::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&signing_key, &identity)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        let account = tx.device_account().await.unwrap().unwrap();

        // The signing key is the same key: what it signs verifies under the
        // public key of the original.
        assert_eq!(
            account.signing_key.verifying_key(),
            signing_key.verifying_key()
        );
        let signature = account.signing_key.sign(SignContext::Request, b"proof");
        signing_key
            .verifying_key()
            .verify(SignContext::Request, b"proof", &signature)
            .unwrap();
        assert_eq!(*account.signing_key.seed(), *signing_key.seed());

        // The identity is the same pair, private half included.
        assert_eq!(account.identity.public_key(), identity.public_key());
        assert_eq!(*account.identity.to_bytes(), *identity.to_bytes());
    }

    #[tokio::test]
    async fn a_second_account_is_refused_and_the_first_one_stays() {
        let test = TestStore::new().await;
        let first = SigningKey::generate();
        let identity = DeviceIdentity::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&first, &identity).await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        let error = tx
            .create_device_account(&SigningKey::generate(), &DeviceIdentity::generate())
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::AlreadyExists { .. }),
            "{error:?}"
        );
        // Also when the same keys are offered again.
        assert!(tx.create_device_account(&first, &identity).await.is_err());
        tx.commit().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        let account = tx.device_account().await.unwrap().unwrap();
        assert_eq!(account.signing_key.verifying_key(), first.verifying_key());
        assert_eq!(account.identity.public_key(), identity.public_key());
    }

    #[tokio::test]
    async fn an_account_that_was_not_committed_is_not_there() {
        let test = TestStore::new().await;
        {
            let mut tx = test.store.begin().await.unwrap();
            tx.create_device_account(&SigningKey::generate(), &DeviceIdentity::generate())
                .await
                .unwrap();
        }
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.device_account().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn each_key_is_sealed_for_its_own_slot() {
        let test = TestStore::new().await;
        let signing_key = SigningKey::generate();
        let identity = DeviceIdentity::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&signing_key, &identity)
            .await
            .unwrap();

        let row = sqlx::query("SELECT sign_seed, identity FROM device_account")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        let sealed_seed: Vec<u8> = row.get("sign_seed");
        let sealed_identity: Vec<u8> = row.get("identity");
        assert_eq!(
            tx.key
                .open("account/sign-seed", &sealed_seed)
                .unwrap()
                .as_slice(),
            signing_key.seed().as_slice()
        );
        assert_eq!(
            tx.key
                .open("account/identity", &sealed_identity)
                .unwrap()
                .as_slice(),
            identity.to_bytes().as_slice()
        );
    }

    #[tokio::test]
    async fn keys_swapped_between_the_two_slots_do_not_open() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&SigningKey::generate(), &DeviceIdentity::generate())
            .await
            .unwrap();
        sqlx::query(
            "UPDATE device_account SET sign_seed = identity, identity = sign_seed WHERE id = 1",
        )
        .execute(tx.conn.raw())
        .await
        .unwrap();

        let error = tx.device_account().await.unwrap_err();
        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn a_tampered_account_is_an_error_and_never_no_account() {
        for column in ["sign_seed", "identity"] {
            let test = TestStore::new().await;
            let mut tx = test.store.begin().await.unwrap();
            tx.create_device_account(&SigningKey::generate(), &DeviceIdentity::generate())
                .await
                .unwrap();
            let row = sqlx::query("SELECT sign_seed, identity FROM device_account")
                .fetch_one(tx.conn.raw())
                .await
                .unwrap();
            let mut sealed: Vec<u8> = row.get(column);
            let last = sealed.len() - 1;
            sealed[last] ^= 1;
            let update = if column == "sign_seed" {
                "UPDATE device_account SET sign_seed = $1"
            } else {
                "UPDATE device_account SET identity = $1"
            };
            sqlx::query(update)
                .bind(sealed)
                .execute(tx.conn.raw())
                .await
                .unwrap();

            let error = tx.device_account().await.unwrap_err();
            assert!(
                matches!(error, StoreError::Unsealable { .. }),
                "{column}: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_sealed_value_that_is_not_a_key_is_reported_as_corrupt() {
        // Properly sealed for the right slot, but not what the slot holds.
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&SigningKey::generate(), &DeviceIdentity::generate())
            .await
            .unwrap();
        let short_seed = tx.key.seal("account/sign-seed", &[7u8; 31]);
        sqlx::query("UPDATE device_account SET sign_seed = $1")
            .bind(short_seed)
            .execute(tx.conn.raw())
            .await
            .unwrap();
        let error = tx.device_account().await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("7, 7"), "{shown}");
    }

    #[tokio::test]
    async fn the_account_is_not_in_store_db_in_the_clear() {
        let test = TestStore::new().await;
        let signing_key = SigningKey::generate();
        let identity = DeviceIdentity::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.create_device_account(&signing_key, &identity)
            .await
            .unwrap();
        tx.set_meta("marker", "a value that is stored in the clear")
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let file = store_files(&test.home);
        assert!(
            contains(&file, b"a value that is stored in the clear"),
            "the scan reads the file the store wrote"
        );
        assert!(!contains(&file, signing_key.seed().as_slice()));
        let pair = identity.to_bytes();
        assert!(!contains(&file, &pair));
        // The private half is the last 32 bytes of libsignal's serialisation
        // of the pair, after the 33-byte public key.
        assert!(pair.len() >= 33 + 32);
        assert!(!contains(&file, &pair[pair.len() - 32..]));
    }

    #[tokio::test]
    async fn req_01_debug_output_of_the_account_shows_no_private_key() {
        let signing_key = SigningKey::generate();
        let identity = DeviceIdentity::generate();
        let account = DeviceAccount {
            signing_key: SigningKey::from_seed(&signing_key.seed()),
            identity: DeviceIdentity::from_bytes(&identity.to_bytes()).unwrap(),
        };
        let shown = format!("{account:?}");
        let seed = signing_key.seed();
        assert!(!shown.contains(&handoff_core::encoding::b64_encode(seed.as_slice())));
        assert!(!shown.contains(&handoff_core::encoding::hex_encode(seed.as_slice())));
        let pair = identity.to_bytes();
        let private = &pair[pair.len() - 32..];
        assert!(!shown.contains(&handoff_core::encoding::b64_encode(private)));
        assert!(!shown.contains(&handoff_core::encoding::hex_encode(private)));
        assert!(!shown.contains(&format!("{}, {}", seed[0], seed[1])));
        let _ = Zeroizing::new(shown);
    }
}
