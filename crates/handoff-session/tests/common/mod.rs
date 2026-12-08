//! Helpers shared by the integration tests: in-memory devices.

#![allow(dead_code)]

use handoff_core::ids::{DeviceId, Handle};
use handoff_session::{
    DeviceIdentity, GeneratedPreKeys, MemoryStore, Peer, PreKeyBundle, RatchetMessage,
    SessionError, decrypt, encrypt, generate_prekeys,
};
use zeroize::Zeroizing;

/// 2026-11-23T10:15:00Z in milliseconds.
pub const NOW: u64 = 1_795_428_900_000;

/// One device with its account's handle, its identity and its ratchet store,
/// all in memory.
pub struct Device {
    pub account: Handle,
    pub id: DeviceId,
    pub identity: DeviceIdentity,
    pub store: MemoryStore,
}

/// What another device needs to know to reach a device: its account's handle,
/// its id and its `box_pk`, as a verified device list gives them.
#[derive(Clone)]
pub struct Contact {
    pub account: Handle,
    pub id: DeviceId,
    pub box_pk: Vec<u8>,
}

impl Device {
    /// A device with a random id, on an account of its own with a random
    /// handle.
    pub fn new() -> Self {
        // The 12 random characters of a device id also make a valid handle.
        let random = DeviceId::generate();
        let handle = format!("acct-{}", &random.as_str()["dev_".len()..]);
        Self::with(Handle::parse(&handle).unwrap(), DeviceId::generate())
    }

    /// A device with this handle and this device id.
    pub fn named(account: &str, id: &str) -> Self {
        Self::with(
            Handle::parse(account).unwrap(),
            DeviceId::parse(id).unwrap(),
        )
    }

    fn with(account: Handle, id: DeviceId) -> Self {
        Self {
            account,
            id,
            identity: DeviceIdentity::generate(),
            store: MemoryStore::new(),
        }
    }

    pub fn contact(&self) -> Contact {
        Contact {
            account: self.account.clone(),
            id: self.id.clone(),
            box_pk: self.identity.public_key(),
        }
    }

    /// This device as one end of a session.
    pub fn peer(&self) -> Peer<'_> {
        Peer {
            account: &self.account,
            device: &self.id,
        }
    }

    /// Generates one upload of pre-keys, as section 6 "Pre-keys" describes.
    pub fn publish(&mut self, one_time: usize) -> GeneratedPreKeys {
        generate_prekeys(&self.identity, &mut self.store, one_time, NOW).unwrap()
    }

    pub fn send(
        &mut self,
        to: &Contact,
        bundle: Option<&PreKeyBundle>,
        plaintext: &[u8],
    ) -> Result<RatchetMessage, SessionError> {
        self.send_at(to, bundle, plaintext, NOW)
    }

    /// Like [`Device::send`], with the clock at `now_unix_millis`.
    pub fn send_at(
        &mut self,
        to: &Contact,
        bundle: Option<&PreKeyBundle>,
        plaintext: &[u8],
        now_unix_millis: u64,
    ) -> Result<RatchetMessage, SessionError> {
        encrypt(
            &self.identity,
            Peer {
                account: &self.account,
                device: &self.id,
            },
            to.peer(),
            &to.box_pk,
            bundle,
            plaintext,
            &mut self.store,
            now_unix_millis,
        )
    }

    pub fn receive(
        &mut self,
        from: &Contact,
        message: &RatchetMessage,
    ) -> Result<Zeroizing<Vec<u8>>, SessionError> {
        decrypt(
            &self.identity,
            Peer {
                account: &self.account,
                device: &self.id,
            },
            from.peer(),
            &from.box_pk,
            message,
            &mut self.store,
        )
    }
}

impl Contact {
    /// The device this contact names, as one end of a session.
    pub fn peer(&self) -> Peer<'_> {
        Peer {
            account: &self.account,
            device: &self.id,
        }
    }
}

/// The store key of the session record kept for `peer`: the handle of its
/// account, a slash, and its device id.
pub fn session_key(peer: Peer<'_>) -> String {
    format!("{}/{}", peer.account, peer.device)
}

/// The bundle the hub would hand out: with the one-time keys at `one_time`, or
/// with the last-resort key and no one-time key when `None`.
pub fn bundle(keys: &GeneratedPreKeys, one_time: Option<usize>) -> PreKeyBundle {
    bundle_of(keys, one_time, one_time)
}

/// A bundle of any shape. `prekey` is the index of the one-time
/// elliptic-curve key in it, or `None` for a bundle without one. `pq_prekey`
/// is the index of the one-time post-quantum key in it, or `None` for the
/// last-resort key.
pub fn bundle_of(
    keys: &GeneratedPreKeys,
    prekey: Option<usize>,
    pq_prekey: Option<usize>,
) -> PreKeyBundle {
    PreKeyBundle {
        signed_prekey: keys.signed_prekey.clone(),
        pq_prekey: match pq_prekey {
            Some(index) => keys.pq_prekeys[index].clone(),
            None => keys.pq_last_resort.clone(),
        },
        prekey: prekey.map(|index| keys.prekeys[index].clone()),
    }
}

/// A 32-byte message key `K` filled with `byte`.
pub fn key(byte: u8) -> [u8; 32] {
    [byte; 32]
}
