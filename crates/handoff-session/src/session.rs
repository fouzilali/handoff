//! Encrypting and decrypting the message key through a ratchet session
//! (section 6, "Ratchet sessions").

use std::time::{Duration, SystemTime};

use handoff_core::crypto::MESSAGE_KEY_LEN;
use handoff_core::ids::{DeviceId, Handle};
use libsignal_protocol::{
    CiphertextMessageType, DeviceId as SignalDeviceId, IdentityKey, PreKeyBundle as SignalBundle,
    PreKeyId, PreKeySignalMessage, ProtocolAddress, PublicKey as SignalPublicKey, SignalMessage,
    SignalProtocolError, kem, message_decrypt_prekey, message_decrypt_signal, message_encrypt,
    process_prekey_bundle,
};
use zeroize::Zeroizing;

use crate::adapter::{
    Backing, Identities, KyberPreKeys, PreKeys, REGISTRATION_ID, Sessions, SignedPreKeys, block_on,
};
use crate::error::SessionError;
use crate::identity::DeviceIdentity;
use crate::prekeys::{KYBER_KEY_TYPE, PreKeyBundle};
use crate::rng::SodiumRng;
use crate::store::{RatchetStore, RecordKind};

/// libsignal's number for a pre-key message, the first to a device.
pub const MESSAGE_TYPE_PREKEY: u8 = CiphertextMessageType::PreKey as u8;
/// libsignal's number for a message in an established session.
pub const MESSAGE_TYPE_WHISPER: u8 = CiphertextMessageType::Whisper as u8;

/// One end of a ratchet session: a device, named by its account and its id
/// together.
///
/// A device id is unique only within one account's device list (section 4).
/// Nothing but the hub stops two accounts from listing the same id, and a
/// client does not rely on the hub for that. So a session belongs to an account
/// and a device together, and a contact who lists a device id that another
/// account already uses gets a session of their own.
///
/// The account is named by its handle alone. v1 runs on a single hub (section
/// 1), so a handle names one account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Peer<'a> {
    /// The handle of the account the device belongs to.
    pub account: &'a Handle,
    /// The device's id in that account's device list.
    pub device: &'a DeviceId,
}

impl Peer<'_> {
    /// The peer's name: `<handle>/<device id>`. It is the store key of the
    /// session record kept for this peer and the name in its libsignal
    /// address. A handle cannot contain `/` (section 4), so two different
    /// peers never share a name.
    pub(crate) fn name(&self) -> String {
        format!("{}/{}", self.account, self.device)
    }
}

/// The device number inside every libsignal address.
///
/// Signal names a device by an account id and a small device number. Here the
/// name already holds the account and the device (see [`Peer`]), so the number
/// is always 1.
const SIGNAL_DEVICE: SignalDeviceId = match SignalDeviceId::new(1) {
    Ok(device) => device,
    Err(_) => panic!("1 is a valid libsignal device number"),
};

/// One ratchet message: an entry of `keys` in the envelope, or a fresh one
/// sent after a broken session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RatchetMessage {
    /// libsignal's own message type number: 3 for a pre-key message, 2 for a
    /// message in an established session.
    pub message_type: u8,
    /// The message in libsignal's own serialisation.
    pub body: Vec<u8>,
}

/// The libsignal address of a peer.
///
/// libsignal authenticates the two addresses of a message only when both names
/// are Signal service ids, which ours never are. Nothing is lost by that: every
/// message is authenticated under both identity keys, and the caller supplies
/// the one identity key each peer may use.
fn address(peer: Peer<'_>) -> ProtocolAddress {
    ProtocolAddress::new(peer.name(), SIGNAL_DEVICE)
}

/// The local and the remote address of one call.
///
/// A device has no session with itself. The device that sends a message
/// already holds its key, so it is never among its own recipients. Only the
/// same device of the same account is "itself": another device of the account
/// is a recipient like any other (section 6, "Who gets a key"), and so is a
/// device of another account that happens to carry the same id.
fn addresses(
    local: Peer<'_>,
    remote: Peer<'_>,
) -> Result<(ProtocolAddress, ProtocolAddress), SessionError> {
    if local == remote {
        return Err(SessionError::Invalid(
            "remote device: a device has no session with itself".to_owned(),
        ));
    }
    Ok((address(local), address(remote)))
}

fn parse_identity(remote_identity: &[u8]) -> Result<IdentityKey, SessionError> {
    IdentityKey::decode(remote_identity)
        .map_err(|_| SessionError::Invalid("identity key of the other device".to_owned()))
}

/// Encrypts `plaintext`, the 32-byte message key, for one remote device.
///
/// A session carries the message key and nothing else (section 6, "Key
/// delivery"). A `plaintext` of any other length is refused with
/// [`SessionError::Invalid`] before anything is read or stored.
///
/// `local` is this device and `remote` the device the key is for.
/// `remote_identity` is the `box_pk` of `remote` in its account's verified
/// device list. With `bundle`, a new session is started from it first and
/// takes the place of any session already there. Without one, the existing
/// session is used, and [`SessionError::NoSession`] says there is none or it
/// can no longer be used: the caller then claims a pre-key bundle from the hub
/// and calls again with it.
#[allow(clippy::too_many_arguments)]
pub fn encrypt(
    identity: &DeviceIdentity,
    local: Peer<'_>,
    remote: Peer<'_>,
    remote_identity: &[u8],
    bundle: Option<&PreKeyBundle>,
    plaintext: &[u8],
    store: &mut dyn RatchetStore,
    now_unix_millis: u64,
) -> Result<RatchetMessage, SessionError> {
    if plaintext.len() != MESSAGE_KEY_LEN {
        return Err(SessionError::Invalid(
            "message key: it must be 32 bytes".to_owned(),
        ));
    }
    encrypt_bytes(
        identity,
        local,
        remote,
        remote_identity,
        bundle,
        plaintext,
        store,
        now_unix_millis,
    )
}

fn system_time_from_millis(epoch: SystemTime, millis: u64) -> Result<SystemTime, SessionError> {
    epoch
        .checked_add(Duration::from_millis(millis))
        .ok_or_else(|| SessionError::Invalid("timestamp: out of range".to_owned()))
}

/// Encrypts bytes of any length through the session with `remote`.
///
/// [`encrypt`] is its only caller outside this module's tests, and lets
/// nothing through but a message key. The tests use it to play a sender that
/// does not keep that rule.
#[allow(clippy::too_many_arguments)]
fn encrypt_bytes(
    identity: &DeviceIdentity,
    local: Peer<'_>,
    remote: Peer<'_>,
    remote_identity: &[u8],
    bundle: Option<&PreKeyBundle>,
    plaintext: &[u8],
    store: &mut dyn RatchetStore,
    now_unix_millis: u64,
) -> Result<RatchetMessage, SessionError> {
    let trusted = parse_identity(remote_identity)?;
    let (local_address, remote_address) = addresses(local, remote)?;
    let now = system_time_from_millis(SystemTime::UNIX_EPOCH, now_unix_millis)?;

    let backing = Backing::new(store);
    let mut sessions = Sessions(&backing);
    let mut identities = Identities::new(identity.pair(), remote_address.clone(), trusted);
    let mut rng = SodiumRng::new();

    if let Some(bundle) = bundle {
        let bundle = signal_bundle(bundle, trusted)?;
        let started = block_on(process_prekey_bundle(
            &remote_address,
            &local_address,
            &mut sessions,
            &mut identities,
            &bundle,
            now,
            &mut rng,
        ));
        backing.finish(started, bundle_error)?;
    }

    let encrypted = block_on(message_encrypt(
        plaintext,
        &remote_address,
        &local_address,
        &mut sessions,
        &mut identities,
        now,
        &mut rng,
    ));
    let message = backing.finish(encrypted, encrypt_error)?;
    Ok(RatchetMessage {
        message_type: message.message_type() as u8,
        body: message.serialize().to_vec(),
    })
}

/// Decrypts one ratchet message from `remote` and returns the message key.
///
/// `local` is this device and `remote` the device that sent the message: the
/// account in `from` and the device in `from_device` of its envelope.
/// `remote_identity` is the `box_pk` of `remote` in the sender's verified
/// device list. This is the sender check of section 6: unless the session's
/// remote identity key equals it, the result is
/// [`SessionError::UntrustedIdentity`] and nothing is stored.
///
/// A ratchet message decrypts only once. A second attempt gives
/// [`SessionError::Duplicate`], or another error, and never the key.
///
/// A message that carries anything but 32 bytes is refused with
/// [`SessionError::Invalid`], and its bytes are wiped and not returned. The
/// session has taken the message in by then, so the store has changed. As
/// after every error, the caller rolls its transaction back.
pub fn decrypt(
    identity: &DeviceIdentity,
    local: Peer<'_>,
    remote: Peer<'_>,
    remote_identity: &[u8],
    message: &RatchetMessage,
    store: &mut dyn RatchetStore,
) -> Result<Zeroizing<Vec<u8>>, SessionError> {
    let trusted = parse_identity(remote_identity)?;
    let (local_address, remote_address) = addresses(local, remote)?;

    let backing = Backing::new(store);
    let mut sessions = Sessions(&backing);
    let mut identities = Identities::new(identity.pair(), remote_address.clone(), trusted);
    let mut rng = SodiumRng::new();

    let plaintext = match message.message_type {
        MESSAGE_TYPE_PREKEY => {
            let parsed = PreKeySignalMessage::try_from(message.body.as_slice())
                .map_err(|_| SessionError::Invalid("pre-key ratchet message".to_owned()))?;
            // libsignal makes the same check through `Identities`. Doing it here
            // as well means a message from the wrong identity is refused before
            // libsignal reads any stored key.
            if *parsed.identity_key() != trusted {
                return Err(SessionError::UntrustedIdentity);
            }
            let mut prekeys = PreKeys(&backing);
            let signed_prekeys = SignedPreKeys(&backing);
            let mut kyber_prekeys = KyberPreKeys(&backing);
            let decrypted = block_on(message_decrypt_prekey(
                &parsed,
                &remote_address,
                &local_address,
                &mut sessions,
                &mut identities,
                &mut prekeys,
                &signed_prekeys,
                &mut kyber_prekeys,
                &mut rng,
            ));
            let decrypted = decrypted.map(|result| result.map(|ok| Zeroizing::new(ok.plaintext)));
            backing.finish(decrypted, decrypt_error)?
        }
        MESSAGE_TYPE_WHISPER => {
            let parsed = SignalMessage::try_from(message.body.as_slice())
                .map_err(|_| SessionError::Invalid("ratchet message".to_owned()))?;
            let decrypted = block_on(message_decrypt_signal(
                &parsed,
                &remote_address,
                &local_address,
                &mut sessions,
                &mut identities,
                &mut rng,
            ));
            let decrypted = decrypted.map(|result| result.map(Zeroizing::new));
            backing.finish(decrypted, decrypt_error)?
        }
        other => {
            return Err(SessionError::Invalid(format!(
                "ratchet message type {other}"
            )));
        }
    };
    // A session carries the message key and nothing else (section 6, "Key
    // delivery"). Anything of another length is not handed on as a key.
    if plaintext.len() != MESSAGE_KEY_LEN {
        return Err(SessionError::Invalid(
            "ratchet message: it does not carry a 32-byte message key".to_owned(),
        ));
    }
    Ok(plaintext)
}

/// Drops the session with `remote` (section 6, "Broken sessions"). The next
/// [`encrypt`] for that device needs a pre-key bundle. Dropping a session that
/// does not exist succeeds. Sessions with other devices stay, also those of a
/// device with the same id on another account.
pub fn discard_session(remote: Peer<'_>, store: &mut dyn RatchetStore) -> Result<(), SessionError> {
    store.remove(RecordKind::Session, &remote.name())?;
    Ok(())
}

/// Builds libsignal's bundle from ours. libsignal verifies both signatures
/// against `identity` when it processes the bundle.
fn signal_bundle(
    bundle: &PreKeyBundle,
    identity: IdentityKey,
) -> Result<SignalBundle, SessionError> {
    let invalid = |what: &str| SessionError::Invalid(format!("pre-key bundle: {what}"));

    let signed_prekey = SignalPublicKey::deserialize(&bundle.signed_prekey.key)
        .map_err(|_| invalid("signed pre-key"))?;
    let pq_prekey = kem::PublicKey::deserialize(&bundle.pq_prekey.key)
        .map_err(|_| invalid("post-quantum pre-key"))?;
    if pq_prekey.key_type() != KYBER_KEY_TYPE {
        return Err(invalid("post-quantum pre-key is not Kyber-1024"));
    }
    let prekey = match &bundle.prekey {
        Some(prekey) => {
            let key = SignalPublicKey::deserialize(&prekey.key)
                .map_err(|_| invalid("one-time pre-key"))?;
            Some((PreKeyId::from(prekey.id), key))
        }
        None => None,
    };

    SignalBundle::new(
        REGISTRATION_ID,
        SIGNAL_DEVICE,
        prekey,
        bundle.signed_prekey.id.into(),
        signed_prekey,
        bundle.signed_prekey.sig.clone(),
        bundle.pq_prekey.id.into(),
        pq_prekey,
        bundle.pq_prekey.sig.clone(),
        identity,
    )
    .map_err(|_| invalid("contents"))
}

/// Errors of starting a session from a bundle.
fn bundle_error(error: SignalProtocolError) -> SessionError {
    match error {
        SignalProtocolError::SignatureValidationFailed => {
            SessionError::Invalid("pre-key bundle: signature does not verify".to_owned())
        }
        SignalProtocolError::UntrustedIdentity(_) => SessionError::UntrustedIdentity,
        other => SessionError::Decrypt(other.to_string()),
    }
}

/// Errors of encrypting through an existing session. Each way a stored
/// session can be unusable becomes [`SessionError::NoSession`], so the caller
/// has one thing to do: claim a bundle and start again.
fn encrypt_error(error: SignalProtocolError) -> SessionError {
    match error {
        // No record, no active session, or a first message that was never
        // answered and is now too old to send again.
        SignalProtocolError::SessionNotFound(_)
        // The session was made with another identity key than the one now on
        // the verified device list.
        | SignalProtocolError::UntrustedIdentity(_)
        // The stored state cannot be used.
        | SignalProtocolError::InvalidSessionStructure(_) => SessionError::NoSession,
        other => SessionError::Decrypt(other.to_string()),
    }
}

/// Errors of decrypting.
fn decrypt_error(error: SignalProtocolError) -> SessionError {
    match error {
        SignalProtocolError::UntrustedIdentity(_) => SessionError::UntrustedIdentity,
        SignalProtocolError::DuplicatedMessage(_, _) => SessionError::Duplicate,
        SignalProtocolError::SessionNotFound(_) => SessionError::NoSession,
        other => SessionError::Decrypt(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use libsignal_protocol::ServiceId;

    use super::*;
    use crate::prekeys::generate_prekeys;
    use crate::store::MemoryStore;

    /// 2026-11-23T10:15:00Z in milliseconds.
    const NOW: u64 = 1_795_428_900_000;

    /// Plaintext lengths that are not the 32 bytes of a message key.
    const WRONG_LENGTHS: [usize; 4] = [0, 31, 33, 100_000];

    /// A device with its ratchet store in memory.
    struct TestDevice {
        account: Handle,
        id: DeviceId,
        identity: DeviceIdentity,
        store: MemoryStore,
    }

    impl TestDevice {
        fn new(account: &str, id: &str) -> Self {
            Self {
                account: Handle::parse(account).unwrap(),
                id: DeviceId::parse(id).unwrap(),
                identity: DeviceIdentity::generate(),
                store: MemoryStore::new(),
            }
        }

        fn peer(&self) -> Peer<'_> {
            Peer {
                account: &self.account,
                device: &self.id,
            }
        }

        /// Sends bytes of any length to `to`, as a sender that does not keep
        /// the 32-byte rule would.
        fn send_bytes(
            &mut self,
            to: &TestDevice,
            bundle: Option<&PreKeyBundle>,
            plaintext: &[u8],
        ) -> RatchetMessage {
            encrypt_bytes(
                &self.identity,
                Peer {
                    account: &self.account,
                    device: &self.id,
                },
                to.peer(),
                &to.identity.public_key(),
                bundle,
                plaintext,
                &mut self.store,
                NOW,
            )
            .unwrap()
        }

        fn receive(
            &mut self,
            from: &TestDevice,
            message: &RatchetMessage,
        ) -> Result<Zeroizing<Vec<u8>>, SessionError> {
            decrypt(
                &self.identity,
                Peer {
                    account: &self.account,
                    device: &self.id,
                },
                from.peer(),
                &from.identity.public_key(),
                message,
                &mut self.store,
            )
        }
    }

    /// Alice and Bob, and a bundle of Bob's pre-keys for Alice to start with.
    fn alice_and_bob() -> (TestDevice, TestDevice, PreKeyBundle) {
        let alice = TestDevice::new("alice", "dev_aaaaaaaaaaaa");
        let mut bob = TestDevice::new("bobby", "dev_bbbbbbbbbbbb");
        let keys = generate_prekeys(&bob.identity, &mut bob.store, 1, NOW).unwrap();
        let bundle = PreKeyBundle {
            signed_prekey: keys.signed_prekey,
            pq_prekey: keys.pq_prekeys[0].clone(),
            prekey: Some(keys.prekeys[0].clone()),
        };
        (alice, bob, bundle)
    }

    /// Checks that `decrypt` refused a message of `len` plaintext bytes as
    /// invalid, and that the error holds none of the plaintext.
    fn assert_refused_as_invalid(result: Result<Zeroizing<Vec<u8>>, SessionError>, len: usize) {
        match result {
            Err(error @ SessionError::Invalid(_)) => {
                let shown = format!("{error} {error:?}");
                assert!(!shown.contains("KKK"), "{shown}");
                assert!(!shown.contains("75, 75"), "{shown}");
            }
            Err(other) => panic!("{len} bytes: refused as {other:?}"),
            Ok(plaintext) => panic!("{len} bytes: decrypt returned {} bytes", plaintext.len()),
        }
    }

    /// Section 6, "Key delivery": a session carries the 32-byte message key
    /// and nothing else.
    #[test]
    fn decrypt_refuses_a_prekey_message_that_does_not_carry_a_32_byte_key() {
        for len in WRONG_LENGTHS {
            let (mut alice, mut bob, bundle) = alice_and_bob();
            let message = alice.send_bytes(&bob, Some(&bundle), &vec![b'K'; len]);
            assert_eq!(message.message_type, MESSAGE_TYPE_PREKEY);
            let before = bob.store.clone();

            assert_refused_as_invalid(bob.receive(&alice, &message), len);

            // The daemon rolls a failed call back (section 6, "One writer").
            // The session itself is sound: a message key sent next arrives.
            bob.store = before;
            let good = alice.send_bytes(&bob, None, &[7u8; 32]);
            assert_eq!(bob.receive(&alice, &good).unwrap().as_slice(), [7u8; 32]);
        }
    }

    #[test]
    fn decrypt_refuses_a_normal_message_that_does_not_carry_a_32_byte_key() {
        for len in WRONG_LENGTHS {
            let (mut alice, mut bob, bundle) = alice_and_bob();
            let first = alice.send_bytes(&bob, Some(&bundle), &[1u8; 32]);
            bob.receive(&alice, &first).unwrap();
            let reply = bob.send_bytes(&alice, None, &[2u8; 32]);
            alice.receive(&bob, &reply).unwrap();

            let message = alice.send_bytes(&bob, None, &vec![b'K'; len]);
            assert_eq!(message.message_type, MESSAGE_TYPE_WHISPER);
            let before = bob.store.clone();

            assert_refused_as_invalid(bob.receive(&alice, &message), len);

            bob.store = before;
            let good = alice.send_bytes(&bob, None, &[7u8; 32]);
            assert_eq!(bob.receive(&alice, &good).unwrap().as_slice(), [7u8; 32]);
        }
    }

    fn peer_name(account: &str, device: &str) -> String {
        let account = Handle::parse(account).unwrap();
        let device = DeviceId::parse(device).unwrap();
        Peer {
            account: &account,
            device: &device,
        }
        .name()
    }

    #[test]
    fn a_peer_is_named_by_its_handle_a_slash_and_its_device_id() {
        assert_eq!(
            peer_name("finley", "dev_7k2m9q4x1c8p"),
            "finley/dev_7k2m9q4x1c8p"
        );
        assert_ne!(
            peer_name("finley", "dev_7k2m9q4x1c8p"),
            peer_name("elena", "dev_7k2m9q4x1c8p"),
            "the same device id under two handles is two peers"
        );
        assert_ne!(
            peer_name("finley", "dev_7k2m9q4x1c8p"),
            peer_name("finley", "dev_a1b2c3d4e5f6"),
            "two devices of one account are two peers"
        );
    }

    #[test]
    fn a_peer_name_is_never_a_signal_service_id() {
        // libsignal writes the two addresses into a message, and checks them on
        // receipt, only when both names are Signal service ids: a hyphenated
        // UUID of 36 characters, alone or after `PNI:`. That would change what
        // is on the wire, so no peer name may ever read as one. The second
        // name here is as close as a peer name comes: 36 characters, with the
        // slash and the underscore where a UUID has hex digits and a hyphen.
        let uuid_like = peer_name("8c78cd2a-16ff-427d-", "dev_1a5e36ce713d");
        assert_eq!(uuid_like, "8c78cd2a-16ff-427d-/dev_1a5e36ce713d");
        assert_eq!(uuid_like.len(), 36);
        assert!(
            ServiceId::parse_from_service_id_string("8c78cd2a-16ff-427d-83dc-1a5e36ce713d")
                .is_some()
        );

        for name in [
            peer_name("finley", "dev_7k2m9q4x1c8p"),
            uuid_like,
            peer_name("abc", "dev_000000000000"),
            peer_name("8c78cd2a-16ff-427d-83dc-1a5e36ce", "dev_8c78cd2a16ff"),
        ] {
            assert!(
                ServiceId::parse_from_service_id_string(&name).is_none(),
                "{name}"
            );
        }
    }

    #[test]
    fn timestamp_overflow_returns_invalid_without_panicking() {
        let max_epoch = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(i64::MAX as u64))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let overflow_millis = if max_epoch == SystemTime::UNIX_EPOCH {
            u64::MAX
        } else {
            1_000
        };
        assert!(matches!(
            system_time_from_millis(max_epoch, overflow_millis),
            Err(SessionError::Invalid(_))
        ));

        // Direct `encrypt` with `u64::MAX` never panics on any platform (either
        // returns `Err(SessionError::Invalid(_))` if `SystemTime` overflows, or
        // succeeds when `SystemTime` supports the range).
        let (mut alice, bob, bundle) = alice_and_bob();
        let res = encrypt(
            &alice.identity,
            Peer {
                account: &alice.account,
                device: &alice.id,
            },
            bob.peer(),
            &bob.identity.public_key(),
            Some(&bundle),
            &[9u8; 32],
            &mut alice.store,
            u64::MAX,
        );
        match res {
            Ok(_) | Err(SessionError::Invalid(_)) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
}
