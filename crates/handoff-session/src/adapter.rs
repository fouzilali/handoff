//! libsignal's store traits, implemented over a [`RatchetStore`].
//!
//! libsignal declares its stores as async traits. The store behind them here
//! is synchronous, so none of these futures ever waits, and [`block_on`] runs
//! a libsignal call to its end with a single poll.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use handoff_core::encoding::b64_encode;
use libsignal_protocol::{
    CiphertextMessageType, Direction, GenericSignedPreKey, IdentityChange, IdentityKey,
    IdentityKeyPair, IdentityKeyStore, KyberPreKeyId, KyberPreKeyRecord, KyberPreKeyStore,
    PreKeyId, PreKeyRecord, PreKeyStore, ProtocolAddress, PublicKey, SessionRecord, SessionStore,
    SignalProtocolError, SignedPreKeyId, SignedPreKeyRecord, SignedPreKeyStore,
};
use zeroize::Zeroizing;

use crate::error::{SessionError, StoreError};
use crate::store::{RatchetStore, RecordKind};

/// The registration id every device reports to libsignal.
///
/// Signal's servers use registration ids to notice a reinstalled client.
/// libsignal itself only copies the number into session records and pre-key
/// messages and never uses it in a key derivation or a check. A handoff device
/// is already named by its account, its device id and its identity key, so one
/// constant serves all of them and nothing about it goes into our own wire
/// format.
pub(crate) const REGISTRATION_ID: u32 = 1;

/// Runs a future that never waits. Returns `None` if it did wait, which the
/// stores in this module rule out.
pub(crate) fn block_on<F: Future>(future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

/// The caller's store, shared by the adapters libsignal borrows at once.
pub(crate) struct Backing<'a> {
    store: RefCell<&'a mut dyn RatchetStore>,
    /// The first storage failure of this operation. libsignal's error type
    /// cannot carry ours, so it is kept here and reported by [`Backing::finish`].
    failure: RefCell<Option<StoreError>>,
    /// Set when a last-resort pre-key is offered again with a base key it was
    /// already used with: the pre-key message is a replay.
    replayed: Cell<bool>,
}

impl<'a> Backing<'a> {
    pub(crate) fn new(store: &'a mut dyn RatchetStore) -> Self {
        Self {
            store: RefCell::new(store),
            failure: RefCell::new(None),
            replayed: Cell::new(false),
        }
    }

    /// Turns the result of one libsignal call into ours. A storage failure
    /// wins over whatever libsignal made of it, and a detected replay is
    /// reported as a duplicate.
    pub(crate) fn finish<T>(
        &self,
        polled: Option<Result<T, SignalProtocolError>>,
        map: impl FnOnce(SignalProtocolError) -> SessionError,
    ) -> Result<T, SessionError> {
        if let Some(failure) = self.failure.borrow_mut().take() {
            return Err(SessionError::Store(failure));
        }
        match polled {
            None => Err(SessionError::Decrypt("libsignal did not finish".to_owned())),
            Some(Ok(value)) => Ok(value),
            Some(Err(_)) if self.replayed.get() => Err(SessionError::Duplicate),
            Some(Err(error)) => Err(map(error)),
        }
    }

    fn failed(&self, error: StoreError) -> SignalProtocolError {
        self.failure.borrow_mut().get_or_insert(error);
        SignalProtocolError::InvalidState("ratchet store", "storage failed".to_owned())
    }

    fn load(
        &self,
        kind: RecordKind,
        key: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, SignalProtocolError> {
        let loaded = self.store.borrow().load(kind, key);
        loaded
            .map(|value| value.map(Zeroizing::new))
            .map_err(|error| self.failed(error))
    }

    fn store(&self, kind: RecordKind, key: &str, value: &[u8]) -> Result<(), SignalProtocolError> {
        let stored = self.store.borrow_mut().store(kind, key, value);
        stored.map_err(|error| self.failed(error))
    }

    fn remove(&self, kind: RecordKind, key: &str) -> Result<(), SignalProtocolError> {
        let removed = self.store.borrow_mut().remove(kind, key);
        removed.map_err(|error| self.failed(error))
    }
}

/// Session records, keyed by the name of the remote peer, which is the name
/// in its libsignal address: `<handle>/<device id>`.
pub(crate) struct Sessions<'a, 'b>(pub(crate) &'b Backing<'a>);

#[async_trait(?Send)]
impl SessionStore for Sessions<'_, '_> {
    async fn load_session(
        &self,
        address: &ProtocolAddress,
    ) -> Result<Option<SessionRecord>, SignalProtocolError> {
        let Some(bytes) = self.0.load(RecordKind::Session, address.name())? else {
            return Ok(None);
        };
        // A record that cannot be read is treated as no record. The device then
        // answers "no session", the sender re-keys it (section 6, "Broken
        // sessions"), and the next pre-key message replaces the record. Failing
        // here instead would leave the session broken for good.
        Ok(SessionRecord::deserialize(&bytes).ok())
    }

    async fn store_session(
        &mut self,
        address: &ProtocolAddress,
        record: &SessionRecord,
    ) -> Result<(), SignalProtocolError> {
        let bytes = Zeroizing::new(record.serialize()?);
        self.0.store(RecordKind::Session, address.name(), &bytes)
    }
}

/// One-time elliptic-curve pre-keys.
pub(crate) struct PreKeys<'a, 'b>(pub(crate) &'b Backing<'a>);

#[async_trait(?Send)]
impl PreKeyStore for PreKeys<'_, '_> {
    async fn get_pre_key(&self, prekey_id: PreKeyId) -> Result<PreKeyRecord, SignalProtocolError> {
        let key = u32::from(prekey_id).to_string();
        match self.0.load(RecordKind::PreKey, &key)? {
            Some(bytes) => PreKeyRecord::deserialize(&bytes),
            None => Err(SignalProtocolError::InvalidPreKeyId),
        }
    }

    async fn save_pre_key(
        &mut self,
        prekey_id: PreKeyId,
        record: &PreKeyRecord,
    ) -> Result<(), SignalProtocolError> {
        let bytes = Zeroizing::new(record.serialize()?);
        self.0.store(
            RecordKind::PreKey,
            &u32::from(prekey_id).to_string(),
            &bytes,
        )
    }

    async fn remove_pre_key(&mut self, prekey_id: PreKeyId) -> Result<(), SignalProtocolError> {
        self.0
            .remove(RecordKind::PreKey, &u32::from(prekey_id).to_string())
    }
}

/// Signed pre-keys.
pub(crate) struct SignedPreKeys<'a, 'b>(pub(crate) &'b Backing<'a>);

#[async_trait(?Send)]
impl SignedPreKeyStore for SignedPreKeys<'_, '_> {
    async fn get_signed_pre_key(
        &self,
        signed_prekey_id: SignedPreKeyId,
    ) -> Result<SignedPreKeyRecord, SignalProtocolError> {
        let key = u32::from(signed_prekey_id).to_string();
        match self.0.load(RecordKind::SignedPreKey, &key)? {
            Some(bytes) => SignedPreKeyRecord::deserialize(&bytes),
            None => Err(SignalProtocolError::InvalidSignedPreKeyId),
        }
    }

    async fn save_signed_pre_key(
        &mut self,
        signed_prekey_id: SignedPreKeyId,
        record: &SignedPreKeyRecord,
    ) -> Result<(), SignalProtocolError> {
        let bytes = Zeroizing::new(record.serialize()?);
        let key = u32::from(signed_prekey_id).to_string();
        self.0.store(RecordKind::SignedPreKey, &key, &bytes)
    }
}

/// Post-quantum pre-keys: the one-time ones and the last-resort ones.
pub(crate) struct KyberPreKeys<'a, 'b>(pub(crate) &'b Backing<'a>);

#[async_trait(?Send)]
impl KyberPreKeyStore for KyberPreKeys<'_, '_> {
    async fn get_kyber_pre_key(
        &self,
        kyber_prekey_id: KyberPreKeyId,
    ) -> Result<KyberPreKeyRecord, SignalProtocolError> {
        let key = u32::from(kyber_prekey_id).to_string();
        if let Some(bytes) = self.0.load(RecordKind::KyberPreKey, &key)? {
            return KyberPreKeyRecord::deserialize(&bytes);
        }
        match self.0.load(RecordKind::LastResortKyberPreKey, &key)? {
            Some(bytes) => KyberPreKeyRecord::deserialize(&bytes),
            None => Err(SignalProtocolError::InvalidKyberPreKeyId),
        }
    }

    /// libsignal never calls this while encrypting or decrypting. Pre-keys are
    /// written by `generate_prekeys`, which knows which kind each one is.
    async fn save_kyber_pre_key(
        &mut self,
        kyber_prekey_id: KyberPreKeyId,
        record: &KyberPreKeyRecord,
    ) -> Result<(), SignalProtocolError> {
        let bytes = Zeroizing::new(record.serialize()?);
        let key = u32::from(kyber_prekey_id).to_string();
        self.0.store(RecordKind::KyberPreKey, &key, &bytes)
    }

    /// libsignal's contract: delete a one-time key once it is used. Keep a
    /// last-resort key, but refuse it when it comes back with the same signed
    /// pre-key and base key, because that is the same pre-key message again.
    async fn mark_kyber_pre_key_used(
        &mut self,
        kyber_prekey_id: KyberPreKeyId,
        ec_prekey_id: SignedPreKeyId,
        base_key: &PublicKey,
    ) -> Result<(), SignalProtocolError> {
        let key = u32::from(kyber_prekey_id).to_string();
        if self.0.load(RecordKind::KyberPreKey, &key)?.is_some() {
            return self.0.remove(RecordKind::KyberPreKey, &key);
        }
        if self
            .0
            .load(RecordKind::LastResortKyberPreKey, &key)?
            .is_none()
        {
            return Err(SignalProtocolError::InvalidKyberPreKeyId);
        }
        let marker = used_last_resort_key(
            kyber_prekey_id.into(),
            ec_prekey_id.into(),
            &base_key.serialize(),
        );
        if self.0.load(RecordKind::UsedLastResort, &marker)?.is_some() {
            self.0.replayed.set(true);
            return Err(SignalProtocolError::InvalidMessage(
                CiphertextMessageType::PreKey,
                "reused base key".to_owned(),
            ));
        }
        self.0.store(RecordKind::UsedLastResort, &marker, &[])
    }
}

/// The key of the note that a last-resort key was used with one base key:
/// the Kyber pre-key id, the signed pre-key id and the base key, with dots
/// between them.
pub(crate) fn used_last_resort_key(kyber_id: u32, signed_id: u32, base_key: &[u8]) -> String {
    format!("{kyber_id}.{signed_id}.{}", b64_encode(base_key))
}

/// The Kyber pre-key id a used-last-resort note belongs to.
pub(crate) fn used_last_resort_kyber_id(key: &str) -> Option<u32> {
    key.split('.').next()?.parse().ok()
}

/// Identity keys: ours, and the one key trusted for the remote device.
///
/// Trust never comes from what libsignal saw before. The caller supplies the
/// `box_pk` of the remote device from its account's verified device list, and
/// only that key is accepted, and only for that device of that account, in
/// both directions (section 6, "Sender check").
pub(crate) struct Identities {
    pair: IdentityKeyPair,
    remote: ProtocolAddress,
    trusted: IdentityKey,
}

impl Identities {
    pub(crate) fn new(
        pair: &IdentityKeyPair,
        remote: ProtocolAddress,
        trusted: IdentityKey,
    ) -> Self {
        Self {
            pair: *pair,
            remote,
            trusted,
        }
    }
}

#[async_trait(?Send)]
impl IdentityKeyStore for Identities {
    async fn get_identity_key_pair(&self) -> Result<IdentityKeyPair, SignalProtocolError> {
        Ok(self.pair)
    }

    async fn get_local_registration_id(&self) -> Result<u32, SignalProtocolError> {
        Ok(REGISTRATION_ID)
    }

    /// Nothing is saved: the verified device list is the only record of who
    /// holds which identity key.
    async fn save_identity(
        &mut self,
        _address: &ProtocolAddress,
        _identity: &IdentityKey,
    ) -> Result<IdentityChange, SignalProtocolError> {
        Ok(IdentityChange::NewOrUnchanged)
    }

    async fn is_trusted_identity(
        &self,
        address: &ProtocolAddress,
        identity: &IdentityKey,
        _direction: Direction,
    ) -> Result<bool, SignalProtocolError> {
        Ok(*address == self.remote && *identity == self.trusted)
    }

    async fn get_identity(
        &self,
        address: &ProtocolAddress,
    ) -> Result<Option<IdentityKey>, SignalProtocolError> {
        Ok((*address == self.remote).then_some(self.trusted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_returns_the_output_of_a_future_that_never_waits() {
        assert_eq!(block_on(async { 7 }), Some(7));
    }

    #[test]
    fn block_on_reports_a_future_that_waits() {
        assert_eq!(block_on(std::future::pending::<u8>()), None);
    }

    #[test]
    fn used_last_resort_keys_name_all_three_parts_and_give_back_the_kyber_id() {
        let key = used_last_resort_key(12, 7, &[0xfb, 0xff]);
        assert_eq!(key, "12.7.-_8");
        assert_eq!(used_last_resort_kyber_id(&key), Some(12));
        assert_eq!(used_last_resort_kyber_id("x.7.-_8"), None);
        assert_ne!(key, used_last_resort_key(12, 8, &[0xfb, 0xff]));
        assert_ne!(key, used_last_resort_key(12, 7, &[0xfb, 0xfe]));
    }
}
