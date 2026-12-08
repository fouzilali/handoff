//! Request authentication (section 6, Authenticating requests).
//!
//! Every hub request except signup and invite lookup carries
//! `Authorization: Handoff device="<id>", ts="<unix seconds>", sig="<base64url>"`.
//! The signature covers five lines: `handoff-req-v1`, the method, the path
//! with query, `ts`, and the SHA-256 of the body in hex.

use crate::encoding::hex_encode;
use crate::error::{Error, Result};
use crate::ids::{DeviceId, Handle};
use crate::keys::{SignContext, Signature, SigningKey, VerifyingKey};
use crate::sodium;

const WHAT: &str = "authorization";

/// A request is refused when its `ts` is more than 120 seconds off.
pub const MAX_CLOCK_SKEW_SECONDS: i64 = 120;

/// Who signed a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signer {
    /// A device, signing with its `sign_pk`. The normal case.
    Device(DeviceId),
    /// The account key, while adding or revoking a device.
    Account(Handle),
}

/// The contents of a `Handoff` authorization header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestAuth {
    /// Who signed.
    pub signer: Signer,
    /// Unix seconds when the request was signed.
    pub ts: i64,
    /// The signature.
    pub sig: Signature,
}

/// The four lines after the context line, joined by line feeds.
fn request_object(
    method: &str,
    path_and_query: &str,
    ts: i64,
    body_sha256: &[u8; 32],
) -> Result<Vec<u8>> {
    if ts < 0 {
        return Err(Error::invalid(WHAT, "ts must not be negative"));
    }
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::invalid(WHAT, "method must be upper-case letters"));
    }
    if !path_and_query.starts_with('/')
        || path_and_query.chars().any(|c| c.is_control() || c == ' ')
    {
        return Err(Error::invalid(
            WHAT,
            "path must start with / and have no spaces or control characters",
        ));
    }
    Ok(format!(
        "{method}\n{path_and_query}\n{ts}\n{}",
        hex_encode(body_sha256)
    )
    .into_bytes())
}

impl RequestAuth {
    /// Signs a request. `body` is the exact request body, empty if there is none.
    pub fn sign(
        key: &SigningKey,
        signer: Signer,
        method: &str,
        path_and_query: &str,
        ts: i64,
        body: &[u8],
    ) -> Result<Self> {
        let object = request_object(method, path_and_query, ts, &sodium::sha256(body))?;
        Ok(Self {
            signer,
            ts,
            sig: key.sign(SignContext::Request, &object),
        })
    }

    /// Verifies the signature against the request as it was received.
    ///
    /// `key` is the signer's public key: a device's `sign_pk` from the current
    /// device list, or the account public key. The caller also checks
    /// [`RequestAuth::check_fresh`].
    pub fn verify(
        &self,
        key: &VerifyingKey,
        method: &str,
        path_and_query: &str,
        body_sha256: &[u8; 32],
    ) -> Result<()> {
        let object = request_object(method, path_and_query, self.ts, body_sha256)?;
        key.verify(SignContext::Request, &object, &self.sig)
    }

    /// Refuses a request whose `ts` is more than 120 seconds from `now`.
    pub fn check_fresh(&self, now_unix: i64) -> Result<()> {
        if (i128::from(now_unix) - i128::from(self.ts)).abs() > i128::from(MAX_CLOCK_SKEW_SECONDS) {
            return Err(Error::invalid(WHAT, "ts is more than 120 seconds off"));
        }
        Ok(())
    }

    /// The value of the `Authorization` header.
    pub fn to_header_value(&self) -> String {
        let (name, id) = match &self.signer {
            Signer::Device(id) => ("device", id.as_str()),
            Signer::Account(handle) => ("account", handle.as_str()),
        };
        format!(
            "Handoff {name}=\"{id}\", ts=\"{}\", sig=\"{}\"",
            self.ts,
            self.sig.to_b64()
        )
    }

    /// Reads the value of an `Authorization` header. Only the exact form
    /// written by [`RequestAuth::to_header_value`] is accepted.
    pub fn parse_header_value(value: &str) -> Result<Self> {
        let bad = || Error::invalid(WHAT, "must be Handoff device=\"..\", ts=\"..\", sig=\"..\"");
        let rest = value.strip_prefix("Handoff ").ok_or_else(bad)?;
        let mut parts = rest.split(", ");
        let mut next = |name: &str| -> Result<&str> {
            parts
                .next()
                .and_then(|part| part.strip_prefix(name))
                .and_then(|part| part.strip_prefix("=\""))
                .and_then(|part| part.strip_suffix('"'))
                .filter(|inner| !inner.contains('"'))
                .ok_or_else(bad)
        };
        let signer = if rest.starts_with("device=") {
            Signer::Device(DeviceId::parse(next("device")?)?)
        } else {
            Signer::Account(Handle::parse(next("account")?)?)
        };
        let ts = parse_ts(next("ts")?)?;
        let sig = Signature::from_b64(next("sig")?)?;
        if parts.next().is_some() {
            return Err(bad());
        }
        Ok(Self { signer, ts, sig })
    }
}

/// Reads `ts`: decimal digits without a sign or leading zeros.
pub fn parse_ts(text: &str) -> Result<i64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if !canonical {
        return Err(Error::invalid(WHAT, "ts must be unix seconds in decimal"));
    }
    text.parse()
        .map_err(|_| Error::invalid(WHAT, "ts is out of range"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devicelist::tests::device_key;

    fn device() -> Signer {
        Signer::Device(DeviceId::parse("dev_7k2m9q4x1c8p").unwrap())
    }

    const TS: i64 = 1_795_428_900;

    #[test]
    fn signed_bytes_are_the_five_lines_of_section_6() {
        let auth =
            RequestAuth::sign(&device_key(), device(), "POST", "/v1/messages", TS, b"{}").unwrap();
        let expected = format!(
            "handoff-req-v1\nPOST\n/v1/messages\n1795428900\n{}",
            hex_encode(&sodium::sha256(b"{}"))
        );
        let (_, secret) = sodium::sign_seed_keypair(&[2u8; 32]);
        assert_eq!(
            auth.sig.as_bytes(),
            &sodium::sign_detached(expected.as_bytes(), &secret)
        );
    }

    #[test]
    fn an_empty_body_is_hashed_as_zero_bytes() {
        let auth = RequestAuth::sign(
            &device_key(),
            device(),
            "GET",
            "/v1/messages?box=inbox",
            TS,
            b"",
        )
        .unwrap();
        let empty_hash = sodium::sha256(b"");
        assert_eq!(
            hex_encode(&empty_hash),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(
            auth.verify(
                &device_key().verifying_key(),
                "GET",
                "/v1/messages?box=inbox",
                &empty_hash
            )
            .is_ok()
        );
    }

    #[test]
    fn verify_fails_when_anything_signed_differs() {
        let key = device_key().verifying_key();
        let body_hash = sodium::sha256(b"{}");
        let auth =
            RequestAuth::sign(&device_key(), device(), "POST", "/v1/messages", TS, b"{}").unwrap();
        assert!(
            auth.verify(&key, "POST", "/v1/messages", &body_hash)
                .is_ok()
        );

        assert_eq!(
            auth.verify(&key, "PUT", "/v1/messages", &body_hash),
            Err(Error::BadSignature)
        );
        assert_eq!(
            auth.verify(&key, "POST", "/v1/messages?x=1", &body_hash),
            Err(Error::BadSignature)
        );
        assert_eq!(
            auth.verify(&key, "POST", "/v1/messages", &sodium::sha256(b"{ }")),
            Err(Error::BadSignature)
        );
        let mut later = auth.clone();
        later.ts += 1;
        assert_eq!(
            later.verify(&key, "POST", "/v1/messages", &body_hash),
            Err(Error::BadSignature)
        );
        let other = SigningKey::from_seed(&[9u8; 32]).verifying_key();
        assert_eq!(
            auth.verify(&other, "POST", "/v1/messages", &body_hash),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn a_request_signature_is_not_valid_in_another_context() {
        let auth =
            RequestAuth::sign(&device_key(), device(), "POST", "/v1/messages", TS, b"").unwrap();
        let object = format!(
            "POST\n/v1/messages\n{TS}\n{}",
            hex_encode(&sodium::sha256(b""))
        );
        assert!(
            device_key()
                .verifying_key()
                .verify(SignContext::Message, object.as_bytes(), &auth.sig)
                .is_err()
        );
    }

    #[test]
    fn freshness_window_is_120_seconds_either_way() {
        let auth =
            RequestAuth::sign(&device_key(), device(), "GET", "/v1/contacts", TS, b"").unwrap();
        assert!(auth.check_fresh(TS).is_ok());
        assert!(auth.check_fresh(TS + 120).is_ok());
        assert!(auth.check_fresh(TS - 120).is_ok());
        assert!(auth.check_fresh(TS + 121).is_err());
        assert!(auth.check_fresh(TS - 121).is_err());
        assert!(auth.check_fresh(i64::MAX).is_err());
        assert!(auth.check_fresh(i64::MIN).is_err());
    }

    #[test]
    fn header_value_has_the_form_of_section_6() {
        let auth =
            RequestAuth::sign(&device_key(), device(), "GET", "/v1/contacts", TS, b"").unwrap();
        let value = auth.to_header_value();
        assert_eq!(
            value,
            format!(
                "Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"1795428900\", sig=\"{}\"",
                auth.sig.to_b64()
            )
        );
        assert_eq!(RequestAuth::parse_header_value(&value).unwrap(), auth);
    }

    #[test]
    fn account_key_requests_name_the_account() {
        let account = SigningKey::from_seed(&[1u8; 32]);
        let signer = Signer::Account(Handle::parse("finley").unwrap());
        let auth = RequestAuth::sign(
            &account,
            signer,
            "PUT",
            "/v1/accounts/finley/devices",
            TS,
            b"{}",
        )
        .unwrap();
        let value = auth.to_header_value();
        assert!(value.starts_with("Handoff account=\"finley\", ts=\"1795428900\", sig=\""));
        assert_eq!(RequestAuth::parse_header_value(&value).unwrap(), auth);
    }

    #[test]
    fn malformed_header_values_are_rejected() {
        let auth =
            RequestAuth::sign(&device_key(), device(), "GET", "/v1/contacts", TS, b"").unwrap();
        let sig = auth.sig.to_b64();
        for bad in [
            String::new(),
            "Handoff".to_owned(),
            format!("Bearer device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\", sig=\"{sig}\""),
            format!("handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\", sig=\"{sig}\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\""),
            format!("Handoff ts=\"{TS}\", device=\"dev_7k2m9q4x1c8p\", sig=\"{sig}\""),
            format!("Handoff device=dev_7k2m9q4x1c8p, ts={TS}, sig={sig}"),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\",ts=\"{TS}\",sig=\"{sig}\""),
            format!("Handoff device=\"dev_bad\", ts=\"{TS}\", sig=\"{sig}\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"+{TS}\", sig=\"{sig}\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"0{TS}\", sig=\"{sig}\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}.0\", sig=\"{sig}\""),
            format!(
                "Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"99999999999999999999\", sig=\"{sig}\""
            ),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\", sig=\"AAAA\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\", sig=\"{sig}\", extra=\"1\""),
            format!("Handoff device=\"dev_7k2m9q4x1c8p\", ts=\"{TS}\", sig=\"{sig}\" "),
            format!("Handoff account=\"A\", ts=\"{TS}\", sig=\"{sig}\""),
        ] {
            assert!(RequestAuth::parse_header_value(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn method_and_path_cannot_smuggle_extra_lines() {
        let key = device_key();
        assert!(RequestAuth::sign(&key, device(), "get", "/v1/contacts", TS, b"").is_err());
        assert!(RequestAuth::sign(&key, device(), "GET\nX", "/v1/contacts", TS, b"").is_err());
        assert!(RequestAuth::sign(&key, device(), "", "/v1/contacts", TS, b"").is_err());
        assert!(RequestAuth::sign(&key, device(), "GET", "v1/contacts", TS, b"").is_err());
        assert!(RequestAuth::sign(&key, device(), "GET", "/v1/contacts\n1", TS, b"").is_err());
        assert!(RequestAuth::sign(&key, device(), "GET", "/v1/con tacts", TS, b"").is_err());
    }

    #[test]
    fn negative_timestamps_are_rejected_when_signing_and_verifying() {
        let key = device_key();
        let body_hash = sodium::sha256(b"");

        for bad_ts in [-1, -120, i64::MIN] {
            assert!(
                matches!(
                    RequestAuth::sign(&key, device(), "GET", "/v1/contacts", bad_ts, b""),
                    Err(Error::Invalid { .. })
                ),
                "{bad_ts}"
            );
            let object = format!("GET\n/v1/contacts\n{bad_ts}\n{}", hex_encode(&body_hash));
            let forged = RequestAuth {
                signer: device(),
                ts: bad_ts,
                sig: key.sign(SignContext::Request, object.as_bytes()),
            };
            assert!(
                matches!(
                    forged.verify(&key.verifying_key(), "GET", "/v1/contacts", &body_hash),
                    Err(Error::Invalid { .. })
                ),
                "{bad_ts}"
            );
        }

        // Epoch 0 is non-negative and allowed.
        let at_zero = RequestAuth::sign(&key, device(), "GET", "/v1/contacts", 0, b"").unwrap();
        assert_eq!(at_zero.ts, 0);
        assert!(
            at_zero
                .verify(&key.verifying_key(), "GET", "/v1/contacts", &body_hash)
                .is_ok()
        );
    }
}
