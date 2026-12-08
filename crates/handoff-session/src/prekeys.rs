//! Pre-key generation and upkeep (section 6, "Pre-keys").

use libsignal_protocol::{
    GenericSignedPreKey, KeyPair, KyberPreKeyRecord, PreKeyRecord, PrivateKey, SignalProtocolError,
    SignedPreKeyRecord, Timestamp, kem,
};
use zeroize::Zeroizing;

use crate::adapter::used_last_resort_kyber_id;
use crate::error::SessionError;
use crate::identity::DeviceIdentity;
use crate::rng::SodiumRng;
use crate::store::{RatchetStore, RecordKind};

/// The post-quantum key type of every pre-key: Kyber-1024, the type Signal's
/// own clients publish with this libsignal version.
pub(crate) const KYBER_KEY_TYPE: kem::KeyType = kem::KeyType::Kyber1024;

/// The store key of the one counter record.
const COUNTER_KEY: &str = "next_prekey_id";

/// The public half of a pre-key that carries a signature by the device's
/// identity key: a signed pre-key or any post-quantum pre-key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPublicKey {
    /// libsignal's 32-bit pre-key id.
    pub id: u32,
    /// The public key in libsignal's own serialisation.
    pub key: Vec<u8>,
    /// libsignal's signature over `key`, made with the identity key.
    pub sig: Vec<u8>,
}

/// The public half of a one-time elliptic-curve pre-key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKey {
    /// libsignal's 32-bit pre-key id.
    pub id: u32,
    /// The public key in libsignal's own serialisation.
    pub key: Vec<u8>,
}

/// The public halves of one upload. The caller turns them into the signed
/// `handoff-otk-v1` document of section 6.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedPreKeys {
    /// The signed pre-key. Its id is the lowest id of this upload.
    pub signed_prekey: SignedPublicKey,
    /// The signed last-resort post-quantum pre-key.
    pub pq_last_resort: SignedPublicKey,
    /// The one-time elliptic-curve pre-keys.
    pub prekeys: Vec<PublicKey>,
    /// The one-time post-quantum pre-keys.
    pub pq_prekeys: Vec<SignedPublicKey>,
}

/// What a sender got from the hub for one device, taken from that device's
/// upload after its `handoff-otk-v1` signature was verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreKeyBundle {
    /// The device's signed pre-key.
    pub signed_prekey: SignedPublicKey,
    /// A one-time post-quantum pre-key, or the last-resort one when the hub
    /// had none left.
    pub pq_prekey: SignedPublicKey,
    /// A one-time elliptic-curve pre-key, when the hub had one left.
    pub prekey: Option<PublicKey>,
}

/// How many unused one-time pre-keys are still in the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreKeyCounts {
    /// One-time elliptic-curve pre-keys.
    pub one_time: usize,
    /// One-time post-quantum pre-keys.
    pub pq_one_time: usize,
}

/// Generates the keys of one upload and stores their private halves: a signed
/// pre-key, a signed last-resort post-quantum pre-key, and `one_time` each of
/// one-time elliptic-curve and post-quantum pre-keys. Section 6 asks for 50.
///
/// Ids come from one counter kept in the store, so no id is ever used twice,
/// not even across kinds. Within one call they rise in the order signed
/// pre-key, last-resort key, one-time elliptic-curve keys, one-time
/// post-quantum keys. Earlier uploads stay in the store until
/// [`prune_prekeys_before`] removes them, because a sender may still hold a
/// bundle from one of them.
pub fn generate_prekeys(
    identity: &DeviceIdentity,
    store: &mut dyn RatchetStore,
    one_time: usize,
    now_unix_millis: u64,
) -> Result<GeneratedPreKeys, SessionError> {
    let too_many = || SessionError::Invalid("number of one-time pre-keys".to_owned());
    let one_time = u32::try_from(one_time).map_err(|_| too_many())?;
    let total = one_time
        .checked_mul(2)
        .and_then(|n| n.checked_add(2))
        .ok_or_else(too_many)?;
    let mut next_id = reserve_ids(store, total)?;
    let mut take_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut rng = SodiumRng::new();
    let signing_key = identity.pair().private_key();
    let timestamp = Timestamp::from_epoch_millis(now_unix_millis);

    let signed_prekey = {
        let id = take_id();
        let pair = KeyPair::generate(&mut rng);
        let key = pair.public_key.serialize().into_vec();
        let sig = sign(signing_key, &key, &mut rng)?;
        let record = SignedPreKeyRecord::new(id.into(), timestamp, &pair, &sig);
        store_record(store, RecordKind::SignedPreKey, id, record.serialize())?;
        SignedPublicKey { id, key, sig }
    };

    let pq_last_resort = generate_kyber_prekey(
        store,
        RecordKind::LastResortKyberPreKey,
        take_id(),
        signing_key,
        timestamp,
        &mut rng,
    )?;

    let mut prekeys = Vec::new();
    for _ in 0..one_time {
        let id = take_id();
        let pair = KeyPair::generate(&mut rng);
        let record = PreKeyRecord::new(id.into(), &pair);
        store_record(store, RecordKind::PreKey, id, record.serialize())?;
        prekeys.push(PublicKey {
            id,
            key: pair.public_key.serialize().into_vec(),
        });
    }

    let mut pq_prekeys = Vec::new();
    for _ in 0..one_time {
        pq_prekeys.push(generate_kyber_prekey(
            store,
            RecordKind::KyberPreKey,
            take_id(),
            signing_key,
            timestamp,
            &mut rng,
        )?);
    }

    Ok(GeneratedPreKeys {
        signed_prekey,
        pq_last_resort,
        prekeys,
        pq_prekeys,
    })
}

/// Counts the unused one-time pre-keys in the store, over every upload.
pub fn count_one_time_prekeys(store: &dyn RatchetStore) -> Result<PreKeyCounts, SessionError> {
    Ok(PreKeyCounts {
        one_time: store.keys(RecordKind::PreKey)?.len(),
        pq_one_time: store.keys(RecordKind::KyberPreKey)?.len(),
    })
}

/// Deletes every pre-key whose id is lower than `first_kept_id`, of all four
/// kinds, along with the replay notes of deleted last-resort keys.
///
/// To drop every upload before a given one, pass that upload's
/// `signed_prekey.id`. A pre-key message that names a deleted key can no
/// longer be decrypted, so the daemon waits until no sender can still hold a
/// bundle from the old upload. Sessions and the id counter are not touched.
pub fn prune_prekeys_before(
    first_kept_id: u32,
    store: &mut dyn RatchetStore,
) -> Result<(), SessionError> {
    let prekey_kinds = [
        RecordKind::PreKey,
        RecordKind::SignedPreKey,
        RecordKind::KyberPreKey,
        RecordKind::LastResortKyberPreKey,
    ];
    for kind in prekey_kinds {
        for key in store.keys(kind)? {
            if key.parse::<u32>().is_ok_and(|id| id < first_kept_id) {
                store.remove(kind, &key)?;
            }
        }
    }
    for key in store.keys(RecordKind::UsedLastResort)? {
        if used_last_resort_kyber_id(&key).is_some_and(|id| id < first_kept_id) {
            store.remove(RecordKind::UsedLastResort, &key)?;
        }
    }
    Ok(())
}

/// Takes `count` ids from the counter and returns the first of them. Ids
/// start at 1.
fn reserve_ids(store: &mut dyn RatchetStore, count: u32) -> Result<u32, SessionError> {
    let corrupt = || SessionError::Invalid("pre-key id counter".to_owned());
    let first = match store.load(RecordKind::Counter, COUNTER_KEY)? {
        None => 1,
        Some(bytes) => std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.parse::<u32>().ok())
            .filter(|next| *next >= 1)
            .ok_or_else(corrupt)?,
    };
    let next = first
        .checked_add(count)
        .ok_or_else(|| SessionError::Invalid("pre-key id: none are left".to_owned()))?;
    store.store(
        RecordKind::Counter,
        COUNTER_KEY,
        next.to_string().as_bytes(),
    )?;
    Ok(first)
}

fn generate_kyber_prekey(
    store: &mut dyn RatchetStore,
    kind: RecordKind,
    id: u32,
    signing_key: &PrivateKey,
    timestamp: Timestamp,
    rng: &mut SodiumRng,
) -> Result<SignedPublicKey, SessionError> {
    // libsignal has a helper that builds this record, but it reads the
    // operating system's random generator. Building the record here keeps
    // every random byte coming from libsodium.
    let pair = kem::KeyPair::generate(KYBER_KEY_TYPE, rng);
    let key = pair.public_key.serialize().into_vec();
    let sig = sign(signing_key, &key, rng)?;
    let record = KyberPreKeyRecord::new(id.into(), timestamp, &pair, &sig);
    store_record(store, kind, id, record.serialize())?;
    Ok(SignedPublicKey { id, key, sig })
}

/// libsignal's signature by the identity key over a serialised public key.
fn sign(
    signing_key: &PrivateKey,
    public_key: &[u8],
    rng: &mut SodiumRng,
) -> Result<Vec<u8>, SessionError> {
    signing_key
        .calculate_signature(public_key, rng)
        .map(Vec::from)
        .map_err(|_| SessionError::Decrypt("libsignal could not sign a pre-key".to_owned()))
}

/// Stores a private pre-key record and wipes the serialised copy.
fn store_record(
    store: &mut dyn RatchetStore,
    kind: RecordKind,
    id: u32,
    serialized: Result<Vec<u8>, SignalProtocolError>,
) -> Result<(), SessionError> {
    let bytes = Zeroizing::new(serialized.map_err(|_| {
        SessionError::Decrypt("libsignal could not serialise a pre-key".to_owned())
    })?);
    store.store(kind, &id.to_string(), &bytes)?;
    Ok(())
}
