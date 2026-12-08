//! The signed pre-key upload of section 6.
//!
//! A device publishes the public halves of its libsignal pre-keys in one JSON
//! document and signs the whole document with `sign_pk` under the context
//! `handoff-otk-v1`, so the hub cannot swap keys. This crate treats the keys
//! and libsignal's own signatures as opaque bytes: only the client, through
//! `handoff-session`, looks inside them.

use serde::{Deserialize, Serialize};

use crate::encoding::{B64, b64_decode, b64_encode};
use crate::error::{Error, Result};
use crate::keys::{SignContext, Signature, SigningKey, VerifyingKey};

const WHAT: &str = "pre-key upload";

/// A device publishes 50 one-time pre-keys of each kind.
pub const ONE_TIME_PREKEYS: usize = 50;

crate::json::strict_deserialize! {
    /// A pre-key that carries libsignal's signature by the device's identity key.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct SignedPreKey {
        /// libsignal's 32-bit pre-key id.
        pub id: u32,
        /// The public key in libsignal's serialisation.
        pub key: B64,
        /// libsignal's signature over the key.
        pub sig: B64,
    }
}

crate::json::strict_deserialize! {
    /// A one-time elliptic-curve pre-key.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct OneTimePreKey {
        /// libsignal's 32-bit pre-key id.
        pub id: u32,
        /// The public key in libsignal's serialisation.
        pub key: B64,
    }
}

crate::json::strict_deserialize! {
    /// The document a device uploads. Each upload replaces the earlier one.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct PreKeyUpload {
        /// Format version, always 1.
        pub v: u32,
        /// The signed elliptic-curve pre-key.
        pub signed_prekey: SignedPreKey,
        /// The signed last-resort post-quantum pre-key.
        pub pq_last_resort: SignedPreKey,
        /// One-time elliptic-curve pre-keys.
        pub prekeys: Vec<OneTimePreKey>,
        /// One-time post-quantum pre-keys.
        pub pq_prekeys: Vec<SignedPreKey>,
    }
}

impl PreKeyUpload {
    /// Checks the rules an upload must satisfy on its own.
    pub fn validate(&self) -> Result<()> {
        if self.v != 1 {
            return Err(Error::invalid(WHAT, "unsupported v"));
        }
        if self.prekeys.len() > ONE_TIME_PREKEYS || self.pq_prekeys.len() > ONE_TIME_PREKEYS {
            return Err(Error::invalid(
                WHAT,
                "more than 50 one-time pre-keys of a kind",
            ));
        }
        let unique = |ids: &mut Vec<u32>| {
            let count = ids.len();
            ids.sort_unstable();
            ids.dedup();
            ids.len() == count
        };
        let mut ec_ids: Vec<u32> = self.prekeys.iter().map(|key| key.id).collect();
        let mut pq_ids: Vec<u32> = self.pq_prekeys.iter().map(|key| key.id).collect();
        pq_ids.push(self.pq_last_resort.id);
        if !unique(&mut ec_ids) || !unique(&mut pq_ids) {
            return Err(Error::invalid(WHAT, "a pre-key id is used twice"));
        }
        Ok(())
    }

    /// Serialises the upload and signs the whole of it with the device's key.
    pub fn sign(&self, device_key: &SigningKey) -> Result<SignedPreKeyUpload> {
        self.validate()?;
        let keys = serde_json::to_vec(self).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        let sig = device_key.sign(SignContext::PreKeys, &keys);
        Ok(SignedPreKeyUpload { keys, sig })
    }
}

/// A pre-key upload as it travels and is stored: the exact JSON bytes and the
/// device's signature over them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPreKeyUpload {
    /// The exact JSON bytes that were signed.
    pub keys: Vec<u8>,
    /// Ed25519 signature by the device's `sign_pk`.
    pub sig: Signature,
}

crate::json::strict_deserialize! {
    #[derive(Serialize)]
    struct SignedPreKeyUploadJson {
        keys: String,
        sig: Signature,
    }
}

impl Serialize for SignedPreKeyUpload {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        SignedPreKeyUploadJson {
            keys: b64_encode(&self.keys),
            sig: self.sig,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SignedPreKeyUpload {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let json = SignedPreKeyUploadJson::deserialize(deserializer)?;
        let keys = b64_decode(WHAT, &json.keys).map_err(serde::de::Error::custom)?;
        Ok(Self {
            keys,
            sig: json.sig,
        })
    }
}

impl SignedPreKeyUpload {
    /// Verifies the device's signature over the exact bytes, and only then
    /// reads the upload. `sign_pk` comes from a verified device list.
    pub fn verify(&self, sign_pk: &VerifyingKey) -> Result<PreKeyUpload> {
        sign_pk.verify(SignContext::PreKeys, &self.keys, &self.sig)?;
        let upload: PreKeyUpload =
            serde_json::from_slice(&self.keys).map_err(|e| Error::invalid(WHAT, e.to_string()))?;
        upload.validate()?;
        Ok(upload)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::devicelist::tests::device_key;

    pub(crate) fn sample_upload(one_time: usize) -> PreKeyUpload {
        PreKeyUpload {
            v: 1,
            signed_prekey: SignedPreKey {
                id: 1,
                key: B64(vec![5; 33]),
                sig: B64(vec![6; 64]),
            },
            pq_last_resort: SignedPreKey {
                id: 1,
                key: B64(vec![7; 40]),
                sig: B64(vec![8; 64]),
            },
            prekeys: (0..one_time as u32)
                .map(|i| OneTimePreKey {
                    id: 2 + i,
                    key: B64(vec![i as u8; 33]),
                })
                .collect(),
            pq_prekeys: (0..one_time as u32)
                .map(|i| SignedPreKey {
                    id: 2 + i,
                    key: B64(vec![i as u8; 40]),
                    sig: B64(vec![9; 64]),
                })
                .collect(),
        }
    }

    #[test]
    fn json_has_the_members_of_section_6_in_order() {
        let signed = sample_upload(1).sign(&device_key()).unwrap();
        let text = String::from_utf8(signed.keys).unwrap();
        let b = |bytes: &[u8]| b64_encode(bytes);
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"signed_prekey\":{{\"id\":1,\"key\":\"{}\",\"sig\":\"{}\"}},\
                 \"pq_last_resort\":{{\"id\":1,\"key\":\"{}\",\"sig\":\"{}\"}},\
                 \"prekeys\":[{{\"id\":2,\"key\":\"{}\"}}],\
                 \"pq_prekeys\":[{{\"id\":2,\"key\":\"{}\",\"sig\":\"{}\"}}]}}",
                b(&[5; 33]),
                b(&[6; 64]),
                b(&[7; 40]),
                b(&[8; 64]),
                b(&[0; 33]),
                b(&[0; 40]),
                b(&[9; 64]),
            )
        );
    }

    #[test]
    fn signed_upload_verifies_with_the_devices_key() {
        let upload = sample_upload(ONE_TIME_PREKEYS);
        let signed = upload.sign(&device_key()).unwrap();
        assert_eq!(
            signed.verify(&device_key().verifying_key()).unwrap(),
            upload
        );
    }

    #[test]
    fn a_hub_that_swaps_any_key_breaks_the_signature() {
        let signed = sample_upload(2).sign(&device_key()).unwrap();
        let text = String::from_utf8(signed.keys.clone()).unwrap();
        let honest = b64_encode(&[1u8; 33]);
        let swapped_key = b64_encode(&[0xeeu8; 33]);
        assert!(text.contains(&honest));
        let swapped = SignedPreKeyUpload {
            keys: text.replace(&honest, &swapped_key).into_bytes(),
            sig: signed.sig,
        };
        assert_eq!(
            swapped.verify(&device_key().verifying_key()),
            Err(Error::BadSignature)
        );

        let other_device = SigningKey::from_seed(&[9u8; 32]);
        assert_eq!(
            signed.verify(&other_device.verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn req_03_signature_is_checked_before_the_upload_is_parsed() {
        let garbage = SignedPreKeyUpload {
            keys: b"not json".to_vec(),
            sig: Signature::from_bytes([0u8; 64]),
        };
        assert_eq!(
            garbage.verify(&device_key().verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn a_signature_for_another_context_does_not_verify() {
        let upload = sample_upload(1);
        let bytes = serde_json::to_vec(&upload).unwrap();
        let wrong = SignedPreKeyUpload {
            sig: device_key().sign(SignContext::Message, &bytes),
            keys: bytes,
        };
        assert_eq!(
            wrong.verify(&device_key().verifying_key()),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn invalid_uploads_are_refused_when_signing_and_verifying() {
        let mut cases = Vec::new();
        let mut upload = sample_upload(1);
        upload.v = 2;
        cases.push(upload);
        cases.push(sample_upload(ONE_TIME_PREKEYS + 1));
        let mut upload = sample_upload(2);
        upload.prekeys[1].id = upload.prekeys[0].id;
        cases.push(upload);
        let mut upload = sample_upload(2);
        upload.pq_prekeys[1].id = upload.pq_prekeys[0].id;
        cases.push(upload);
        let mut upload = sample_upload(2);
        upload.pq_prekeys[0].id = upload.pq_last_resort.id;
        cases.push(upload);

        for upload in cases {
            assert!(upload.sign(&device_key()).is_err());
            let bytes = serde_json::to_vec(&upload).unwrap();
            let signed = SignedPreKeyUpload {
                sig: device_key().sign(SignContext::PreKeys, &bytes),
                keys: bytes,
            };
            assert!(signed.verify(&device_key().verifying_key()).is_err());
        }
    }

    #[test]
    fn an_upload_without_one_time_keys_is_valid() {
        let signed = sample_upload(0).sign(&device_key()).unwrap();
        assert!(signed.verify(&device_key().verifying_key()).is_ok());
    }

    #[test]
    fn travels_as_base64url_keys_and_signature() {
        let signed = sample_upload(1).sign(&device_key()).unwrap();
        let json = serde_json::to_value(&signed).unwrap();
        assert_eq!(json["keys"], b64_encode(&signed.keys));
        assert_eq!(json["sig"], signed.sig.to_b64());
        let back: SignedPreKeyUpload = serde_json::from_value(json).unwrap();
        assert_eq!(back, signed);
    }

    #[test]
    fn duplicate_json_keys_in_prekey_upload_are_rejected() {
        let signed = sample_upload(1).sign(&device_key()).unwrap();
        let text = String::from_utf8(signed.keys.clone()).unwrap();
        let pk = device_key().verifying_key();
        for bad in [
            text.replacen("\"v\":1,", "\"v\":1,\"v\":1,", 1),
            text.replacen("\"v\":1,", "\"v\":1,\"extra\":1,\"extra\":2,", 1),
            text.replacen("\"id\":1,", "\"id\":1,\"id\":2,", 1),
            text.replacen("\"id\":2,", "\"id\":2,\"id\":3,", 1),
        ] {
            let tampered = SignedPreKeyUpload {
                keys: bad.as_bytes().to_vec(),
                sig: device_key().sign(SignContext::PreKeys, bad.as_bytes()),
            };
            assert!(tampered.verify(&pk).is_err(), "{bad}");
        }

        let wire = serde_json::to_string(&signed).unwrap();
        let dup_wire = wire.replacen("\"sig\":", "\"extra\":1,\"extra\":2,\"sig\":", 1);
        assert!(serde_json::from_str::<SignedPreKeyUpload>(&dup_wire).is_err());
    }
}
