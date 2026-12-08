//! The signed device list of section 4.
//!
//! The account key signs one JSON document that lists the account's current
//! devices. The signature covers `handoff-devlist-v1`, a line feed and the
//! exact JSON bytes, so those bytes are kept and passed around unchanged.
//!
//! Every list names in `prev` the SHA-256 of the exact bytes of the list with
//! the version before, so the lists of an account form one chain. The hub
//! takes a list only when it names the current one ([`DeviceList::check_follows`]),
//! and a client that holds a list takes a later one only at the end of an
//! unbroken chain from the list it holds ([`Chain`]).

use serde::{Deserialize, Serialize};

use crate::encoding::{B64, Sha256Hex, b64_decode};
use crate::error::{Error, Result};
use crate::ids::{DeviceId, Handle};
use crate::keys::{SignContext, Signature, SigningKey, VerifyingKey};
use crate::time::Timestamp;

const WHAT: &str = "device list";

/// Length of `box_pk`: a libsignal identity public key in libsignal's serialisation.
pub const BOX_PUBLIC_KEY_LEN: usize = 33;
/// A device name is 1 to 64 characters.
pub const MAX_DEVICE_NAME_CHARS: usize = 64;

crate::json::strict_deserialize! {
    /// One device of an account.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct Device {
        /// `dev_` plus 12 characters.
        pub id: DeviceId,
        /// A name the person chose, for example the host name.
        pub name: String,
        /// The device's Ed25519 public key, used for envelopes and requests.
        pub sign_pk: VerifyingKey,
        /// The device's libsignal identity public key, 33 bytes.
        pub box_pk: B64,
        /// When the device was added.
        pub added_at: Timestamp,
    }
}

crate::json::strict_deserialize! {
    /// The document the account key signs.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct DeviceList {
        /// Format version, always 1.
        pub v: u32,
        /// The account's handle.
        pub handle: Handle,
        /// The account public key that signs this list.
        pub account_pk: VerifyingKey,
        /// Starts at 1 and grows by 1 with every change.
        pub version: u64,
        /// The SHA-256 of the exact JSON bytes of the list with the version
        /// before, written in hex. `None`, which is written `null`, in version 1
        /// and only there. The member is always written, and a list without it
        /// is not read.
        #[serde(deserialize_with = "prev_member")]
        pub prev: Option<Sha256Hex>,
        /// The account's current devices.
        pub devices: Vec<Device>,
        /// When this version was signed.
        pub issued_at: Timestamp,
    }
}

/// Checks a device name against section 4: 1 to 64 characters with no
/// control characters, no line separators (U+2028, U+2029) and none of the
/// direction controls U+202A to U+202E and U+2066 to U+2069.
///
/// Every list is held to it when it is signed and when it is read, and the
/// client holds the name a person gives a device to it before anything is
/// made.
pub fn validate_device_name(name: &str) -> Result<()> {
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_DEVICE_NAME_CHARS {
        return Err(Error::invalid(
            WHAT,
            "device name must be 1 to 64 characters",
        ));
    }
    if name.chars().any(crate::header::breaks_a_line) {
        return Err(Error::invalid(
            WHAT,
            "device name has a control character, a line separator or a direction control",
        ));
    }
    Ok(())
}

/// Reads `prev`: a hash in hex, or `null`. Because the member is read by this
/// function, serde does not take a missing member for `null`: a list that
/// does not have the member at all is refused.
fn prev_member<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Sha256Hex>, D::Error> {
    Option::<Sha256Hex>::deserialize(deserializer)
}

impl DeviceList {
    /// The first list of an account: version 1, which names no list before it.
    pub fn first(
        handle: Handle,
        account_pk: VerifyingKey,
        devices: Vec<Device>,
        issued_at: Timestamp,
    ) -> Self {
        Self {
            v: 1,
            handle,
            account_pk,
            version: 1,
            prev: None,
            devices,
            issued_at,
        }
    }

    /// The list that replaces this one (section 4): the same account, the
    /// next version, and in `prev` the hash of this list's exact bytes.
    ///
    /// `signed` holds the exact bytes this list was read from, as the account
    /// key signed them. They are hashed as they are: a list that was read
    /// and written out again may be other bytes.
    pub fn next(
        &self,
        signed: &SignedDeviceList,
        devices: Vec<Device>,
        issued_at: Timestamp,
    ) -> Result<Self> {
        let version = self
            .version
            .checked_add(1)
            .ok_or_else(|| Error::invalid(WHAT, "version cannot be followed by another"))?;
        Ok(Self {
            v: self.v,
            handle: self.handle.clone(),
            account_pk: self.account_pk,
            version,
            prev: Some(signed.hash()),
            devices,
            issued_at,
        })
    }

    /// Checks the rules a list must satisfy on its own.
    pub fn validate(&self) -> Result<()> {
        if self.v != 1 {
            return Err(Error::invalid(WHAT, "unsupported v"));
        }
        if self.version == 0 {
            return Err(Error::invalid(WHAT, "version starts at 1"));
        }
        // Version 1 replaces nothing, and every other version replaces one.
        match (self.version, &self.prev) {
            (1, Some(_)) => return Err(Error::invalid(WHAT, "prev must be null in version 1")),
            (1, None) => {}
            (_, None) => {
                return Err(Error::invalid(
                    WHAT,
                    "prev must name the list with the version before",
                ));
            }
            (_, Some(_)) => {}
        }
        for (index, device) in self.devices.iter().enumerate() {
            validate_device_name(&device.name)?;
            if device.box_pk.0.len() != BOX_PUBLIC_KEY_LEN {
                return Err(Error::invalid(WHAT, "box_pk must be 33 bytes"));
            }
            if self.devices[..index]
                .iter()
                .any(|earlier| earlier.id == device.id)
            {
                return Err(Error::invalid(WHAT, "two devices have the same id"));
            }
        }
        Ok(())
    }

    /// The device with this id, if it is on the list.
    pub fn device(&self, id: &DeviceId) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == *id)
    }

    /// Serialises and signs the list with the account key.
    pub fn sign(&self, account_key: &SigningKey) -> Result<SignedDeviceList> {
        self.validate()?;
        if account_key.verifying_key() != self.account_pk {
            return Err(Error::Mismatch { what: "account_pk" });
        }
        let list = serde_json::to_vec(self).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        let sig = account_key.sign(SignContext::DeviceList, &list);
        Ok(SignedDeviceList { list, sig })
    }

    /// The client's rule: a list is refused if its version is lower than the
    /// highest this client has seen for the account.
    pub fn check_not_rolled_back(&self, highest_seen: u64) -> Result<()> {
        if self.version < highest_seen {
            return Err(Error::Rollback {
                seen: highest_seen,
                got: self.version,
            });
        }
        Ok(())
    }

    /// The hub's rule for the first list of an account (section 8): it is
    /// version 1, and so names no list before it.
    pub fn check_first(&self) -> Result<()> {
        if self.version != 1 || self.prev.is_some() {
            return Err(Error::invalid(
                WHAT,
                "the first list of an account is version 1",
            ));
        }
        Ok(())
    }

    /// The hub's rule for every later list (section 4): the version is
    /// exactly the current one plus 1, and `prev` names the hash of the
    /// current list's exact bytes.
    ///
    /// `current` is the list the hub holds now, as it was signed, and
    /// `current_version` is its version.
    pub fn check_follows(&self, current_version: u64, current: &SignedDeviceList) -> Result<()> {
        if Some(self.version) != current_version.checked_add(1) {
            return Err(Error::invalid(
                WHAT,
                "version is not the current one plus 1",
            ));
        }
        if self.prev != Some(current.hash()) {
            return Err(Error::invalid(
                WHAT,
                "prev is not the hash of the current list",
            ));
        }
        Ok(())
    }
}

/// A device list as it travels and is stored: the exact JSON bytes and the
/// account key's signature over them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedDeviceList {
    /// The exact JSON bytes that were signed.
    pub list: Vec<u8>,
    /// Ed25519 signature by the account key.
    pub sig: Signature,
}

crate::json::strict_deserialize! {
    /// The JSON form of a [`SignedDeviceList`]: `{ "list": "<base64url>", "sig": "<base64url>" }`.
    #[derive(Serialize)]
    struct SignedDeviceListJson {
        list: String,
        sig: Signature,
    }
}

impl Serialize for SignedDeviceList {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        SignedDeviceListJson {
            list: crate::encoding::b64_encode(&self.list),
            sig: self.sig,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SignedDeviceList {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = SignedDeviceListJson::deserialize(deserializer)?;
        let list = b64_decode(WHAT, &json.list).map_err(serde::de::Error::custom)?;
        Ok(Self {
            list,
            sig: json.sig,
        })
    }
}

impl SignedDeviceList {
    /// The SHA-256 of the exact JSON bytes: what the list with the next
    /// version names in `prev` (section 4).
    pub fn hash(&self) -> Sha256Hex {
        Sha256Hex::of(&self.list)
    }

    /// Verifies the signature over the exact bytes with `account_pk`, and only
    /// then reads the list (section 11, requirements 3 and 4).
    ///
    /// `account_pk` is the key the caller already trusts for `handle`: the
    /// pinned key of a contact, the account's own key, or at signup the key
    /// being registered. The list must name the same handle and key.
    pub fn verify(&self, handle: &Handle, account_pk: &VerifyingKey) -> Result<DeviceList> {
        account_pk.verify(SignContext::DeviceList, &self.list, &self.sig)?;
        let list: DeviceList =
            serde_json::from_slice(&self.list).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        list.validate()?;
        if list.account_pk != *account_pk {
            return Err(Error::Mismatch { what: "account_pk" });
        }
        if list.handle != *handle {
            return Err(Error::Mismatch { what: "handle" });
        }
        Ok(list)
    }

    /// What a client does with every list it fetches (section 4): the
    /// signature must verify against the pinned account public key, and the
    /// version must not be lower than `highest_seen`, the highest version this
    /// client has seen for the account. Pass 0 when it has seen none.
    ///
    /// This is the whole rule only for a client that holds no list of the
    /// account: it has nothing to link to, and takes the list the hub gives
    /// it. A client that holds one uses
    /// [`SignedDeviceList::verify_against_held`] or a [`Chain`].
    pub fn verify_not_rolled_back(
        &self,
        handle: &Handle,
        account_pk: &VerifyingKey,
        highest_seen: u64,
    ) -> Result<DeviceList> {
        let list = self.verify(handle, account_pk)?;
        list.check_not_rolled_back(highest_seen)?;
        Ok(list)
    }

    /// What a client does with a list it fetches for an account whose list it
    /// already holds (section 4). Everything
    /// [`SignedDeviceList::verify_not_rolled_back`] checks, and one thing
    /// more: a list with the version of the highest seen is accepted only if
    /// it is that same list, byte for byte.
    ///
    /// `held` is the list the client holds for the account, as it was signed,
    /// and `highest_seen` is its version, which is the highest the client has
    /// seen. The hub takes each version once, so another list with that
    /// version means that the hub lied or that the account key was misused:
    /// the answer is [`Error::VersionReused`], and the client keeps the list
    /// it has.
    ///
    /// The two lists are compared as the bytes that were signed and their
    /// signatures, never as what they say. A list that names the same devices
    /// in other bytes is another list.
    ///
    /// A list with a later version is accepted here only when it is the very
    /// next one and names the held list in `prev`. Every other later list is
    /// [`Error::NotLinked`], also one that is validly signed, and the client
    /// keeps the list it has. A list that is more than one version ahead can
    /// still be the end of an unbroken chain: the client fetches the versions
    /// in between and walks them with a [`Chain`].
    pub fn verify_against_held(
        &self,
        handle: &Handle,
        account_pk: &VerifyingKey,
        highest_seen: u64,
        held: &SignedDeviceList,
    ) -> Result<DeviceList> {
        let list = self.verify_not_rolled_back(handle, account_pk, highest_seen)?;
        if list.version == highest_seen {
            if self != held {
                return Err(Error::VersionReused {
                    version: list.version,
                });
            }
            return Ok(list);
        }
        Chain::from_held(handle, account_pk, highest_seen, held).link(self, list)
    }
}

/// The chain of section 4, walked from the list a client holds.
///
/// A client that holds a list accepts a later version only at the end of an
/// unbroken chain from the list it holds. It starts a chain at that list and
/// gives it every later version in order, up to the one the hub serves as
/// current. Each must verify under the account key, carry the next version
/// number, and name in `prev` the hash of the one before.
///
/// The chain keeps only the version and the hash of the list it stands on,
/// so a long chain costs no more memory than a short one.
#[derive(Clone, Debug)]
pub struct Chain {
    handle: Handle,
    account_pk: VerifyingKey,
    /// The version of the list the client holds, where the chain began.
    held: u64,
    /// The version of the list the chain stands on.
    version: u64,
    /// The hash of the exact bytes of the list the chain stands on.
    hash: Sha256Hex,
}

impl Chain {
    /// Starts a chain at the list a client holds for `handle`.
    ///
    /// `held` is that list as it was signed, and `held_version` its version.
    /// The client verified it when it stored it. `account_pk` is the key the
    /// client has pinned for the account.
    pub fn from_held(
        handle: &Handle,
        account_pk: &VerifyingKey,
        held_version: u64,
        held: &SignedDeviceList,
    ) -> Self {
        Self {
            handle: handle.clone(),
            account_pk: *account_pk,
            held: held_version,
            version: held_version,
            hash: held.hash(),
        }
    }

    /// The version of the list the chain stands on: the held list's at
    /// first, and then that of the last list [`Chain::step`] accepted.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Takes the next list of the chain.
    ///
    /// The signature is verified over the exact bytes first (section 11,
    /// requirement 3). Then the list must carry the version after the one
    /// the chain stands on, and name in `prev` the hash of that one. A list
    /// that does not is [`Error::NotLinked`], and the chain stays where it
    /// was.
    pub fn step(&mut self, next: &SignedDeviceList) -> Result<DeviceList> {
        let list = next.verify(&self.handle, &self.account_pk)?;
        self.link(next, list)
    }

    /// The two rules of a link, for a list that was verified already: `list`
    /// is what verifying `next` returned.
    fn link(&mut self, next: &SignedDeviceList, list: DeviceList) -> Result<DeviceList> {
        let not_linked = Error::NotLinked {
            held: self.held,
            got: list.version,
        };
        if Some(list.version) != self.version.checked_add(1) {
            return Err(not_linked);
        }
        if list.prev != Some(self.hash) {
            return Err(not_linked);
        }
        self.version = list.version;
        self.hash = next.hash();
        Ok(list)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn account_key() -> SigningKey {
        SigningKey::from_seed(&[1u8; 32])
    }

    pub(crate) fn device_key() -> SigningKey {
        SigningKey::from_seed(&[2u8; 32])
    }

    /// A list with this version. Above version 1 it names in `prev` a list
    /// that these tests do not have: a test of the chain makes its lists
    /// with [`DeviceList::next`].
    pub(crate) fn sample_list(version: u64) -> DeviceList {
        DeviceList {
            v: 1,
            handle: Handle::parse("finley").unwrap(),
            account_pk: account_key().verifying_key(),
            version,
            prev: (version != 1).then_some(Sha256Hex([0x11; 32])),
            devices: vec![Device {
                id: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
                name: "macbook".to_owned(),
                sign_pk: device_key().verifying_key(),
                box_pk: B64(vec![5u8; 33]),
                added_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
            }],
            issued_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
        }
    }

    fn handle() -> Handle {
        Handle::parse("finley").unwrap()
    }

    #[test]
    fn json_has_the_members_of_section_4_in_order() {
        let account_pk = account_key().verifying_key().to_b64();
        let sign_pk = device_key().verifying_key().to_b64();
        let box_pk = crate::encoding::b64_encode(&[5u8; 33]);
        let expected = |version: u64, prev: &str| {
            format!(
                "{{\"v\":1,\"handle\":\"finley\",\"account_pk\":\"{account_pk}\",\
                 \"version\":{version},\"prev\":{prev},\
                 \"devices\":[{{\"id\":\"dev_7k2m9q4x1c8p\",\"name\":\"macbook\",\
                 \"sign_pk\":\"{sign_pk}\",\"box_pk\":\"{box_pk}\",\
                 \"added_at\":\"2026-11-23T10:00:00Z\"}}],\"issued_at\":\"2026-11-23T10:00:00Z\"}}"
            )
        };

        let signed = sample_list(3).sign(&account_key()).unwrap();
        let hex = "11".repeat(32);
        assert_eq!(
            String::from_utf8(signed.list).unwrap(),
            expected(3, &format!("\"{hex}\""))
        );
        // Version 1 writes the member too, as `null`.
        let first = sample_list(1).sign(&account_key()).unwrap();
        assert_eq!(String::from_utf8(first.list).unwrap(), expected(1, "null"));
    }

    /// The bytes of `list` as the account key signs them, without the checks
    /// that [`DeviceList::sign`] makes first.
    fn signed_as_it_is(list: &DeviceList) -> SignedDeviceList {
        let bytes = serde_json::to_vec(list).unwrap();
        SignedDeviceList {
            sig: account_key().sign(SignContext::DeviceList, &bytes),
            list: bytes,
        }
    }

    /// Text signed by the account key as a device list.
    fn signed_text(text: &str) -> SignedDeviceList {
        SignedDeviceList {
            list: text.as_bytes().to_vec(),
            sig: account_key().sign(SignContext::DeviceList, text.as_bytes()),
        }
    }

    /// The list that replaces `current`, one second later, with the same
    /// devices and signed.
    fn following(current: &SignedDeviceList) -> SignedDeviceList {
        let list = current
            .verify(&handle(), &account_key().verifying_key())
            .unwrap();
        let issued_at = list.issued_at.plus_seconds(1).unwrap();
        list.next(current, list.devices.clone(), issued_at)
            .unwrap()
            .sign(&account_key())
            .unwrap()
    }

    /// The first `n` lists of an account, each the one that replaces the one
    /// before: versions 1 to `n`, at the indexes 0 to `n - 1`.
    fn chain_of(n: usize) -> Vec<SignedDeviceList> {
        let mut lists = vec![sample_list(1).sign(&account_key()).unwrap()];
        while lists.len() < n {
            lists.push(following(lists.last().unwrap()));
        }
        lists
    }

    #[test]
    fn prev_is_the_sha256_of_the_exact_bytes_of_the_list_before() {
        let first = sample_list(1).sign(&account_key()).unwrap();
        assert_eq!(first.hash(), Sha256Hex::of(&first.list));
        assert_eq!(first.hash().0, crate::sodium::sha256(&first.list));

        let first_list = first
            .verify(&handle(), &account_key().verifying_key())
            .unwrap();
        let at = Timestamp::parse("2026-11-24T10:00:00Z").unwrap();
        let second = first_list.next(&first, Vec::new(), at).unwrap();
        assert_eq!(second.version, 2);
        assert_eq!(second.prev, Some(first.hash()));
        assert_eq!(second.handle, first_list.handle);
        assert_eq!(second.account_pk, first_list.account_pk);
        assert_eq!(second.issued_at, at);
        assert!(second.devices.is_empty());

        // In the JSON it is 64 characters of lower-case hex.
        let signed = second.sign(&account_key()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&signed.list).unwrap();
        assert_eq!(
            json["prev"],
            crate::encoding::hex_encode(&crate::sodium::sha256(&first.list))
        );

        // The hash is of the bytes that were signed, not of what they say:
        // the same list in other bytes has another hash.
        let text = String::from_utf8(first.list.clone()).unwrap();
        let respelled = signed_text(&text.replacen("{\"v\":1,", "{\"v\":1,\"future\":true,", 1));
        assert_ne!(respelled.hash(), first.hash());

        // A version that cannot be followed is refused, not wrapped around.
        let mut last = sample_list(2);
        last.version = u64::MAX;
        let last_signed = last.sign(&account_key()).unwrap();
        assert!(last.next(&last_signed, Vec::new(), at).is_err());
    }

    #[test]
    fn the_first_list_names_no_list_before_it() {
        let list = DeviceList::first(
            handle(),
            account_key().verifying_key(),
            sample_list(1).devices,
            Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
        );
        assert_eq!(list, sample_list(1));
        assert_eq!(list.prev, None);
        assert!(list.check_first().is_ok());
    }

    #[test]
    fn prev_is_null_in_version_1_and_a_hash_in_every_other() {
        let pk = account_key().verifying_key();

        // Version 1 with a hash, and a later version without one.
        let mut first_with_hash = sample_list(1);
        first_with_hash.prev = Some(Sha256Hex([0x11; 32]));
        let mut later_without = sample_list(2);
        later_without.prev = None;
        for list in [first_with_hash, later_without] {
            assert!(list.sign(&account_key()).is_err(), "{list:?}");
            assert!(signed_as_it_is(&list).verify(&handle(), &pk).is_err());
        }
    }

    #[test]
    fn a_list_without_the_member_prev_or_with_a_malformed_one_is_refused() {
        let pk = account_key().verifying_key();
        let hex = "11".repeat(32);
        let first = String::from_utf8(sample_list(1).sign(&account_key()).unwrap().list).unwrap();
        let later = String::from_utf8(sample_list(2).sign(&account_key()).unwrap().list).unwrap();
        assert!(signed_text(&first).verify(&handle(), &pk).is_ok());
        assert!(signed_text(&later).verify(&handle(), &pk).is_ok());

        // The member is not there at all: also in version 1, where it would
        // be `null`.
        let without = first.replacen("\"prev\":null,", "", 1);
        assert_ne!(without, first);
        assert!(signed_text(&without).verify(&handle(), &pk).is_err());
        let without = later.replacen(&format!("\"prev\":\"{hex}\","), "", 1);
        assert_ne!(without, later);
        assert!(signed_text(&without).verify(&handle(), &pk).is_err());

        // It is there, and is not 32 bytes in lower-case hex.
        for bad in [
            "\"\"".to_owned(),
            format!("\"{}\"", "11".repeat(31)),
            format!("\"{}\"", "11".repeat(33)),
            format!("\"{}\"", "AB".repeat(32)),
            format!("\"{}\"", "zz".repeat(32)),
            format!("\"{}\"", crate::encoding::b64_encode(&[0x11; 32])),
            "7".to_owned(),
            "false".to_owned(),
            format!("[\"{hex}\"]"),
        ] {
            let changed = later.replacen(
                &format!("\"prev\":\"{hex}\""),
                &format!("\"prev\":{bad}"),
                1,
            );
            assert_ne!(changed, later);
            assert!(
                signed_text(&changed).verify(&handle(), &pk).is_err(),
                "{bad}"
            );
        }
        // Written twice, it is refused like any member written twice.
        let twice = first.replacen("\"prev\":null,", "\"prev\":null,\"prev\":null,", 1);
        assert!(signed_text(&twice).verify(&handle(), &pk).is_err());
    }

    #[test]
    fn signed_list_verifies_and_returns_the_list() {
        let list = sample_list(1);
        let signed = list.sign(&account_key()).unwrap();
        let verified = signed
            .verify(&handle(), &account_key().verifying_key())
            .unwrap();
        assert_eq!(verified, list);
    }

    #[test]
    fn req_04_bad_signature_is_rejected() {
        let signed = sample_list(1).sign(&account_key()).unwrap();
        let account_pk = account_key().verifying_key();

        let mut changed_sig = signed.clone();
        let mut bytes = *changed_sig.sig.as_bytes();
        bytes[0] ^= 1;
        changed_sig.sig = Signature::from_bytes(bytes);
        assert_eq!(
            changed_sig.verify(&handle(), &account_pk),
            Err(Error::BadSignature)
        );

        // Any change to the bytes breaks the signature, even one that keeps the JSON equivalent.
        let mut reformatted = signed.clone();
        reformatted.list.push(b' ');
        assert_eq!(
            reformatted.verify(&handle(), &account_pk),
            Err(Error::BadSignature)
        );

        let mut swapped_device = signed.clone();
        let text = String::from_utf8(swapped_device.list).unwrap();
        swapped_device.list = text.replace("macbook", "attacker").into_bytes();
        assert_eq!(
            swapped_device.verify(&handle(), &account_pk),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_04_list_signed_by_another_key_is_rejected() {
        // The hub swaps in a list signed by a key it controls.
        let attacker = SigningKey::from_seed(&[9u8; 32]);
        let mut list = sample_list(4);
        list.account_pk = attacker.verifying_key();
        let forged = list.sign(&attacker).unwrap();
        assert_eq!(
            forged.verify(&handle(), &account_key().verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_03_signature_is_checked_before_the_bytes_are_parsed() {
        // Not JSON at all, with a signature that does not verify: the answer is
        // BadSignature, which shows no field was read first.
        let garbage = SignedDeviceList {
            list: b"not json".to_vec(),
            sig: Signature::from_bytes([0u8; 64]),
        };
        assert_eq!(
            garbage.verify(&handle(), &account_key().verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_04_lower_version_is_rejected_by_a_client() {
        let list = sample_list(3);
        assert_eq!(list.check_not_rolled_back(3), Ok(()));
        assert_eq!(list.check_not_rolled_back(2), Ok(()));
        assert_eq!(list.check_not_rolled_back(0), Ok(()));
        assert_eq!(
            list.check_not_rolled_back(4),
            Err(Error::Rollback { seen: 4, got: 3 })
        );
    }

    #[test]
    fn req_04_verify_not_rolled_back_checks_signature_and_version_together() {
        let signed = sample_list(3).sign(&account_key()).unwrap();
        let pk = account_key().verifying_key();
        assert_eq!(
            signed
                .verify_not_rolled_back(&handle(), &pk, 0)
                .unwrap()
                .version,
            3
        );
        assert_eq!(
            signed
                .verify_not_rolled_back(&handle(), &pk, 3)
                .unwrap()
                .version,
            3
        );
        assert_eq!(
            signed.verify_not_rolled_back(&handle(), &pk, 4),
            Err(Error::Rollback { seen: 4, got: 3 })
        );
        let other = SigningKey::from_seed(&[9u8; 32]).verifying_key();
        assert_eq!(
            signed.verify_not_rolled_back(&handle(), &other, 0),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_04_a_list_with_the_version_of_the_one_held_must_be_that_same_list() {
        let pk = account_key().verifying_key();
        let held = sample_list(3).sign(&account_key()).unwrap();

        // The list the client holds, served again: accepted.
        assert_eq!(
            held.verify_against_held(&handle(), &pk, 3, &held)
                .unwrap()
                .version,
            3
        );

        // Another list with that version, signed by the account key: the one
        // from before a revocation with one device more, as a hub that lies
        // would have a new device sign it.
        let mut with_one_more = sample_list(3);
        with_one_more.devices.push(Device {
            id: DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
            name: "the device that was revoked".to_owned(),
            sign_pk: SigningKey::from_seed(&[7u8; 32]).verifying_key(),
            box_pk: B64(vec![6u8; 33]),
            added_at: Timestamp::parse("2026-11-24T10:00:00Z").unwrap(),
        });
        let other = with_one_more.sign(&account_key()).unwrap();
        assert!(other.verify(&handle(), &pk).is_ok(), "it is signed");
        assert_eq!(
            other.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::VersionReused { version: 3 })
        );
        // A client that holds no list has nothing to hold it against.
        assert!(other.verify_not_rolled_back(&handle(), &pk, 3).is_ok());

        // The same devices under another time of signing are other bytes.
        let mut signed_later = sample_list(3);
        signed_later.issued_at = Timestamp::parse("2026-11-23T10:00:01Z").unwrap();
        let signed_later = signed_later.sign(&account_key()).unwrap();
        assert_eq!(
            signed_later.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::VersionReused { version: 3 })
        );
    }

    #[test]
    fn req_04_lists_are_compared_as_signed_bytes_and_not_as_what_they_say() {
        let pk = account_key().verifying_key();
        let held = sample_list(3).sign(&account_key()).unwrap();

        // The same list written with a member this version does not know:
        // it reads as the same list, and is not the same bytes.
        let text = String::from_utf8(held.list.clone()).unwrap();
        let other_bytes = text.replacen("{\"v\":1,", "{\"v\":1,\"future\":true,", 1);
        let respelled = SignedDeviceList {
            sig: account_key().sign(SignContext::DeviceList, other_bytes.as_bytes()),
            list: other_bytes.into_bytes(),
        };
        assert_eq!(
            respelled.verify(&handle(), &pk).unwrap(),
            held.verify(&handle(), &pk).unwrap(),
            "both read as the same list"
        );
        assert_eq!(
            respelled.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::VersionReused { version: 3 })
        );
    }

    #[test]
    fn req_04_the_next_list_is_accepted_and_an_older_or_unsigned_one_is_refused_as_before() {
        let pk = account_key().verifying_key();
        let held = sample_list(3).sign(&account_key()).unwrap();

        // The list that replaces the held one, and names it, is accepted.
        let newer = following(&held);
        assert_eq!(
            newer
                .verify_against_held(&handle(), &pk, 3, &held)
                .unwrap()
                .version,
            4
        );
        // A lower one is a rollback.
        let older = sample_list(2).sign(&account_key()).unwrap();
        assert_eq!(
            older.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::Rollback { seen: 3, got: 2 })
        );
        // The signature comes first: bytes that are not signed by the account
        // key are refused for that, also when they carry the held version.
        let attacker = SigningKey::from_seed(&[9u8; 32]);
        let mut forged = sample_list(3);
        forged.account_pk = attacker.verifying_key();
        let forged = forged.sign(&attacker).unwrap();
        assert_eq!(
            forged.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::BadSignature)
        );
        let mut changed = held.clone();
        changed.list.push(b' ');
        assert_eq!(
            changed.verify_against_held(&handle(), &pk, 3, &held),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_04_a_later_list_that_does_not_name_the_held_one_is_refused() {
        let pk = account_key().verifying_key();
        let lists = chain_of(3);
        let held = &lists[1];

        // The next version, validly signed, naming another list in `prev`:
        // the hash of version 1, of itself, and of nothing this account has.
        for wrong in [lists[0].hash(), lists[2].hash(), Sha256Hex([0x11; 32])] {
            let mut other = lists[2].verify(&handle(), &pk).unwrap();
            other.prev = Some(wrong);
            let other = other.sign(&account_key()).unwrap();
            assert!(other.verify(&handle(), &pk).is_ok(), "it is signed");
            assert_eq!(
                other.verify_against_held(&handle(), &pk, 2, held),
                Err(Error::NotLinked { held: 2, got: 3 })
            );
        }
        // The list that does name it is accepted.
        assert_eq!(
            lists[2]
                .verify_against_held(&handle(), &pk, 2, held)
                .unwrap()
                .version,
            3
        );

        // A higher version that is not the next one is not taken on its
        // word, also when it is signed and names the held list.
        let mut far = lists[2].verify(&handle(), &pk).unwrap();
        far.version = 9;
        far.prev = Some(held.hash());
        let far = far.sign(&account_key()).unwrap();
        assert_eq!(
            far.verify_against_held(&handle(), &pk, 2, held),
            Err(Error::NotLinked { held: 2, got: 9 })
        );

        // The held list in other bytes is another list: its successor does
        // not link to the bytes this client holds.
        let text = String::from_utf8(held.list.clone()).unwrap();
        let respelled = signed_text(&text.replacen("{\"v\":1,", "{\"v\":1,\"future\":true,", 1));
        let after_respelled = following(&respelled);
        assert_eq!(
            after_respelled.verify_against_held(&handle(), &pk, 2, held),
            Err(Error::NotLinked { held: 2, got: 3 })
        );

        // The signature still comes first.
        let mut changed = lists[2].clone();
        changed.list.push(b' ');
        assert_eq!(
            changed.verify_against_held(&handle(), &pk, 2, held),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_04_a_chain_is_walked_one_version_at_a_time_from_the_held_list() {
        let pk = account_key().verifying_key();
        let lists = chain_of(6);

        // A client that holds version 2 reaches version 6 through 3, 4, 5.
        let mut chain = Chain::from_held(&handle(), &pk, 2, &lists[1]);
        assert_eq!(chain.version(), 2);
        for (index, expected) in [(2, 3), (3, 4), (4, 5), (5, 6)] {
            assert_eq!(chain.step(&lists[index]).unwrap().version, expected);
            assert_eq!(chain.version(), expected);
        }

        // A version is left out.
        let mut chain = Chain::from_held(&handle(), &pk, 2, &lists[1]);
        assert_eq!(
            chain.step(&lists[3]),
            Err(Error::NotLinked { held: 2, got: 4 })
        );
        // The chain stays where it was, and still takes the right one.
        assert_eq!(chain.version(), 2);
        assert!(chain.step(&lists[2]).is_ok());
        // A version is given twice, and one from before the held list.
        assert_eq!(
            chain.step(&lists[2]),
            Err(Error::NotLinked { held: 2, got: 3 })
        );
        assert_eq!(
            chain.step(&lists[0]),
            Err(Error::NotLinked { held: 2, got: 1 })
        );
        assert_eq!(chain.version(), 3);
    }

    #[test]
    fn req_04_every_list_of_a_chain_must_verify_and_name_the_one_before() {
        let pk = account_key().verifying_key();
        let lists = chain_of(5);
        let chain_from_2 = || Chain::from_held(&handle(), &pk, 2, &lists[1]);

        // A list in between with the right number that names another list:
        // the branch a hub would have to show to get from the held list to
        // one that does not descend from it.
        let mut branch = lists[2].verify(&handle(), &pk).unwrap();
        branch.prev = Some(lists[0].hash());
        let branch = branch.sign(&account_key()).unwrap();
        assert_eq!(
            chain_from_2().step(&branch),
            Err(Error::NotLinked { held: 2, got: 3 })
        );

        // What follows the branch links to the branch, and so not to the
        // list this client holds: there is no way onto it.
        let after_branch = following(&branch);
        let mut chain = chain_from_2();
        assert!(chain.step(&branch).is_err());
        assert_eq!(
            chain.step(&after_branch),
            Err(Error::NotLinked { held: 2, got: 4 })
        );
        // Through the real version 3 it does not link either.
        let mut chain = chain_from_2();
        assert!(chain.step(&lists[2]).is_ok());
        assert_eq!(
            chain.step(&after_branch),
            Err(Error::NotLinked { held: 2, got: 4 })
        );

        // A list in between whose signature does not verify, or that another
        // key signed, stops the chain.
        let mut unsigned = lists[2].clone();
        unsigned.list.push(b' ');
        assert_eq!(chain_from_2().step(&unsigned), Err(Error::BadSignature));
        let attacker = SigningKey::from_seed(&[9u8; 32]);
        let mut forged = lists[2].verify(&handle(), &pk).unwrap();
        forged.account_pk = attacker.verifying_key();
        let forged = forged.sign(&attacker).unwrap();
        assert_eq!(chain_from_2().step(&forged), Err(Error::BadSignature));

        // A list of another account, signed by this account's key.
        let mut other_account = lists[2].verify(&handle(), &pk).unwrap();
        other_account.handle = Handle::parse("elena").unwrap();
        let other_account = other_account.sign(&account_key()).unwrap();
        assert_eq!(
            chain_from_2().step(&other_account),
            Err(Error::Mismatch { what: "handle" })
        );
    }

    #[test]
    fn hub_accepts_only_the_next_version_that_names_the_current_list() {
        let lists = chain_of(4);
        let pk = account_key().verifying_key();
        let read = |index: usize| lists[index].verify(&handle(), &pk).unwrap();

        // The first list of an account is version 1.
        assert!(read(0).check_first().is_ok());
        assert!(read(1).check_first().is_err());
        assert!(sample_list(2).check_first().is_err());

        // Version 4 follows version 3, and nothing else does.
        assert!(read(3).check_follows(3, &lists[2]).is_ok());
        assert!(read(2).check_follows(3, &lists[2]).is_err());
        assert!(read(1).check_follows(3, &lists[2]).is_err());
        assert!(read(0).check_follows(3, &lists[2]).is_err());
        let mut far = read(3);
        far.version = 5;
        assert!(far.check_follows(3, &lists[2]).is_err());
        assert!(read(0).check_follows(u64::MAX, &lists[2]).is_err());

        // The right version that names another list than the current one.
        for wrong in [lists[1].hash(), lists[3].hash(), Sha256Hex([0x11; 32])] {
            let mut other = read(3);
            other.prev = Some(wrong);
            assert!(other.check_follows(3, &lists[2]).is_err());
        }
        // The current list in other bytes is not the current list.
        let text = String::from_utf8(lists[2].list.clone()).unwrap();
        let respelled = signed_text(&text.replacen("{\"v\":1,", "{\"v\":1,\"future\":true,", 1));
        assert!(read(3).check_follows(3, &respelled).is_err());
        assert!(
            following(&respelled)
                .verify(&handle(), &pk)
                .unwrap()
                .check_follows(3, &respelled)
                .is_ok()
        );
    }

    #[test]
    fn list_must_name_the_expected_handle_and_key() {
        let signed = sample_list(1).sign(&account_key()).unwrap();
        assert_eq!(
            signed.verify(
                &Handle::parse("elena").unwrap(),
                &account_key().verifying_key()
            ),
            Err(Error::Mismatch { what: "handle" })
        );

        // A list whose account_pk member differs from the key that signed it.
        let mut list = sample_list(1);
        list.account_pk = device_key().verifying_key();
        let bytes = serde_json::to_vec(&list).unwrap();
        let signed = SignedDeviceList {
            sig: account_key().sign(SignContext::DeviceList, &bytes),
            list: bytes,
        };
        assert_eq!(
            signed.verify(&handle(), &account_key().verifying_key()),
            Err(Error::Mismatch { what: "account_pk" })
        );
        assert_eq!(
            list.sign(&account_key()).unwrap_err(),
            Error::Mismatch { what: "account_pk" },
            "sign refuses a key that does not match the list"
        );
    }

    #[test]
    fn invalid_lists_are_refused_when_signing_and_verifying() {
        let mut cases: Vec<DeviceList> = Vec::new();
        let mut list = sample_list(1);
        list.v = 2;
        cases.push(list);
        cases.push(sample_list(0));
        let mut list = sample_list(1);
        list.devices.push(list.devices[0].clone());
        cases.push(list);
        let mut list = sample_list(1);
        list.devices[0].name = String::new();
        cases.push(list);
        let mut list = sample_list(1);
        list.devices[0].name = "n".repeat(65);
        cases.push(list);
        let mut list = sample_list(1);
        list.devices[0].name = "line\nbreak".to_owned();
        cases.push(list);
        let mut list = sample_list(1);
        list.devices[0].name = "line\u{2028}separator".to_owned();
        cases.push(list);
        // Section 4: none of the direction controls U+202A to U+202E and
        // U+2066 to U+2069.
        for control in ('\u{202A}'..='\u{202E}').chain('\u{2066}'..='\u{2069}') {
            let mut list = sample_list(1);
            list.devices[0].name = format!("mac{control}book");
            cases.push(list);
        }
        let mut list = sample_list(1);
        list.devices[0].box_pk = B64(vec![5u8; 32]);
        cases.push(list);

        assert_eq!(cases.len(), 17);
        for list in cases {
            assert!(list.sign(&account_key()).is_err(), "{list:?}");
            // Even when correctly signed, an invalid list is refused on the way in.
            let bytes = serde_json::to_vec(&list).unwrap();
            let signed = SignedDeviceList {
                sig: account_key().sign(SignContext::DeviceList, &bytes),
                list: bytes,
            };
            assert!(
                signed
                    .verify(&handle(), &account_key().verifying_key())
                    .is_err()
            );
        }
    }

    #[test]
    fn a_device_name_is_checked_on_its_own_as_in_a_list() {
        for ok in ["m", "macbook", "build server 2", &"n".repeat(64), "büro"] {
            assert!(validate_device_name(ok).is_ok(), "{ok:?}");
        }
        let too_long = "n".repeat(65);
        for bad in [
            "",
            too_long.as_str(),
            "mac\nbook",
            "mac\tbook",
            "mac\u{1b}[2Jbook",
            "mac\u{2028}book",
            "mac\u{2029}book",
            "mac\u{202A}book",
            "mac\u{202E}book",
            "\u{2066}macbook\u{2069}",
            "mac\u{2067}book",
        ] {
            assert!(validate_device_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_device_name_in_a_right_to_left_script_needs_no_direction_control() {
        let mut list = sample_list(1);
        list.devices[0].name =
            "\u{645}\u{643}\u{62a}\u{628} \u{5de}\u{5d7}\u{5e9}\u{5d1}".to_owned();
        let signed = list.sign(&account_key()).unwrap();
        assert_eq!(
            signed
                .verify(&handle(), &account_key().verifying_key())
                .unwrap(),
            list
        );
        // The characters beside the two ranges are not direction controls.
        for neighbour in ['\u{2027}', '\u{202F}', '\u{2065}', '\u{206A}'] {
            let mut list = sample_list(1);
            list.devices[0].name = format!("mac{neighbour}book");
            assert!(list.sign(&account_key()).is_ok(), "{neighbour:?}");
        }
    }

    #[test]
    fn an_empty_list_is_valid() {
        let mut list = sample_list(2);
        list.devices.clear();
        let signed = list.sign(&account_key()).unwrap();
        assert!(
            signed
                .verify(&handle(), &account_key().verifying_key())
                .is_ok()
        );
    }

    #[test]
    fn unknown_members_are_ignored_and_duplicates_refused() {
        let list = sample_list(1);
        let text = String::from_utf8(serde_json::to_vec(&list).unwrap()).unwrap();
        let sign = |text: &str| SignedDeviceList {
            list: text.as_bytes().to_vec(),
            sig: account_key().sign(SignContext::DeviceList, text.as_bytes()),
        };
        let pk = account_key().verifying_key();

        let with_extra = text.replacen("{\"v\":1,", "{\"v\":1,\"future\":true,", 1);
        assert_eq!(sign(&with_extra).verify(&handle(), &pk).unwrap(), list);

        for bad in [
            text.replacen("\"version\":1,", "\"version\":1,\"version\":9,", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"future\":1,\"future\":2,", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"future\":{\"a\":1,\"a\":2},", 1),
            text.replacen(
                "\"name\":\"macbook\",",
                "\"name\":\"macbook\",\"name\":\"x\",",
                1,
            ),
        ] {
            assert!(sign(&bad).verify(&handle(), &pk).is_err(), "{bad}");
        }
    }

    #[test]
    fn device_lookup_finds_by_id() {
        let list = sample_list(1);
        assert!(
            list.device(&DeviceId::parse("dev_7k2m9q4x1c8p").unwrap())
                .is_some()
        );
        assert!(
            list.device(&DeviceId::parse("dev_000000000000").unwrap())
                .is_none()
        );
    }

    #[test]
    fn travels_as_base64url_list_and_signature() {
        let signed = sample_list(1).sign(&account_key()).unwrap();
        let json = serde_json::to_value(&signed).unwrap();
        assert_eq!(json["list"], crate::encoding::b64_encode(&signed.list));
        assert_eq!(json["sig"], signed.sig.to_b64());
        let back: SignedDeviceList = serde_json::from_value(json).unwrap();
        assert_eq!(back, signed);
    }
}
