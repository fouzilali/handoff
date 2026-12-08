//! Handles, addresses and the ids of messages, devices and blobs
//! (sections 4, 5 and 6).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::sodium;

/// Implements the string plumbing shared by every id type in this module.
macro_rules! string_id {
    ($name:ident) => {
        impl $name {
            /// The id as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = Error;

            fn from_str(text: &str) -> Result<Self> {
                Self::parse(text)
            }
        }

        impl TryFrom<String> for $name {
            type Error = Error;

            fn try_from(text: String) -> Result<Self> {
                Self::parse(&text)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    };
}

/// An account's handle: 3 to 32 characters from `a-z`, `0-9` and `-`, of which
/// the first is a letter or a digit (section 4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Handle(String);

impl Handle {
    /// Checks and wraps a handle.
    pub fn parse(text: &str) -> Result<Self> {
        if !(3..=32).contains(&text.len()) {
            return Err(Error::invalid("handle", "must be 3 to 32 characters"));
        }
        if !text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(Error::invalid("handle", "may only use a-z, 0-9 and -"));
        }
        if text.starts_with('-') {
            return Err(Error::invalid(
                "handle",
                "must start with a letter or a digit",
            ));
        }
        Ok(Self(text.to_owned()))
    }
}

string_id!(Handle);

/// A full address, `handle@<hub>` (sections 4 and 5).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address {
    handle: Handle,
    hub: String,
}

impl Address {
    /// Builds an address from a handle and a hub name.
    pub fn new(handle: Handle, hub: &str) -> Result<Self> {
        if !(1..=253).contains(&hub.len()) {
            return Err(Error::invalid("address", "hub must be 1 to 253 characters"));
        }
        if !hub
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        {
            return Err(Error::invalid(
                "address",
                "hub may only use a-z, 0-9, . and -",
            ));
        }
        Ok(Self {
            handle,
            hub: hub.to_owned(),
        })
    }

    /// Reads `handle@<hub>`.
    pub fn parse(text: &str) -> Result<Self> {
        let (handle, hub) = text
            .split_once('@')
            .ok_or_else(|| Error::invalid("address", "must be handle@hub"))?;
        Self::new(Handle::parse(handle)?, hub)
    }

    /// The part before the `@`.
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The part after the `@`.
    pub fn hub(&self) -> &str {
        &self.hub
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.handle, self.hub)
    }
}

impl FromStr for Address {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Self::parse(text)
    }
}

impl TryFrom<String> for Address {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.to_string()
    }
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const ULID_LEN: usize = 26;

/// A message id: `msg_` plus a ULID (section 5).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MessageId(String);

impl MessageId {
    /// Checks and wraps a message id.
    pub fn parse(text: &str) -> Result<Self> {
        let ulid = text
            .strip_prefix("msg_")
            .ok_or_else(|| Error::invalid("message id", "must start with msg_"))?;
        let bytes = ulid.as_bytes();
        if bytes.len() != ULID_LEN || !bytes.iter().all(|b| CROCKFORD.contains(b)) {
            return Err(Error::invalid("message id", "must end with a ULID"));
        }
        // A ULID is 128 bits in 26 characters of 5 bits, so the first holds only 3.
        if bytes[0] > b'7' {
            return Err(Error::invalid("message id", "ULID is out of range"));
        }
        Ok(Self(text.to_owned()))
    }

    /// Makes a new id from the current time in milliseconds since 1970 and 80
    /// random bits from libsodium.
    pub fn generate(unix_millis: u64) -> Self {
        let random: [u8; 10] = sodium::random_array();
        Self::from_parts(unix_millis, random)
    }

    fn from_parts(unix_millis: u64, random: [u8; 10]) -> Self {
        let mut value = u128::from(unix_millis & 0xffff_ffff_ffff) << 80;
        for (i, byte) in random.iter().enumerate() {
            value |= u128::from(*byte) << (8 * (9 - i));
        }
        let mut text = String::with_capacity(4 + ULID_LEN);
        text.push_str("msg_");
        for i in (0..ULID_LEN).rev() {
            let index = ((value >> (5 * i)) & 0x1f) as usize;
            text.push(char::from(CROCKFORD[index]));
        }
        Self(text)
    }
}

string_id!(MessageId);

const LOWER_ALPHANUMERIC: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Returns `len` characters from `a-z` and `0-9`, each uniformly random.
fn random_lower_alphanumeric(len: usize) -> String {
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let batch: [u8; 32] = sodium::random_array();
        for byte in batch {
            // 252 is the largest multiple of 36 below 256, so the remainder is unbiased.
            if byte < 252 && out.len() < len {
                out.push(char::from(LOWER_ALPHANUMERIC[usize::from(byte % 36)]));
            }
        }
    }
    out
}

fn is_lower_alphanumeric(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// A device id: `dev_` plus 12 characters from `a-z` and `0-9` (section 4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DeviceId(String);

impl DeviceId {
    /// Checks and wraps a device id.
    pub fn parse(text: &str) -> Result<Self> {
        match text.strip_prefix("dev_") {
            Some(rest) if rest.len() == 12 && is_lower_alphanumeric(rest) => {
                Ok(Self(text.to_owned()))
            }
            _ => Err(Error::invalid(
                "device id",
                "must be dev_ and 12 characters from a-z and 0-9",
            )),
        }
    }

    /// Makes a new random device id.
    pub fn generate() -> Self {
        Self(format!("dev_{}", random_lower_alphanumeric(12)))
    }
}

string_id!(DeviceId);

/// A session id: `ses_` plus 12 characters from `a-z` and `0-9` (section 4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(String);

impl SessionId {
    /// Checks and wraps a session id.
    pub fn parse(text: &str) -> Result<Self> {
        match text.strip_prefix("ses_") {
            Some(rest) if rest.len() == 12 && is_lower_alphanumeric(rest) => {
                Ok(Self(text.to_owned()))
            }
            _ => Err(Error::invalid(
                "session id",
                "must be ses_ and 12 characters from a-z and 0-9",
            )),
        }
    }

    /// Makes a new random session id.
    pub fn generate() -> Self {
        Self(format!("ses_{}", random_lower_alphanumeric(12)))
    }
}

string_id!(SessionId);

/// A named session's id: `sid_` plus 12 characters from `a-z` and `0-9`
/// (section 4, Named sessions).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NamedSessionId(String);

impl NamedSessionId {
    /// Checks and wraps a named session's id.
    pub fn parse(text: &str) -> Result<Self> {
        match text.strip_prefix("sid_") {
            Some(rest) if rest.len() == 12 && is_lower_alphanumeric(rest) => {
                Ok(Self(text.to_owned()))
            }
            _ => Err(Error::invalid(
                "named session id",
                "must be sid_ and 12 characters from a-z and 0-9",
            )),
        }
    }

    /// Makes a new random id for a named session.
    pub fn generate() -> Self {
        Self(format!("sid_{}", random_lower_alphanumeric(12)))
    }
}

string_id!(NamedSessionId);

/// A blob id: `blb_` plus 32 hex characters (section 6).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobId(String);

impl BlobId {
    /// Checks and wraps a blob id.
    pub fn parse(text: &str) -> Result<Self> {
        match text.strip_prefix("blb_") {
            Some(rest) if rest.len() == 32 && is_lower_hex(rest) => Ok(Self(text.to_owned())),
            _ => Err(Error::invalid(
                "blob id",
                "must be blb_ and 32 hex characters",
            )),
        }
    }

    /// Makes a new random blob id.
    pub fn generate() -> Self {
        let random: [u8; 16] = sodium::random_array();
        Self(format!("blb_{}", crate::encoding::hex_encode(&random)))
    }
}

string_id!(BlobId);

/// True when `text` is made only of `0-9` and `a-f`.
pub(crate) fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_accepts_3_to_32_allowed_characters() {
        for ok in [
            "abc",
            "finley",
            "a-b",
            "a--",
            "9-a",
            "007",
            "a1b2c3",
            &"a".repeat(32),
        ] {
            assert!(Handle::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn handle_starts_with_a_letter_or_a_digit() {
        // Section 4.
        for bad in [
            "---",
            "-abc",
            "-a1",
            "--help",
            &format!("-{}", "a".repeat(31)),
        ] {
            assert_eq!(
                Handle::parse(bad),
                Err(Error::invalid(
                    "handle",
                    "must start with a letter or a digit"
                )),
                "{bad:?}"
            );
        }
        // Only the first character is held to it.
        for ok in ["a-b", "abc-", "a--", "0-0"] {
            assert!(Handle::parse(ok).is_ok(), "{ok}");
        }
        // The rule holds wherever a handle is read: in an address and in JSON.
        assert!(Address::parse("-abc@hub.example").is_err());
        assert!(serde_json::from_str::<Handle>("\"-abc\"").is_err());
        assert!(serde_json::from_str::<Handle>("\"abc\"").is_ok());
    }

    #[test]
    fn handle_rejects_wrong_length_and_characters() {
        for bad in [
            "",
            "ab",
            &"a".repeat(33),
            "Abc",
            "a_b",
            "a.b",
            "a b",
            "a@b",
            "añb",
            "abc\n",
        ] {
            assert!(Handle::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn address_parses_and_prints() {
        let address = Address::parse("finley@hub.example").unwrap();
        assert_eq!(address.handle().as_str(), "finley");
        assert_eq!(address.hub(), "hub.example");
        assert_eq!(address.to_string(), "finley@hub.example");
        assert!(Address::parse("elena@localhost").is_ok());
    }

    #[test]
    fn address_rejects_bad_shapes() {
        for bad in [
            "finley",
            "@hub.example",
            "finley@",
            "fo@hub.example",
            "finley@hub.example@x",
            "finley@Hub.example",
            "finley@hub example",
            "finley@hub.example:8787",
            "finley@hub/x",
            &format!("finley@{}", "a".repeat(254)),
        ] {
            assert!(Address::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn address_serialises_as_a_string() {
        let address = Address::parse("finley@hub.example").unwrap();
        assert_eq!(
            serde_json::to_string(&address).unwrap(),
            "\"finley@hub.example\""
        );
        assert!(serde_json::from_str::<Address>("\"finley\"").is_err());
    }

    #[test]
    fn message_id_accepts_the_specification_example() {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        assert_eq!(id.as_str(), "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
    }

    #[test]
    fn message_id_rejects_bad_shapes() {
        for bad in [
            "",
            "msg_",
            "01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1C",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CVV",
            "msg_01jdk5z8q4t7w9x2r6m3n0b1cv",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CI",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CL",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CO",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CU",
            "msg_81JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "MSG_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1C\n",
        ] {
            assert!(MessageId::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn message_id_encodes_time_then_randomness() {
        // The ULID specification's example: time 1469918176385 encodes to 01ARYZ6S41.
        let id = MessageId::from_parts(1_469_918_176_385, [0; 10]);
        assert_eq!(id.as_str(), "msg_01ARYZ6S410000000000000000");
        let id = MessageId::from_parts(0, [0xff; 10]);
        assert_eq!(id.as_str(), "msg_0000000000ZZZZZZZZZZZZZZZZ");
        let id = MessageId::from_parts(0xffff_ffff_ffff, [0xff; 10]);
        assert_eq!(id.as_str(), "msg_7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
    }

    #[test]
    fn generated_message_ids_are_valid_unique_and_sort_by_time() {
        let a = MessageId::generate(1_795_428_900_000);
        let b = MessageId::generate(1_795_428_900_000);
        let later = MessageId::generate(1_795_428_900_001);
        assert_ne!(a, b);
        assert!(MessageId::parse(a.as_str()).is_ok());
        assert!(a < later && b < later);
    }

    #[test]
    fn device_id_accepts_the_specification_examples() {
        assert!(DeviceId::parse("dev_7k2m9q4x1c8p").is_ok());
        assert!(DeviceId::parse("dev_a1b2c3d4e5f6").is_ok());
    }

    #[test]
    fn device_id_rejects_bad_shapes() {
        for bad in [
            "",
            "dev_",
            "7k2m9q4x1c8p",
            "dev_7k2m9q4x1c8",
            "dev_7k2m9q4x1c8pp",
            "dev_7K2M9Q4X1C8P",
            "dev_7k2m9q4x1c8-",
            "dev_7k2m9q4x1c8\n",
        ] {
            assert!(DeviceId::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn generated_device_ids_are_valid_and_differ() {
        let a = DeviceId::generate();
        let b = DeviceId::generate();
        assert!(DeviceId::parse(a.as_str()).is_ok(), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn named_session_id_checks_shape_and_generates_valid_ids() {
        assert!(NamedSessionId::parse("sid_7k2m9q4x1c8p").is_ok());
        for bad in [
            "",
            "sid_",
            "ses_7k2m9q4x1c8p",
            "sid_7k2m9q4x1c8",
            "sid_7k2m9q4x1c8pp",
            "sid_7K2M9Q4X1C8P",
            "macbook/api",
        ] {
            assert!(NamedSessionId::parse(bad).is_err(), "{bad:?}");
        }
        let a = NamedSessionId::generate();
        assert!(NamedSessionId::parse(a.as_str()).is_ok());
        assert_ne!(a, NamedSessionId::generate());
    }

    #[test]
    fn session_id_checks_shape_and_generates_valid_ids() {
        assert!(SessionId::parse("ses_7k2m9q4x1c8p").is_ok());
        for bad in [
            "",
            "ses_",
            "dev_7k2m9q4x1c8p",
            "ses_7k2m9q4x1c8",
            "ses_7k2m9q4x1c8pp",
            "ses_7K2M9Q4X1C8P",
        ] {
            assert!(SessionId::parse(bad).is_err(), "{bad:?}");
        }
        let a = SessionId::generate();
        assert!(SessionId::parse(a.as_str()).is_ok());
        assert_ne!(a, SessionId::generate());
    }

    #[test]
    fn random_lower_alphanumeric_uses_the_whole_alphabet() {
        let sample = random_lower_alphanumeric(4000);
        assert_eq!(sample.len(), 4000);
        for symbol in LOWER_ALPHANUMERIC {
            assert!(
                sample.as_bytes().contains(symbol),
                "{}",
                char::from(*symbol)
            );
        }
    }

    #[test]
    fn blob_id_checks_shape_and_generates_valid_ids() {
        assert!(BlobId::parse("blb_000102030405060708090a0b0c0d0e0f").is_ok());
        for bad in [
            "blb_4f8a",
            "blb_000102030405060708090A0B0C0D0E0F",
            "000102030405060708090a0b0c0d0e0f",
            "blb_000102030405060708090a0b0c0d0e0g",
        ] {
            assert!(BlobId::parse(bad).is_err(), "{bad:?}");
        }
        let a = BlobId::generate();
        assert!(BlobId::parse(a.as_str()).is_ok());
        assert_ne!(a, BlobId::generate());
    }

    #[test]
    fn ids_serialise_as_strings_and_validate_on_the_way_in() {
        let id: DeviceId = serde_json::from_str("\"dev_7k2m9q4x1c8p\"").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"dev_7k2m9q4x1c8p\"");
        assert!(serde_json::from_str::<DeviceId>("\"dev_x\"").is_err());
        assert!(serde_json::from_str::<MessageId>("\"msg_x\"").is_err());
        assert!(serde_json::from_str::<Handle>("\"A\"").is_err());
    }
}
