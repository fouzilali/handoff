//! The signed envelope of section 6: the part of a message the hub can read.
//!
//! The sending device signs `handoff-msg-v1`, a line feed and the exact JSON
//! bytes. Those bytes are kept unchanged from sender to hub to recipient, and
//! are never re-serialised before a signature check.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::crypto::encrypted_file_size;
use crate::devicelist::DeviceList;
use crate::encoding::{B64, Sha256Hex, b64_decode, b64_encode};
use crate::error::{Error, Result};
use crate::header::{Header, MAX_ATTACHMENT_BYTES, MAX_EXPIRY_SECONDS, Status};
use crate::ids::{Address, BlobId, DeviceId, MessageId};
use crate::keys::{SignContext, Signature, SigningKey, VerifyingKey};
use crate::time::Timestamp;

const WHAT: &str = "envelope";

crate::json::strict_deserialize! {
    /// One encrypted attachment, as named in the envelope.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct BlobRef {
        /// The blob's id on the hub.
        pub id: BlobId,
        /// Length of the encrypted file in bytes.
        pub size: u64,
        /// SHA-256 of the encrypted file.
        pub sha256: Sha256Hex,
    }
}

crate::json::strict_deserialize! {
    /// The message key, encrypted for one device through its ratchet session.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct KeyEntry {
        /// libsignal's own message type number.
        #[serde(rename = "type")]
        pub message_type: u8,
        /// The ratchet message in libsignal's serialisation.
        pub body: B64,
    }
}

crate::json::strict_deserialize! {
    /// The envelope of section 6.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct Envelope {
        /// Format version, always 1.
        pub v: u32,
        /// The message id.
        pub id: MessageId,
        /// The id of the first message in the conversation.
        pub thread: MessageId,
        /// The id of the message being answered, on replies.
        pub re: Option<MessageId>,
        /// The reply status, on replies that carry one.
        pub status: Option<Status>,
        /// The sender's address.
        pub from: Address,
        /// The device that signed this envelope.
        pub from_device: DeviceId,
        /// The recipient's address.
        pub to: Address,
        /// When the message was written.
        pub created_at: Timestamp,
        /// When the message expires.
        pub expires_at: Timestamp,
        /// SHA-256 of the encrypted body.
        pub body_sha256: Sha256Hex,
        /// The encrypted attachments, in the order of the header's list.
        pub blobs: Vec<BlobRef>,
        /// The message key for each device that may read the message.
        #[serde(deserialize_with = "keys_without_duplicates")]
        pub keys: BTreeMap<DeviceId, KeyEntry>,
    }
}

/// Reads `keys`, refusing an object that names one device twice. serde's own
/// map reader would silently keep the last entry.
fn keys_without_duplicates<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<DeviceId, KeyEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Keys;

    impl<'de> serde::de::Visitor<'de> for Keys {
        type Value = BTreeMap<DeviceId, KeyEntry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with one ratchet message for each device id")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut keys = BTreeMap::new();
            while let Some((device, entry)) = map.next_entry::<DeviceId, KeyEntry>()? {
                if keys.insert(device, entry).is_some() {
                    return Err(serde::de::Error::custom(
                        "a device id appears twice in keys",
                    ));
                }
            }
            Ok(keys)
        }
    }

    deserializer.deserialize_map(Keys)
}

impl Envelope {
    /// Builds the envelope for a message from its header.
    pub fn for_message(
        header: &Header,
        from_device: DeviceId,
        encrypted_body: &[u8],
        blobs: Vec<BlobRef>,
        keys: BTreeMap<DeviceId, KeyEntry>,
    ) -> Result<Self> {
        let envelope = Self {
            v: 1,
            id: header.id.clone(),
            thread: header.thread.clone(),
            re: header.re.clone(),
            status: header.status,
            from: header.from.clone(),
            from_device,
            to: header.to.clone(),
            created_at: header.created,
            expires_at: header.expires_at()?,
            body_sha256: Sha256Hex::of(encrypted_body),
            blobs,
            keys,
        };
        envelope.validate()?;
        envelope.check_header(header)?;
        Ok(envelope)
    }

    /// Checks the rules an envelope must satisfy on its own.
    pub fn validate(&self) -> Result<()> {
        if self.v != 1 {
            return Err(Error::invalid(WHAT, "unsupported v"));
        }
        match &self.re {
            None => {
                if self.thread != self.id {
                    return Err(Error::invalid(
                        WHAT,
                        "thread must equal id when there is no re",
                    ));
                }
                if self.status.is_some() {
                    return Err(Error::invalid(WHAT, "status is only allowed with re"));
                }
            }
            Some(re) => {
                if *re == self.id || self.thread == self.id {
                    return Err(Error::invalid(
                        WHAT,
                        "a reply cannot answer or start itself",
                    ));
                }
            }
        }
        let lifetime = self.expires_at.unix() - self.created_at.unix();
        if lifetime <= 0 {
            return Err(Error::invalid(WHAT, "expires_at is not after created_at"));
        }
        if lifetime > MAX_EXPIRY_SECONDS {
            return Err(Error::invalid(
                WHAT,
                "expires_at is more than 30 days after created_at",
            ));
        }
        let min_blob = encrypted_file_size(0);
        let max_blob = encrypted_file_size(MAX_ATTACHMENT_BYTES);
        for (index, blob) in self.blobs.iter().enumerate() {
            if blob.size < min_blob {
                return Err(Error::invalid(
                    WHAT,
                    "blob is smaller than an encrypted empty file",
                ));
            }
            if blob.size > max_blob {
                return Err(Error::TooLarge {
                    what: "blob",
                    limit: max_blob,
                });
            }
            if self.blobs[..index]
                .iter()
                .any(|earlier| earlier.id == blob.id)
            {
                return Err(Error::invalid(WHAT, "two blobs have the same id"));
            }
        }
        Ok(())
    }

    /// Section 5: `id`, `thread`, `from`, `to`, `re` and `status` in the
    /// decrypted header must equal the envelope's, and attachment `i` must
    /// have a `blobs[i]`. On any mismatch the message is dropped.
    pub fn check_header(&self, header: &Header) -> Result<()> {
        let mismatch = |what| Err(Error::Mismatch { what });
        if header.id != self.id {
            return mismatch("id");
        }
        if header.thread != self.thread {
            return mismatch("thread");
        }
        if header.from != self.from {
            return mismatch("from");
        }
        if header.to != self.to {
            return mismatch("to");
        }
        if header.re != self.re {
            return mismatch("re");
        }
        if header.status != self.status {
            return mismatch("status");
        }
        if header.attachments.len() != self.blobs.len() {
            return mismatch("attachments");
        }
        for (attachment, blob) in header.attachments.iter().zip(&self.blobs) {
            if blob.size != encrypted_file_size(attachment.size) {
                return mismatch("attachments");
            }
        }
        Ok(())
    }

    /// Serialises and signs the envelope with the sending device's key.
    pub fn sign(&self, device_key: &SigningKey) -> Result<SignedEnvelope> {
        self.validate()?;
        let envelope = serde_json::to_vec(self).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        let sig = device_key.sign(SignContext::Message, &envelope);
        Ok(SignedEnvelope { envelope, sig })
    }
}

crate::json::strict_deserialize! {
    /// The sender an envelope claims, read before its signature is checked.
    ///
    /// It exists only so the verifier can find the sender's device list. Nothing
    /// may be done with it other than that lookup.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ClaimedSender {
        /// The address the envelope says it is from.
        pub from: Address,
        /// The device the envelope says signed it.
        pub from_device: DeviceId,
    }
}

/// An envelope as it travels: the exact JSON bytes and the signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedEnvelope {
    /// The exact JSON bytes that were signed.
    pub envelope: Vec<u8>,
    /// Ed25519 signature by the sending device.
    pub sig: Signature,
}

impl SignedEnvelope {
    /// Reads who the envelope claims to be from, so the caller can load that
    /// account's verified device list. The claim is not yet trusted.
    pub fn claimed_sender(&self) -> Result<ClaimedSender> {
        serde_json::from_slice(&self.envelope).map_err(|e| Error::invalid(WHAT, e.to_string()))
    }

    /// Verifies the signature over the exact bytes against `from_device` in
    /// the sender's verified device list, and only then returns the envelope
    /// (section 6, Receiving step 1; section 11, requirement 3).
    ///
    /// `sender` is the full address the caller looked the list up for: the
    /// address of a pinned contact, or the caller's own. The envelope must
    /// name exactly that address, hub included.
    pub fn verify(&self, sender: &Address, sender_devices: &DeviceList) -> Result<Envelope> {
        let claimed = self.claimed_sender()?;
        if claimed.from != *sender || sender.handle() != &sender_devices.handle {
            return Err(Error::Mismatch { what: "from" });
        }
        let device = sender_devices
            .device(&claimed.from_device)
            .ok_or(Error::Mismatch {
                what: "from_device",
            })?;
        let envelope = self.verify_with_key(&device.sign_pk)?;
        // The verified bytes are the same bytes the claim was read from, so
        // these hold; they guard against a parser that reads the two differently.
        if envelope.from != claimed.from || envelope.from_device != claimed.from_device {
            return Err(Error::Mismatch {
                what: "from_device",
            });
        }
        Ok(envelope)
    }

    /// Verifies the signature over the exact bytes with a key the caller has
    /// already tied to the sending device, and only then parses the envelope.
    ///
    /// The caller must still check that `from_device` is the device that key
    /// belongs to. The hub uses this with the authenticated device's key.
    pub fn verify_with_key(&self, device_key: &VerifyingKey) -> Result<Envelope> {
        device_key.verify(SignContext::Message, &self.envelope, &self.sig)?;
        let envelope: Envelope = serde_json::from_slice(&self.envelope)
            .map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        envelope.validate()?;
        Ok(envelope)
    }
}

/// What a client posts and fetches (section 6):
/// `{ "envelope": "<base64url>", "sig": "<base64url>", "body": "<base64url>" }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireMessage {
    /// The signed envelope.
    pub signed: SignedEnvelope,
    /// The encrypted body.
    pub body: Vec<u8>,
}

crate::json::strict_deserialize! {
    #[derive(Serialize)]
    struct WireMessageJson {
        envelope: String,
        sig: Signature,
        body: String,
    }
}

impl Serialize for WireMessage {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        WireMessageJson {
            envelope: b64_encode(&self.signed.envelope),
            sig: self.signed.sig,
            body: b64_encode(&self.body),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WireMessage {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = WireMessageJson::deserialize(deserializer)?;
        let envelope = b64_decode(WHAT, &json.envelope).map_err(serde::de::Error::custom)?;
        let body = b64_decode("body", &json.body).map_err(serde::de::Error::custom)?;
        Ok(Self {
            signed: SignedEnvelope {
                envelope,
                sig: json.sig,
            },
            body,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::devicelist::tests::{device_key, sample_list};
    use crate::header::Attachment;

    const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
    const OTHER_ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW";
    const THIRD_ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CX";

    fn sender() -> Address {
        Address::parse("finley@hub.example").unwrap()
    }

    pub(crate) fn sample_header() -> Header {
        Header {
            id: MessageId::parse(ID).unwrap(),
            thread: MessageId::parse(ID).unwrap(),
            from: Address::parse("finley@hub.example").unwrap(),
            to: Address::parse("elena@hub.example").unwrap(),
            subject: "Point api at the new load balancer".to_owned(),
            created: Timestamp::parse("2026-11-23T10:15:00Z").unwrap(),
            expires: None,
            re: None,
            status: None,
            to_device: None,
            to_session: None,
            from_session: None,
            approved: None,
            shared: false,
            attachments: vec![Attachment {
                name: "records.csv".to_owned(),
                size: 2048,
                sha256: Sha256Hex([3u8; 32]),
            }],
            unknown: Vec::new(),
        }
    }

    pub(crate) fn sample_envelope() -> Envelope {
        let mut keys = BTreeMap::new();
        keys.insert(
            DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
            KeyEntry {
                message_type: 3,
                body: B64(vec![1, 2, 3]),
            },
        );
        Envelope::for_message(
            &sample_header(),
            DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            b"encrypted body",
            vec![BlobRef {
                id: BlobId::parse("blb_4f8a0c2e9b7d4a61835f0e2c7b9a1d46").unwrap(),
                size: 2089,
                sha256: Sha256Hex([4u8; 32]),
            }],
            keys,
        )
        .unwrap()
    }

    #[test]
    fn json_has_the_members_of_section_6_in_order() {
        let signed = sample_envelope().sign(&device_key()).unwrap();
        let text = String::from_utf8(signed.envelope).unwrap();
        let body_hash = Sha256Hex::of(b"encrypted body");
        let blob_hash = Sha256Hex([4u8; 32]);
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"id\":\"{ID}\",\"thread\":\"{ID}\",\"re\":null,\"status\":null,\
                 \"from\":\"finley@hub.example\",\"from_device\":\"dev_7k2m9q4x1c8p\",\
                 \"to\":\"elena@hub.example\",\"created_at\":\"2026-11-23T10:15:00Z\",\
                 \"expires_at\":\"2026-11-30T10:15:00Z\",\"body_sha256\":\"{body_hash}\",\
                 \"blobs\":[{{\"id\":\"blb_4f8a0c2e9b7d4a61835f0e2c7b9a1d46\",\"size\":2089,\
                 \"sha256\":\"{blob_hash}\"}}],\
                 \"keys\":{{\"dev_a1b2c3d4e5f6\":{{\"type\":3,\"body\":\"AQID\"}}}}}}"
            )
        );
    }

    #[test]
    fn for_message_copies_the_header_and_defaults_expiry_to_7_days() {
        let envelope = sample_envelope();
        let header = sample_header();
        assert_eq!(envelope.id, header.id);
        assert_eq!(envelope.created_at, header.created);
        assert_eq!(
            envelope.expires_at.unix() - envelope.created_at.unix(),
            7 * 24 * 60 * 60
        );
        assert_eq!(envelope.body_sha256, Sha256Hex::of(b"encrypted body"));
    }

    #[test]
    fn signed_envelope_verifies_against_the_senders_device_list() {
        let envelope = sample_envelope();
        let signed = envelope.sign(&device_key()).unwrap();
        assert_eq!(signed.verify(&sender(), &sample_list(1)).unwrap(), envelope);
        assert_eq!(
            signed
                .verify_with_key(&device_key().verifying_key())
                .unwrap(),
            envelope
        );
    }

    #[test]
    fn req_03_changed_envelope_bytes_or_signature_are_rejected() {
        let signed = sample_envelope().sign(&device_key()).unwrap();
        let list = sample_list(1);

        let mut changed = signed.clone();
        let text = String::from_utf8(changed.envelope).unwrap();
        changed.envelope = text
            .replace("elena@hub.example", "mallory@hub.example")
            .into_bytes();
        assert_eq!(changed.verify(&sender(), &list), Err(Error::BadSignature));

        let mut spaced = signed.clone();
        spaced.envelope.push(b'\n');
        assert_eq!(
            spaced.verify(&sender(), &list),
            Err(Error::BadSignature),
            "bytes, not JSON, are signed"
        );

        let mut bad_sig = signed.clone();
        let mut bytes = *bad_sig.sig.as_bytes();
        bytes[63] ^= 1;
        bad_sig.sig = Signature::from_bytes(bytes);
        assert_eq!(bad_sig.verify(&sender(), &list), Err(Error::BadSignature));
    }

    #[test]
    fn req_03_signature_is_checked_before_the_envelope_is_parsed() {
        // Valid routing fields, everything else missing, and a bad signature:
        // the answer must be BadSignature, not a complaint about the fields.
        let unsigned = SignedEnvelope {
            envelope: br#"{"from":"finley@hub.example","from_device":"dev_7k2m9q4x1c8p"}"#.to_vec(),
            sig: Signature::from_bytes([0u8; 64]),
        };
        assert_eq!(
            unsigned.verify(&sender(), &sample_list(1)),
            Err(Error::BadSignature)
        );
        assert_eq!(
            unsigned.verify_with_key(&device_key().verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn envelope_signed_by_a_device_not_on_the_list_is_rejected() {
        let outsider = SigningKey::from_seed(&[8u8; 32]);
        // Signed by a key that is not the listed device's key.
        let forged = sample_envelope().sign(&outsider).unwrap();
        assert_eq!(
            forged.verify(&sender(), &sample_list(1)),
            Err(Error::BadSignature)
        );

        // Names a device that is not on the list at all.
        let mut envelope = sample_envelope();
        envelope.from_device = DeviceId::parse("dev_000000000000").unwrap();
        let signed = envelope.sign(&outsider).unwrap();
        assert_eq!(
            signed.verify(&sender(), &sample_list(1)),
            Err(Error::Mismatch {
                what: "from_device"
            })
        );
    }

    #[test]
    fn envelope_from_another_account_is_rejected_against_this_list() {
        let mut header = sample_header();
        header.from = Address::parse("mallory@hub.example").unwrap();
        let mut envelope = sample_envelope();
        envelope.from = header.from.clone();
        let signed = envelope.sign(&device_key()).unwrap();
        assert_eq!(
            signed.verify(&sender(), &sample_list(1)),
            Err(Error::Mismatch { what: "from" })
        );
    }

    #[test]
    fn envelope_from_the_same_handle_on_another_hub_is_rejected() {
        // Correctly signed by the listed device, but it names another hub.
        let mut envelope = sample_envelope();
        envelope.from = Address::parse("finley@other-hub.example").unwrap();
        let signed = envelope.sign(&device_key()).unwrap();
        assert_eq!(
            signed.verify(&sender(), &sample_list(1)),
            Err(Error::Mismatch { what: "from" })
        );
        // The same envelope verifies when that is the address the caller expects.
        assert!(signed.verify(&envelope.from, &sample_list(1)).is_ok());
    }

    #[test]
    fn a_device_named_twice_in_keys_is_rejected() {
        let envelope = sample_envelope();
        let text = String::from_utf8(serde_json::to_vec(&envelope).unwrap()).unwrap();
        let entry = "\"dev_a1b2c3d4e5f6\":{\"type\":3,\"body\":\"AQID\"}";
        assert!(text.contains(entry));
        let doubled = text.replacen(
            entry,
            &format!("{entry},\"dev_a1b2c3d4e5f6\":{{\"type\":3,\"body\":\"BAUG\"}}"),
            1,
        );
        let signed = SignedEnvelope {
            sig: device_key().sign(SignContext::Message, doubled.as_bytes()),
            envelope: doubled.into_bytes(),
        };
        assert!(matches!(
            signed.verify(&sender(), &sample_list(1)),
            Err(Error::Invalid { .. })
        ));
    }

    #[test]
    fn a_signature_for_another_context_does_not_verify_as_an_envelope() {
        let envelope = sample_envelope();
        let bytes = serde_json::to_vec(&envelope).unwrap();
        let wrong_context = SignedEnvelope {
            sig: device_key().sign(SignContext::Request, &bytes),
            envelope: bytes,
        };
        assert_eq!(
            wrong_context.verify(&sender(), &sample_list(1)),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_06_header_that_disagrees_with_the_envelope_is_rejected() {
        let envelope = sample_envelope();
        assert_eq!(envelope.check_header(&sample_header()), Ok(()));

        type Change = Box<dyn Fn(&mut Header)>;
        let cases: Vec<(&str, Change)> = vec![
            (
                "id",
                Box::new(|h| h.id = MessageId::parse(OTHER_ID).unwrap()),
            ),
            (
                "thread",
                Box::new(|h| h.thread = MessageId::parse(OTHER_ID).unwrap()),
            ),
            (
                "from",
                Box::new(|h| h.from = Address::parse("mallory@hub.example").unwrap()),
            ),
            (
                "to",
                Box::new(|h| h.to = Address::parse("mallory@hub.example").unwrap()),
            ),
            (
                "re",
                Box::new(|h| h.re = Some(MessageId::parse(THIRD_ID).unwrap())),
            ),
            ("status", Box::new(|h| h.status = Some(Status::Done))),
            ("attachments", Box::new(|h| h.attachments.clear())),
        ];
        for (field, change) in cases {
            let mut header = sample_header();
            change(&mut header);
            assert_eq!(
                envelope.check_header(&header),
                Err(Error::Mismatch { what: field }),
                "{field}"
            );
        }
    }

    #[test]
    fn reply_envelopes_carry_re_and_status() {
        let mut header = sample_header();
        header.id = MessageId::parse(OTHER_ID).unwrap();
        header.re = Some(MessageId::parse(ID).unwrap());
        header.status = Some(Status::Done);
        header.attachments.clear();
        let envelope = Envelope::for_message(
            &header,
            DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            b"x",
            Vec::new(),
            BTreeMap::new(),
        )
        .unwrap();
        let signed = envelope.sign(&device_key()).unwrap();
        let text = String::from_utf8(signed.envelope.clone()).unwrap();
        assert!(text.contains(&format!("\"re\":\"{ID}\",\"status\":\"done\"")));
        assert_eq!(signed.verify(&sender(), &sample_list(1)).unwrap(), envelope);
    }

    #[test]
    fn invalid_envelopes_are_refused_when_signing_and_verifying() {
        let mut cases: Vec<Envelope> = Vec::new();
        let mut e = sample_envelope();
        e.v = 2;
        cases.push(e);
        let mut e = sample_envelope();
        e.thread = MessageId::parse(OTHER_ID).unwrap();
        cases.push(e);
        let mut e = sample_envelope();
        e.status = Some(Status::Done);
        cases.push(e);
        let mut e = sample_envelope();
        e.re = Some(e.id.clone());
        cases.push(e);
        let mut e = sample_envelope();
        e.expires_at = e.created_at;
        cases.push(e);
        let mut e = sample_envelope();
        e.expires_at = e.created_at.plus_seconds(MAX_EXPIRY_SECONDS + 1).unwrap();
        cases.push(e);
        let mut e = sample_envelope();
        e.blobs.push(e.blobs[0].clone());
        cases.push(e);
        let mut e = sample_envelope();
        e.blobs[0].size = encrypted_file_size(MAX_ATTACHMENT_BYTES) + 1;
        cases.push(e);

        for envelope in cases {
            assert!(envelope.sign(&device_key()).is_err(), "{envelope:?}");
            let bytes = serde_json::to_vec(&envelope).unwrap();
            let signed = SignedEnvelope {
                sig: device_key().sign(SignContext::Message, &bytes),
                envelope: bytes,
            };
            assert!(signed.verify(&sender(), &sample_list(1)).is_err());
        }
    }

    #[test]
    fn exactly_30_days_is_allowed() {
        let mut envelope = sample_envelope();
        envelope.expires_at = envelope
            .created_at
            .plus_seconds(MAX_EXPIRY_SECONDS)
            .unwrap();
        assert!(envelope.sign(&device_key()).is_ok());
    }

    #[test]
    fn missing_re_and_status_read_as_none_and_unknown_members_are_ignored() {
        let envelope = sample_envelope();
        let text = String::from_utf8(serde_json::to_vec(&envelope).unwrap()).unwrap();
        let trimmed = text.replacen("\"re\":null,\"status\":null,", "\"future\":[1,2],", 1);
        let signed = SignedEnvelope {
            sig: device_key().sign(SignContext::Message, trimmed.as_bytes()),
            envelope: trimmed.into_bytes(),
        };
        assert_eq!(signed.verify(&sender(), &sample_list(1)).unwrap(), envelope);
    }

    #[test]
    fn wire_message_is_the_json_of_section_6() {
        let signed = sample_envelope().sign(&device_key()).unwrap();
        let wire = WireMessage {
            signed: signed.clone(),
            body: b"encrypted body".to_vec(),
        };
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["envelope"], b64_encode(&signed.envelope));
        assert_eq!(json["sig"], signed.sig.to_b64());
        assert_eq!(json["body"], b64_encode(b"encrypted body"));
        assert_eq!(json.as_object().unwrap().len(), 3);
        let back: WireMessage = serde_json::from_value(json).unwrap();
        assert_eq!(back, wire);
    }

    #[test]
    fn check_header_verifies_encrypted_blob_size_for_every_attachment() {
        let header = sample_header();
        let envelope = sample_envelope();
        assert_eq!(envelope.check_header(&header), Ok(()));

        // Wrong blob size (smaller or larger than encrypted_file_size(attachment.size))
        // is rejected as an attachments mismatch even when >= 41 bytes.
        for bad_size in [
            encrypted_file_size(header.attachments[0].size) - 1,
            encrypted_file_size(header.attachments[0].size) + 1,
            encrypted_file_size(0),
        ] {
            let mut mismatch_env = envelope.clone();
            mismatch_env.blobs[0].size = bad_size;
            assert_eq!(
                mismatch_env.check_header(&header),
                Err(Error::Mismatch {
                    what: "attachments"
                }),
                "{bad_size}"
            );
        }

        // Empty attachment (0 bytes) requires blob.size == encrypted_file_size(0) == 41.
        let mut zero_header = header.clone();
        zero_header.attachments[0].size = 0;
        let mut zero_env = envelope.clone();
        zero_env.blobs[0].size = encrypted_file_size(0);
        assert_eq!(zero_env.blobs[0].size, 41);
        assert_eq!(zero_env.check_header(&zero_header), Ok(()));

        // Second attachment mismatch is caught even when first matches.
        let mut two_header = header.clone();
        two_header.attachments.push(Attachment {
            name: "second.bin".to_owned(),
            size: 100,
            sha256: Sha256Hex([9u8; 32]),
        });
        let mut two_env = envelope.clone();
        two_env.blobs.push(BlobRef {
            id: BlobId::parse("blb_4f8a0c2e9b7d4a61835f0e2c7b9a1d47").unwrap(),
            size: encrypted_file_size(100) + 1,
            sha256: Sha256Hex([5u8; 32]),
        });
        assert_eq!(
            two_env.check_header(&two_header),
            Err(Error::Mismatch {
                what: "attachments"
            })
        );
    }

    #[test]
    fn blob_smaller_than_encrypted_empty_file_is_rejected() {
        assert_eq!(encrypted_file_size(0), 41);
        for bad_size in [0, 1, 24, 40] {
            let mut e = sample_envelope();
            e.blobs[0].size = bad_size;
            assert!(e.validate().is_err(), "{bad_size}");
            assert!(e.sign(&device_key()).is_err(), "{bad_size}");
            let bytes = serde_json::to_vec(&e).unwrap();
            let signed = SignedEnvelope {
                sig: device_key().sign(SignContext::Message, &bytes),
                envelope: bytes,
            };
            assert!(signed.verify(&sender(), &sample_list(1)).is_err());
        }

        let mut ok_env = sample_envelope();
        ok_env.blobs[0].size = 41;
        assert!(ok_env.validate().is_ok());
        assert!(ok_env.sign(&device_key()).is_ok());
    }

    #[test]
    fn duplicate_json_keys_in_envelope_unknown_or_nested_objects_are_rejected() {
        let envelope = sample_envelope();
        let text = String::from_utf8(serde_json::to_vec(&envelope).unwrap()).unwrap();
        let verify_text = |raw: String| {
            let signed = SignedEnvelope {
                sig: device_key().sign(SignContext::Message, raw.as_bytes()),
                envelope: raw.into_bytes(),
            };
            signed.verify(&sender(), &sample_list(1))
        };

        for bad in [
            text.replacen("\"v\":1,", "\"v\":1,\"v\":1,", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"future\":1,\"future\":2,", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"future\":{\"a\":1,\"a\":2},", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"future\":[{\"a\":1,\"a\":2}],", 1),
            text.replacen("\"size\":2089,", "\"size\":2089,\"size\":2089,", 1),
            text.replacen("\"type\":3,", "\"type\":3,\"type\":3,", 1),
        ] {
            assert!(
                matches!(verify_text(bad.clone()), Err(Error::Invalid { .. })),
                "{bad}"
            );
        }

        let wire = WireMessage {
            signed: envelope.sign(&device_key()).unwrap(),
            body: b"encrypted body".to_vec(),
        };
        let wire_text = serde_json::to_string(&wire).unwrap();
        let dup_wire = wire_text.replacen("\"body\":", "\"extra\":1,\"extra\":2,\"body\":", 1);
        assert!(serde_json::from_str::<WireMessage>(&dup_wire).is_err());
    }
}
