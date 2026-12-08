//! Text encodings of section 6: base64url without padding, lower-case hex, and
//! the lower-case base32 of the account key (section 4).

use std::fmt;
use std::sync::OnceLock;

use data_encoding::{BASE64URL_NOPAD, Encoding, HEXLOWER, Specification};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::{Error, Result};

/// Encodes bytes as base64url without padding.
pub fn b64_encode(bytes: &[u8]) -> String {
    BASE64URL_NOPAD.encode(bytes)
}

/// Decodes base64url without padding. Padding, other alphabets and
/// non-canonical trailing bits are rejected.
pub fn b64_decode(what: &'static str, text: &str) -> Result<Vec<u8>> {
    BASE64URL_NOPAD
        .decode(text.as_bytes())
        .map_err(|_| Error::invalid(what, "not base64url without padding"))
}

/// Decodes base64url into exactly `N` bytes.
pub fn b64_decode_array<const N: usize>(what: &'static str, text: &str) -> Result<[u8; N]> {
    let bytes = b64_decode(what, text)?;
    bytes
        .try_into()
        .map_err(|_| Error::invalid(what, format!("must be {N} bytes")))
}

/// Decodes base64url that holds a secret into exactly `N` bytes. Every
/// intermediate copy is wiped.
pub fn b64_decode_secret<const N: usize>(
    what: &'static str,
    text: &str,
) -> Result<Zeroizing<[u8; N]>> {
    let bytes = Zeroizing::new(b64_decode(what, text)?);
    let mut out = Zeroizing::new([0u8; N]);
    if bytes.len() != N {
        return Err(Error::invalid(what, format!("must be {N} bytes")));
    }
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Encodes bytes as lower-case hex.
pub fn hex_encode(bytes: &[u8]) -> String {
    HEXLOWER.encode(bytes)
}

/// Decodes lower-case hex. Upper case is rejected.
pub fn hex_decode(what: &'static str, text: &str) -> Result<Vec<u8>> {
    HEXLOWER
        .decode(text.as_bytes())
        .map_err(|_| Error::invalid(what, "not lower-case hex"))
}

/// Decodes lower-case hex into exactly `N` bytes.
pub fn hex_decode_array<const N: usize>(what: &'static str, text: &str) -> Result<[u8; N]> {
    let bytes = hex_decode(what, text)?;
    bytes
        .try_into()
        .map_err(|_| Error::invalid(what, format!("must be {N} bytes")))
}

/// RFC 4648 base32 in lower case without padding. Decoding accepts either case.
fn base32() -> &'static Encoding {
    static BASE32: OnceLock<Encoding> = OnceLock::new();
    BASE32.get_or_init(|| {
        let mut spec = Specification::new();
        spec.symbols.push_str("abcdefghijklmnopqrstuvwxyz234567");
        spec.translate.from.push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
        spec.translate.to.push_str("abcdefghijklmnopqrstuvwxyz");
        spec.encoding().expect("the base32 specification is valid")
    })
}

/// Encodes bytes as lower-case base32 without padding.
pub fn base32_encode(bytes: &[u8]) -> String {
    base32().encode(bytes)
}

/// Decodes base32 without padding, in either case.
pub fn base32_decode(what: &'static str, text: &str) -> Result<Vec<u8>> {
    base32()
        .decode(text.as_bytes())
        .map_err(|_| Error::invalid(what, "not base32"))
}

/// Bytes that travel as base64url text in JSON.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct B64(pub Vec<u8>);

impl B64 {
    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for B64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "B64({} bytes)", self.0.len())
    }
}

impl From<Vec<u8>> for B64 {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl TryFrom<String> for B64 {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        b64_decode("base64url value", &text).map(Self)
    }
}

impl From<B64> for String {
    fn from(bytes: B64) -> Self {
        b64_encode(&bytes.0)
    }
}

/// A SHA-256 hash that travels as lower-case hex text in JSON.
///
/// Two hashes are compared with `sodium_memcmp`, as section 6 asks for every
/// comparison of a hash.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex(pub [u8; 32]);

impl PartialEq for Sha256Hex {
    fn eq(&self, other: &Self) -> bool {
        crate::sodium::memcmp(&self.0, &other.0)
    }
}

impl Eq for Sha256Hex {}

impl std::hash::Hash for Sha256Hex {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl Sha256Hex {
    /// Hashes `data` with SHA-256.
    pub fn of(data: &[u8]) -> Self {
        Self(crate::sodium::sha256(data))
    }

    /// True when `data` hashes to this value. Compared in constant time.
    pub fn matches(&self, data: &[u8]) -> bool {
        crate::sodium::memcmp(&self.0, &crate::sodium::sha256(data))
    }
}

impl fmt::Debug for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hex({})", hex_encode(&self.0))
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex_encode(&self.0))
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        hex_decode_array("sha256", &text).map(Self)
    }
}

impl From<Sha256Hex> for String {
    fn from(hash: Sha256Hex) -> Self {
        hex_encode(&hash.0)
    }
}

impl From<[u8; 32]> for Sha256Hex {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_uses_url_alphabet_without_padding() {
        // 0xfb 0xff encodes to "-_8" in the URL-safe alphabet and "+/8=" in the standard one.
        assert_eq!(b64_encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(b64_decode("x", "-_8").unwrap(), vec![0xfb, 0xff]);
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg");
    }

    #[test]
    fn b64_rejects_padding_standard_alphabet_and_stray_bits() {
        assert!(b64_decode("x", "Zg==").is_err());
        assert!(b64_decode("x", "+/8").is_err());
        assert!(b64_decode("x", "Zh").is_err(), "trailing bits must be zero");
        assert!(b64_decode("x", "Z g").is_err());
    }

    #[test]
    fn b64_decode_array_checks_length() {
        assert_eq!(b64_decode_array::<2>("x", "-_8").unwrap(), [0xfb, 0xff]);
        assert!(b64_decode_array::<3>("x", "-_8").is_err());
    }

    #[test]
    fn hex_is_lower_case_only() {
        assert_eq!(hex_encode(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(hex_decode("x", "00abff").unwrap(), vec![0x00, 0xab, 0xff]);
        assert!(hex_decode("x", "00ABFF").is_err());
        assert!(hex_decode("x", "0").is_err());
        assert!(hex_decode_array::<2>("x", "00abff").is_err());
    }

    #[test]
    fn base32_matches_rfc4648_in_lower_case() {
        // RFC 4648 section 10: BASE32("foobar") = "MZXW6YTBOI======".
        assert_eq!(base32_encode(b"foobar"), "mzxw6ytboi");
        assert_eq!(base32_decode("x", "mzxw6ytboi").unwrap(), b"foobar");
        assert_eq!(base32_decode("x", "MZXW6YTBOI").unwrap(), b"foobar");
        assert!(base32_decode("x", "mzxw6ytboi======").is_err());
        assert!(base32_decode("x", "mzxw6ytbo1").is_err());
    }
    #[test]
    fn b64_decode_secret_checks_the_length() {
        assert_eq!(*b64_decode_secret::<2>("x", "-_8").unwrap(), [0xfb, 0xff]);
        assert!(b64_decode_secret::<3>("x", "-_8").is_err());
        assert!(b64_decode_secret::<2>("x", "+/8=").is_err());
    }

    #[test]
    fn b64_type_serialises_as_base64url_text() {
        let value = B64(vec![0xfb, 0xff]);
        assert_eq!(serde_json::to_string(&value).unwrap(), "\"-_8\"");
        assert_eq!(serde_json::from_str::<B64>("\"-_8\"").unwrap(), value);
        assert!(serde_json::from_str::<B64>("\"+/8=\"").is_err());
        assert_eq!(
            format!("{value:?}"),
            "B64(2 bytes)",
            "Debug must not dump contents"
        );
    }

    #[test]
    fn sha256_hex_serialises_as_hex_and_matches_its_input() {
        let hash = Sha256Hex::of(b"abc");
        let text = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(hash.to_string(), text);
        assert_eq!(serde_json::to_string(&hash).unwrap(), format!("\"{text}\""));
        assert_eq!(
            serde_json::from_str::<Sha256Hex>(&format!("\"{text}\"")).unwrap(),
            hash
        );
        assert!(serde_json::from_str::<Sha256Hex>("\"ba78\"").is_err());
        assert!(
            serde_json::from_str::<Sha256Hex>(&format!("\"{}\"", text.to_uppercase())).is_err()
        );
        assert!(hash.matches(b"abc"));
        assert!(!hash.matches(b"abd"));
    }
}
