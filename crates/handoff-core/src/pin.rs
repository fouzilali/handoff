//! Contact pins and their removals (section 4).
//!
//! A pin records that one of the owner's devices verified a contact's account
//! public key. The verifying device signs it, and the hub stores it so the
//! owner's other devices can fetch it.
//!
//! A removal records that a person removed a contact on one of the owner's
//! devices. That device signs it, and the hub stores it in the place of the
//! pin, so that the owner's other devices drop the contact and the hub
//! cannot bring it back with the old pin.

use serde::{Deserialize, Serialize};

use crate::devicelist::DeviceList;
use crate::encoding::{b64_decode, b64_encode};
use crate::error::{Error, Result};
use crate::ids::{DeviceId, Handle};
use crate::keys::{SignContext, Signature, SigningKey, VerifyingKey};
use crate::time::Timestamp;

const WHAT: &str = "pin";
const WHAT_REMOVAL: &str = "removal";

crate::json::strict_deserialize! {
    /// The record `{owner, contact, contact_account_pk, created_at}`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct Pin {
        /// The account that holds this pin.
        pub owner: Handle,
        /// The account whose key was verified.
        pub contact: Handle,
        /// The contact's account public key.
        pub contact_account_pk: VerifyingKey,
        /// When the key was verified.
        pub created_at: Timestamp,
    }
}

impl Pin {
    /// Serialises the record and signs it with the key of the device that
    /// verified the contact.
    pub fn sign(&self, signer: &DeviceId, device_key: &SigningKey) -> Result<SignedPin> {
        let pin = serde_json::to_vec(self).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        let sig = device_key.sign(SignContext::Pin, &pin);
        Ok(SignedPin {
            pin,
            sig,
            signer: signer.clone(),
        })
    }
}

/// A pin as it travels and is stored: the exact JSON bytes, the signature and
/// the id of the signing device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPin {
    /// The exact JSON bytes that were signed.
    pub pin: Vec<u8>,
    /// Ed25519 signature by `signer`.
    pub sig: Signature,
    /// The device that verified the contact and signed the pin.
    pub signer: DeviceId,
}

crate::json::strict_deserialize! {
    #[derive(Serialize)]
    struct SignedPinJson {
        pin: String,
        sig: Signature,
        signer: DeviceId,
    }
}

impl Serialize for SignedPin {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        SignedPinJson {
            pin: b64_encode(&self.pin),
            sig: self.sig,
            signer: self.signer.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SignedPin {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = SignedPinJson::deserialize(deserializer)?;
        let pin = b64_decode(WHAT, &json.pin).map_err(serde::de::Error::custom)?;
        Ok(Self {
            pin,
            sig: json.sig,
            signer: json.signer,
        })
    }
}

impl SignedPin {
    /// Verifies the pin against the owner's current, verified device list.
    ///
    /// Section 4: a device accepts a pin only if its signer is on the device's
    /// own current device list. The signature is checked over the exact bytes
    /// before the record is read.
    pub fn verify(&self, owner_devices: &DeviceList) -> Result<Pin> {
        let device = owner_devices
            .device(&self.signer)
            .ok_or(Error::Mismatch { what: "signer" })?;
        device
            .sign_pk
            .verify(SignContext::Pin, &self.pin, &self.sig)?;
        let pin: Pin =
            serde_json::from_slice(&self.pin).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        if pin.owner != owner_devices.handle {
            return Err(Error::Mismatch { what: "owner" });
        }
        Ok(pin)
    }
}

crate::json::strict_deserialize! {
    /// The record `{owner, contact, removed_at}`: a person removed a contact.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct Removal {
        /// The account that removed the contact.
        pub owner: Handle,
        /// The account that is no longer a contact.
        pub contact: Handle,
        /// When the contact was removed. A pin for this contact whose
        /// `created_at` is not later than this does not bring the contact back.
        pub removed_at: Timestamp,
    }
}

impl Removal {
    /// Serialises the record and signs it with the key of the device the
    /// person removed the contact on.
    pub fn sign(&self, signer: &DeviceId, device_key: &SigningKey) -> Result<SignedRemoval> {
        let removal =
            serde_json::to_vec(self).map_err(|e| Error::invalid(WHAT_REMOVAL, e.to_string()))?;
        let sig = device_key.sign(SignContext::Unpin, &removal);
        Ok(SignedRemoval {
            removal,
            sig,
            signer: signer.clone(),
        })
    }
}

/// A removal as it travels and is stored: the exact JSON bytes, the
/// signature and the id of the signing device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRemoval {
    /// The exact JSON bytes that were signed.
    pub removal: Vec<u8>,
    /// Ed25519 signature by `signer`.
    pub sig: Signature,
    /// The device the contact was removed on, which signed the removal.
    pub signer: DeviceId,
}

crate::json::strict_deserialize! {
    #[derive(Serialize)]
    struct SignedRemovalJson {
        removal: String,
        sig: Signature,
        signer: DeviceId,
    }
}

impl Serialize for SignedRemoval {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        SignedRemovalJson {
            removal: b64_encode(&self.removal),
            sig: self.sig,
            signer: self.signer.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SignedRemoval {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = SignedRemovalJson::deserialize(deserializer)?;
        let removal = b64_decode(WHAT_REMOVAL, &json.removal).map_err(serde::de::Error::custom)?;
        Ok(Self {
            removal,
            sig: json.sig,
            signer: json.signer,
        })
    }
}

impl SignedRemoval {
    /// Verifies the removal against the owner's current, verified device
    /// list.
    ///
    /// Section 4: a device accepts a removal only if its signer is on the
    /// device's own current device list. The signature is checked over the
    /// exact bytes before the record is read.
    pub fn verify(&self, owner_devices: &DeviceList) -> Result<Removal> {
        let device = owner_devices
            .device(&self.signer)
            .ok_or(Error::Mismatch { what: "signer" })?;
        device
            .sign_pk
            .verify(SignContext::Unpin, &self.removal, &self.sig)?;
        let removal: Removal = serde_json::from_slice(&self.removal)
            .map_err(|e| Error::invalid(WHAT_REMOVAL, e.to_string()))?;
        if removal.owner != owner_devices.handle {
            return Err(Error::Mismatch { what: "owner" });
        }
        Ok(removal)
    }
}

/// What `PUT /v1/contacts/:handle` takes (section 8): a signed pin,
/// `{ "pin", "sig", "signer" }`, or a signed removal,
/// `{ "removal", "sig", "signer" }`.
///
/// A body that holds both a `pin` and a `removal`, or neither, is neither of
/// the two and is not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContactRecord {
    /// A signed pin: the handle is a contact.
    Pin(SignedPin),
    /// A signed removal: the contact was removed.
    Removal(SignedRemoval),
}

crate::json::strict_deserialize! {
    #[derive(Serialize)]
    struct ContactRecordJson {
        #[serde(default)]
        pin: Option<String>,
        #[serde(default)]
        removal: Option<String>,
        sig: Signature,
        signer: DeviceId,
    }
}

impl Serialize for ContactRecord {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Pin(pin) => pin.serialize(serializer),
            Self::Removal(removal) => removal.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ContactRecord {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = ContactRecordJson::deserialize(deserializer)?;
        match (json.pin, json.removal) {
            (Some(pin), None) => Ok(Self::Pin(SignedPin {
                pin: b64_decode(WHAT, &pin).map_err(serde::de::Error::custom)?,
                sig: json.sig,
                signer: json.signer,
            })),
            (None, Some(removal)) => Ok(Self::Removal(SignedRemoval {
                removal: b64_decode(WHAT_REMOVAL, &removal).map_err(serde::de::Error::custom)?,
                sig: json.sig,
                signer: json.signer,
            })),
            _ => Err(serde::de::Error::custom(
                "exactly one of `pin` and `removal` is expected",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devicelist::tests::{device_key, sample_list};

    fn signer() -> DeviceId {
        DeviceId::parse("dev_7k2m9q4x1c8p").unwrap()
    }

    fn sample_pin() -> Pin {
        Pin {
            owner: Handle::parse("finley").unwrap(),
            contact: Handle::parse("elena").unwrap(),
            contact_account_pk: SigningKey::from_seed(&[7u8; 32]).verifying_key(),
            created_at: Timestamp::parse("2026-11-23T10:05:00Z").unwrap(),
        }
    }

    #[test]
    fn json_is_exactly_the_record_of_section_4() {
        let signed = sample_pin().sign(&signer(), &device_key()).unwrap();
        let pk = SigningKey::from_seed(&[7u8; 32]).verifying_key().to_b64();
        assert_eq!(
            String::from_utf8(signed.pin).unwrap(),
            format!(
                "{{\"owner\":\"finley\",\"contact\":\"elena\",\"contact_account_pk\":\"{pk}\",\
                 \"created_at\":\"2026-11-23T10:05:00Z\"}}"
            )
        );
    }

    #[test]
    fn pin_signed_by_a_listed_device_verifies() {
        let signed = sample_pin().sign(&signer(), &device_key()).unwrap();
        assert_eq!(signed.verify(&sample_list(1)).unwrap(), sample_pin());
    }

    #[test]
    fn pin_whose_signer_is_not_on_the_list_is_rejected() {
        let revoked = DeviceId::parse("dev_000000000000").unwrap();
        let signed = sample_pin().sign(&revoked, &device_key()).unwrap();
        assert_eq!(
            signed.verify(&sample_list(1)),
            Err(Error::Mismatch { what: "signer" })
        );
    }

    #[test]
    fn pin_with_changed_bytes_signature_or_key_is_rejected() {
        let list = sample_list(1);
        let signed = sample_pin().sign(&signer(), &device_key()).unwrap();

        // The hub swaps the pinned key.
        let mut swapped = signed.clone();
        let attacker_pk = SigningKey::from_seed(&[9u8; 32]).verifying_key().to_b64();
        let honest_pk = SigningKey::from_seed(&[7u8; 32]).verifying_key().to_b64();
        swapped.pin = String::from_utf8(swapped.pin)
            .unwrap()
            .replace(&honest_pk, &attacker_pk)
            .into_bytes();
        assert_eq!(swapped.verify(&list), Err(Error::BadSignature));

        // Signed by a key other than the named signer's.
        let forged = sample_pin()
            .sign(&signer(), &SigningKey::from_seed(&[9u8; 32]))
            .unwrap();
        assert_eq!(forged.verify(&list), Err(Error::BadSignature));

        // A signature made for another context.
        let mut wrong_context = signed.clone();
        wrong_context.sig = device_key().sign(SignContext::Message, &signed.pin);
        assert_eq!(wrong_context.verify(&list), Err(Error::BadSignature));
    }

    #[test]
    fn pin_owned_by_another_account_is_rejected() {
        let mut pin = sample_pin();
        pin.owner = Handle::parse("mallory").unwrap();
        let signed = pin.sign(&signer(), &device_key()).unwrap();
        assert_eq!(
            signed.verify(&sample_list(1)),
            Err(Error::Mismatch { what: "owner" })
        );
    }

    #[test]
    fn req_03_signature_is_checked_before_the_record_is_parsed() {
        let garbage = SignedPin {
            pin: b"not json".to_vec(),
            sig: Signature::from_bytes([0u8; 64]),
            signer: signer(),
        };
        assert_eq!(garbage.verify(&sample_list(1)), Err(Error::BadSignature));
    }

    fn sample_removal() -> Removal {
        Removal {
            owner: Handle::parse("finley").unwrap(),
            contact: Handle::parse("elena").unwrap(),
            removed_at: Timestamp::parse("2026-11-24T09:00:00Z").unwrap(),
        }
    }

    #[test]
    fn removal_json_is_exactly_the_record_of_section_4() {
        let signed = sample_removal().sign(&signer(), &device_key()).unwrap();
        assert_eq!(
            String::from_utf8(signed.removal).unwrap(),
            "{\"owner\":\"finley\",\"contact\":\"elena\",\"removed_at\":\"2026-11-24T09:00:00Z\"}"
        );
    }

    #[test]
    fn removal_is_signed_over_the_unpin_context_a_line_feed_and_the_exact_bytes() {
        let signed = sample_removal().sign(&signer(), &device_key()).unwrap();
        let mut bytes = b"handoff-unpin-v1\n".to_vec();
        bytes.extend_from_slice(&signed.removal);
        let (_, secret) = crate::sodium::sign_seed_keypair(&[2u8; 32]);
        assert_eq!(
            device_key().verifying_key(),
            SigningKey::from_seed(&[2u8; 32]).verifying_key(),
            "the sample device key is made from this seed"
        );
        assert_eq!(
            signed.sig.as_bytes(),
            &crate::sodium::sign_detached(&bytes, &secret)
        );
    }

    #[test]
    fn removal_signed_by_a_listed_device_verifies() {
        let signed = sample_removal().sign(&signer(), &device_key()).unwrap();
        assert_eq!(signed.verify(&sample_list(1)).unwrap(), sample_removal());
    }

    #[test]
    fn removal_whose_signer_is_not_on_the_list_is_rejected() {
        let revoked = DeviceId::parse("dev_000000000000").unwrap();
        let signed = sample_removal().sign(&revoked, &device_key()).unwrap();
        assert_eq!(
            signed.verify(&sample_list(1)),
            Err(Error::Mismatch { what: "signer" })
        );
    }

    #[test]
    fn removal_with_changed_bytes_signature_or_context_is_rejected() {
        let list = sample_list(1);
        let signed = sample_removal().sign(&signer(), &device_key()).unwrap();

        // The hub moves the removal to another contact, or to an earlier time.
        for (from, to) in [("elena", "elda2"), ("2026-11-24", "2026-11-20")] {
            let mut changed = signed.clone();
            changed.removal = String::from_utf8(changed.removal)
                .unwrap()
                .replace(from, to)
                .into_bytes();
            assert_eq!(changed.verify(&list), Err(Error::BadSignature), "{from}");
        }

        // Signed by a key other than the named signer's.
        let forged = sample_removal()
            .sign(&signer(), &SigningKey::from_seed(&[9u8; 32]))
            .unwrap();
        assert_eq!(forged.verify(&list), Err(Error::BadSignature));

        // A signature made under the pin's context does not make a removal,
        // and a removal's signature does not make a pin.
        let mut as_pin = signed.clone();
        as_pin.sig = device_key().sign(SignContext::Pin, &signed.removal);
        assert_eq!(as_pin.verify(&list), Err(Error::BadSignature));
        let pin = sample_pin().sign(&signer(), &device_key()).unwrap();
        let pin_as_removal = SignedRemoval {
            removal: pin.pin.clone(),
            sig: pin.sig,
            signer: pin.signer.clone(),
        };
        assert_eq!(pin_as_removal.verify(&list), Err(Error::BadSignature));
        let removal_as_pin = SignedPin {
            pin: signed.removal.clone(),
            sig: signed.sig,
            signer: signed.signer.clone(),
        };
        assert_eq!(removal_as_pin.verify(&list), Err(Error::BadSignature));
    }

    #[test]
    fn removal_owned_by_another_account_is_rejected() {
        let mut removal = sample_removal();
        removal.owner = Handle::parse("mallory").unwrap();
        let signed = removal.sign(&signer(), &device_key()).unwrap();
        assert_eq!(
            signed.verify(&sample_list(1)),
            Err(Error::Mismatch { what: "owner" })
        );
    }

    #[test]
    fn req_03_a_removals_signature_is_checked_before_the_record_is_parsed() {
        let garbage = SignedRemoval {
            removal: b"not json".to_vec(),
            sig: Signature::from_bytes([0u8; 64]),
            signer: signer(),
        };
        assert_eq!(garbage.verify(&sample_list(1)), Err(Error::BadSignature));
        // Signed bytes that are not a removal are refused as malformed.
        let signed_garbage = SignedRemoval {
            removal: b"not json".to_vec(),
            sig: device_key().sign(SignContext::Unpin, b"not json"),
            signer: signer(),
        };
        assert!(matches!(
            signed_garbage.verify(&sample_list(1)),
            Err(Error::Invalid { .. })
        ));
    }

    #[test]
    fn removal_travels_as_base64url_removal_signature_and_signer() {
        let signed = sample_removal().sign(&signer(), &device_key()).unwrap();
        let json = serde_json::to_value(&signed).unwrap();
        assert_eq!(json["removal"], b64_encode(&signed.removal));
        assert_eq!(json["sig"], signed.sig.to_b64());
        assert_eq!(json["signer"], "dev_7k2m9q4x1c8p");
        assert_eq!(json.as_object().unwrap().len(), 3);
        let back: SignedRemoval = serde_json::from_value(json).unwrap();
        assert_eq!(back, signed);
    }

    #[test]
    fn a_contact_record_is_a_pin_or_a_removal_and_never_both() {
        let pin = sample_pin().sign(&signer(), &device_key()).unwrap();
        let removal = sample_removal().sign(&signer(), &device_key()).unwrap();

        let pin_json = serde_json::to_value(&pin).unwrap();
        let removal_json = serde_json::to_value(&removal).unwrap();
        assert_eq!(
            serde_json::from_value::<ContactRecord>(pin_json.clone()).unwrap(),
            ContactRecord::Pin(pin.clone())
        );
        assert_eq!(
            serde_json::from_value::<ContactRecord>(removal_json.clone()).unwrap(),
            ContactRecord::Removal(removal.clone())
        );
        // Each is written as it was read.
        assert_eq!(
            serde_json::to_value(ContactRecord::Pin(pin)).unwrap(),
            pin_json
        );
        assert_eq!(
            serde_json::to_value(ContactRecord::Removal(removal)).unwrap(),
            removal_json
        );

        // Both members, or neither: not a record.
        let mut both = pin_json.clone();
        both["removal"] = removal_json["removal"].clone();
        assert!(serde_json::from_value::<ContactRecord>(both).is_err());
        let mut neither = pin_json;
        neither.as_object_mut().unwrap().remove("pin");
        assert!(serde_json::from_value::<ContactRecord>(neither).is_err());
    }

    #[test]
    fn travels_as_base64url_pin_signature_and_signer() {
        let signed = sample_pin().sign(&signer(), &device_key()).unwrap();
        let json = serde_json::to_value(&signed).unwrap();
        assert_eq!(json["pin"], b64_encode(&signed.pin));
        assert_eq!(json["sig"], signed.sig.to_b64());
        assert_eq!(json["signer"], "dev_7k2m9q4x1c8p");
        let back: SignedPin = serde_json::from_value(json).unwrap();
        assert_eq!(back, signed);
    }

    #[test]
    fn duplicate_json_keys_in_pins_removals_and_contact_records_are_rejected() {
        let list = sample_list(1);
        let pin = sample_pin().sign(&signer(), &device_key()).unwrap();
        let pin_text = String::from_utf8(pin.pin.clone()).unwrap();
        for bad in [
            pin_text.replacen(
                "\"owner\":\"finley\",",
                "\"owner\":\"finley\",\"owner\":\"finley\",",
                1,
            ),
            pin_text.replacen(
                "\"owner\":\"finley\",",
                "\"owner\":\"finley\",\"x\":1,\"x\":2,",
                1,
            ),
        ] {
            let signed = SignedPin {
                pin: bad.as_bytes().to_vec(),
                sig: device_key().sign(SignContext::Pin, bad.as_bytes()),
                signer: signer(),
            };
            assert!(signed.verify(&list).is_err(), "{bad}");
        }

        let removal = sample_removal().sign(&signer(), &device_key()).unwrap();
        let rem_text = String::from_utf8(removal.removal.clone()).unwrap();
        for bad in [
            rem_text.replacen(
                "\"owner\":\"finley\",",
                "\"owner\":\"finley\",\"owner\":\"finley\",",
                1,
            ),
            rem_text.replacen(
                "\"owner\":\"finley\",",
                "\"owner\":\"finley\",\"x\":1,\"x\":2,",
                1,
            ),
        ] {
            let signed = SignedRemoval {
                removal: bad.as_bytes().to_vec(),
                sig: device_key().sign(SignContext::Unpin, bad.as_bytes()),
                signer: signer(),
            };
            assert!(signed.verify(&list).is_err(), "{bad}");
        }

        let wire_pin = serde_json::to_string(&pin).unwrap();
        let dup_wire = wire_pin.replacen("\"signer\":", "\"x\":1,\"x\":2,\"signer\":", 1);
        assert!(serde_json::from_str::<SignedPin>(&dup_wire).is_err());
        assert!(serde_json::from_str::<ContactRecord>(&dup_wire).is_err());
        let dup_pin_field = wire_pin.replacen("\"pin\":", "\"pin\":\"AA\",\"pin\":", 1);
        assert!(serde_json::from_str::<ContactRecord>(&dup_pin_field).is_err());
    }
}
