//! Ed25519 signing keys, the signing contexts of section 6 and the account
//! key of section 4.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::encoding::{b64_decode_array, b64_encode, base32_decode, base32_encode};
use crate::error::{Error, Result};
use crate::sodium;

/// The context line that starts every signed object (section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignContext {
    /// A message envelope: `handoff-msg-v1`.
    Message,
    /// A device list: `handoff-devlist-v1`.
    DeviceList,
    /// A contact pin: `handoff-pin-v1`.
    Pin,
    /// The removal of a contact: `handoff-unpin-v1`.
    Unpin,
    /// A pre-key upload: `handoff-otk-v1`.
    PreKeys,
    /// A hub request: `handoff-req-v1`.
    Request,
}

impl SignContext {
    /// The context string, without the line feed that follows it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Message => "handoff-msg-v1",
            Self::DeviceList => "handoff-devlist-v1",
            Self::Pin => "handoff-pin-v1",
            Self::Unpin => "handoff-unpin-v1",
            Self::PreKeys => "handoff-otk-v1",
            Self::Request => "handoff-req-v1",
        }
    }
}

/// The bytes that are actually signed: the context, one line feed, the object.
fn signed_bytes(context: SignContext, object: &[u8]) -> Vec<u8> {
    let context = context.as_str().as_bytes();
    let mut out = Vec::with_capacity(context.len() + 1 + object.len());
    out.extend_from_slice(context);
    out.push(b'\n');
    out.extend_from_slice(object);
    out
}

/// An Ed25519 signature.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Signature([u8; sodium::SIGNATURE_LEN]);

impl Signature {
    /// Wraps raw signature bytes.
    pub fn from_bytes(bytes: [u8; sodium::SIGNATURE_LEN]) -> Self {
        Self(bytes)
    }

    /// The raw signature bytes.
    pub fn as_bytes(&self) -> &[u8; sodium::SIGNATURE_LEN] {
        &self.0
    }

    /// Reads a signature from base64url.
    pub fn from_b64(text: &str) -> Result<Self> {
        b64_decode_array("signature", text).map(Self)
    }

    /// The signature as base64url.
    pub fn to_b64(&self) -> String {
        b64_encode(&self.0)
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signature({})", self.to_b64())
    }
}

impl TryFrom<String> for Signature {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::from_b64(&text)
    }
}

impl From<Signature> for String {
    fn from(signature: Signature) -> Self {
        signature.to_b64()
    }
}

/// An Ed25519 public key: an account public key or a device's `sign_pk`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VerifyingKey([u8; sodium::SIGN_PUBLIC_KEY_LEN]);

impl VerifyingKey {
    /// Wraps raw public key bytes.
    pub fn from_bytes(bytes: [u8; sodium::SIGN_PUBLIC_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// The raw public key bytes.
    pub fn as_bytes(&self) -> &[u8; sodium::SIGN_PUBLIC_KEY_LEN] {
        &self.0
    }

    /// Reads a public key from base64url.
    pub fn from_b64(text: &str) -> Result<Self> {
        b64_decode_array("public key", text).map(Self)
    }

    /// The public key as base64url.
    pub fn to_b64(&self) -> String {
        b64_encode(&self.0)
    }

    /// Verifies `signature` over the context line and the exact `object` bytes.
    ///
    /// Section 11 requirement 3: call this on the bytes as received, before
    /// reading any field out of them.
    pub fn verify(&self, context: SignContext, object: &[u8], signature: &Signature) -> Result<()> {
        if sodium::sign_verify_detached(&signature.0, &signed_bytes(context, object), &self.0) {
            Ok(())
        } else {
            Err(Error::BadSignature)
        }
    }
}

impl fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VerifyingKey({})", self.to_b64())
    }
}

impl TryFrom<String> for VerifyingKey {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::from_b64(&text)
    }
}

impl From<VerifyingKey> for String {
    fn from(key: VerifyingKey) -> Self {
        key.to_b64()
    }
}

/// An Ed25519 key pair. The secret half is wiped when this is dropped.
pub struct SigningKey {
    secret: Zeroizing<[u8; sodium::SIGN_SECRET_KEY_LEN]>,
    public: VerifyingKey,
}

impl SigningKey {
    /// Makes a new key pair from 32 random bytes.
    pub fn generate() -> Self {
        let seed: Zeroizing<[u8; sodium::SIGN_SEED_LEN]> = Zeroizing::new(sodium::random_array());
        Self::from_seed(&seed)
    }

    /// Rebuilds the key pair that belongs to `seed`.
    pub fn from_seed(seed: &[u8; sodium::SIGN_SEED_LEN]) -> Self {
        let (public, mut secret) = sodium::sign_seed_keypair(seed);
        let key = Self {
            secret: Zeroizing::new(secret),
            public: VerifyingKey(public),
        };
        secret.zeroize();
        key
    }

    /// The seed this key pair was made from, for storage.
    pub fn seed(&self) -> Zeroizing<[u8; sodium::SIGN_SEED_LEN]> {
        let mut seed = Zeroizing::new([0u8; sodium::SIGN_SEED_LEN]);
        seed.copy_from_slice(&self.secret[..sodium::SIGN_SEED_LEN]);
        seed
    }

    /// The public half.
    pub fn verifying_key(&self) -> VerifyingKey {
        self.public
    }

    /// Signs the context line followed by the exact `object` bytes.
    pub fn sign(&self, context: SignContext, object: &[u8]) -> Signature {
        Signature(sodium::sign_detached(
            &signed_bytes(context, object),
            &self.secret,
        ))
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKey")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

const ACCOUNT_KEY_PREFIX: &str = "hkey_";
const ACCOUNT_KEY_CHECKSUM_LEN: usize = 4;

/// The account key of section 4: an Ed25519 seed the person keeps offline.
///
/// It is shown once as `hkey_...`, never stored by the client, and wiped from
/// memory when dropped (section 11, requirement 2).
pub struct AccountKey {
    seed: Zeroizing<[u8; sodium::SIGN_SEED_LEN]>,
}

impl AccountKey {
    /// Makes a new account key from 32 random bytes.
    pub fn generate() -> Self {
        Self {
            seed: Zeroizing::new(sodium::random_array()),
        }
    }

    /// Rebuilds an account key from its seed.
    pub fn from_seed(seed: [u8; sodium::SIGN_SEED_LEN]) -> Self {
        Self {
            seed: Zeroizing::new(seed),
        }
    }

    /// Reads the `hkey_...` form. Either letter case is accepted. Surrounding
    /// white space is not, so the caller trims what a person typed.
    pub fn parse(text: &str) -> Result<Self> {
        // The error never repeats the input, which may be most of a real key.
        let bad = || Error::invalid("account key", "not a valid hkey_ key");
        let (prefix, encoded) = text
            .split_at_checked(ACCOUNT_KEY_PREFIX.len())
            .ok_or_else(bad)?;
        if !prefix.eq_ignore_ascii_case(ACCOUNT_KEY_PREFIX) {
            return Err(bad());
        }
        let decoded = Zeroizing::new(base32_decode("account key", encoded).map_err(|_| bad())?);
        if decoded.len() != sodium::SIGN_SEED_LEN + ACCOUNT_KEY_CHECKSUM_LEN {
            return Err(bad());
        }
        let (seed_bytes, checksum) = decoded.split_at(sodium::SIGN_SEED_LEN);
        let mut seed = Zeroizing::new([0u8; sodium::SIGN_SEED_LEN]);
        seed.copy_from_slice(seed_bytes);
        if !sodium::memcmp(checksum, &Self::checksum(&seed)) {
            return Err(bad());
        }
        Ok(Self { seed })
    }

    /// The `hkey_...` form shown to the person once.
    pub fn to_display_string(&self) -> Zeroizing<String> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(
            sodium::SIGN_SEED_LEN + ACCOUNT_KEY_CHECKSUM_LEN,
        ));
        bytes.extend_from_slice(self.seed.as_slice());
        bytes.extend_from_slice(&Self::checksum(&self.seed));
        let mut text = Zeroizing::new(String::from(ACCOUNT_KEY_PREFIX));
        text.push_str(&Zeroizing::new(base32_encode(&bytes)));
        text
    }

    /// The Ed25519 key pair made from the seed.
    pub fn signing_key(&self) -> SigningKey {
        SigningKey::from_seed(&self.seed)
    }

    /// The account public key.
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key().verifying_key()
    }

    fn checksum(seed: &[u8; sodium::SIGN_SEED_LEN]) -> [u8; ACCOUNT_KEY_CHECKSUM_LEN] {
        let hash = sodium::sha256(seed);
        let mut out = [0u8; ACCOUNT_KEY_CHECKSUM_LEN];
        out.copy_from_slice(&hash[..ACCOUNT_KEY_CHECKSUM_LEN]);
        out
    }
}

impl fmt::Debug for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [
        0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x4e,
        0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8,
        0xa6, 0xfb,
    ];

    #[test]
    fn context_strings_are_those_of_section_6() {
        assert_eq!(SignContext::Message.as_str(), "handoff-msg-v1");
        assert_eq!(SignContext::DeviceList.as_str(), "handoff-devlist-v1");
        assert_eq!(SignContext::Pin.as_str(), "handoff-pin-v1");
        assert_eq!(SignContext::Unpin.as_str(), "handoff-unpin-v1");
        assert_eq!(SignContext::PreKeys.as_str(), "handoff-otk-v1");
        assert_eq!(SignContext::Request.as_str(), "handoff-req-v1");
    }

    #[test]
    fn signature_covers_context_line_feed_and_object() {
        let key = SigningKey::from_seed(&SEED);
        let signature = key.sign(SignContext::Message, b"{}");
        // The same bytes signed directly through libsodium must give the same signature.
        let (_, secret) = sodium::sign_seed_keypair(&SEED);
        let direct = sodium::sign_detached(b"handoff-msg-v1\n{}", &secret);
        assert_eq!(signature.as_bytes(), &direct);
    }

    #[test]
    fn verify_accepts_only_the_same_context_bytes_and_key() {
        let key = SigningKey::from_seed(&SEED);
        let public = key.verifying_key();
        let signature = key.sign(SignContext::DeviceList, b"object");

        assert_eq!(
            public.verify(SignContext::DeviceList, b"object", &signature),
            Ok(())
        );
        assert_eq!(
            public.verify(SignContext::Pin, b"object", &signature),
            Err(Error::BadSignature),
            "a signature must not carry over to another context"
        );
        assert_eq!(
            public.verify(SignContext::DeviceList, b"object ", &signature),
            Err(Error::BadSignature)
        );
        let other = SigningKey::generate().verifying_key();
        assert_eq!(
            other.verify(SignContext::DeviceList, b"object", &signature),
            Err(Error::BadSignature)
        );
    }

    #[test]
    fn seed_round_trips() {
        let key = SigningKey::from_seed(&SEED);
        assert_eq!(*key.seed(), SEED);
        let again = SigningKey::from_seed(&key.seed());
        assert_eq!(again.verifying_key(), key.verifying_key());
    }

    #[test]
    fn generated_keys_differ_and_work() {
        let a = SigningKey::generate();
        let b = SigningKey::generate();
        assert_ne!(a.verifying_key(), b.verifying_key());
        let signature = a.sign(SignContext::Request, b"x");
        assert!(
            a.verifying_key()
                .verify(SignContext::Request, b"x", &signature)
                .is_ok()
        );
    }

    #[test]
    fn public_key_and_signature_serialise_as_base64url() {
        let key = SigningKey::from_seed(&SEED);
        let public = key.verifying_key();
        let json = serde_json::to_string(&public).unwrap();
        assert_eq!(json, "\"PUAXw-hDiVqStwqnTRt-vJyYLM8uxJaMwM1V8Sr0Zgw\"");
        assert_eq!(serde_json::from_str::<VerifyingKey>(&json).unwrap(), public);
        assert!(serde_json::from_str::<VerifyingKey>("\"AAAA\"").is_err());

        let signature = key.sign(SignContext::Message, b"x");
        let json = serde_json::to_string(&signature).unwrap();
        assert_eq!(serde_json::from_str::<Signature>(&json).unwrap(), signature);
        assert!(serde_json::from_str::<Signature>("\"AAAA\"").is_err());
    }

    #[test]
    fn req_01_debug_output_never_shows_secret_material() {
        let key = SigningKey::from_seed(&SEED);
        let account = AccountKey::from_seed(SEED);
        let shown = format!("{key:?} {account:?}");
        let secret_b64 = b64_encode(&SEED);
        let secret_b32 = base32_encode(&SEED);
        assert!(!shown.contains(&secret_b64));
        assert!(!shown.contains(&secret_b32));
        assert!(!shown.contains("4ccd089b"));
        assert!(!shown.contains("76, 205"), "no raw byte list either");
    }

    // Expected text computed independently with Python:
    // "hkey_" + base64.b32encode(seed + hashlib.sha256(seed).digest()[:4]).decode().lower().rstrip("=")
    const ACCOUNT_KEY_TEXT: &str =
        "hkey_jtgqrgzi76lnvhnwyndoyekob5nyumm7gwv2mjg2rt3o2t5yu35t2lmwqi";

    #[test]
    fn account_key_display_form_matches_reference() {
        let account = AccountKey::from_seed(SEED);
        let text = account.to_display_string();
        assert_eq!(text.as_str(), reference_account_key_text());
        assert_eq!(text.len(), 5 + 58);
    }

    #[test]
    fn account_key_parses_its_display_form_in_either_case() {
        let text = reference_account_key_text();
        let account = AccountKey::parse(&text).unwrap();
        assert_eq!(
            account.verifying_key(),
            SigningKey::from_seed(&SEED).verifying_key()
        );

        let upper = format!("hkey_{}", text["hkey_".len()..].to_uppercase());
        assert!(AccountKey::parse(&upper).is_ok());
        // Caps lock on for the whole key.
        assert!(AccountKey::parse(&text.to_uppercase()).is_ok());
    }

    #[test]
    fn account_key_rejects_typos_wrong_prefix_and_wrong_length() {
        let text = reference_account_key_text();
        // Change one character of the seed part.
        let mut typo = text.clone().into_bytes();
        typo[10] = if typo[10] == b'a' { b'b' } else { b'a' };
        assert!(AccountKey::parse(std::str::from_utf8(&typo).unwrap()).is_err());

        assert!(AccountKey::parse(&text["hkey_".len()..]).is_err());
        assert!(AccountKey::parse(&text.replace("hkey_", "hkex_")).is_err());
        assert!(AccountKey::parse(&text[..text.len() - 1]).is_err());
        assert!(AccountKey::parse(&format!("{text}a")).is_err());
        assert!(AccountKey::parse(&format!(" {text}")).is_err());
        assert!(AccountKey::parse("").is_err());
    }

    #[test]
    fn account_key_errors_do_not_repeat_the_input() {
        let text = reference_account_key_text();
        let mut typo = text.clone().into_bytes();
        typo[10] = if typo[10] == b'a' { b'b' } else { b'a' };
        let typo = String::from_utf8(typo).unwrap();
        let error = AccountKey::parse(&typo).unwrap_err().to_string();
        assert!(!error.contains(&typo[5..20]));
    }

    #[test]
    fn generated_account_keys_round_trip() {
        let account = AccountKey::generate();
        let text = account.to_display_string();
        let again = AccountKey::parse(&text).unwrap();
        assert_eq!(again.verifying_key(), account.verifying_key());
    }

    fn reference_account_key_text() -> String {
        ACCOUNT_KEY_TEXT.to_owned()
    }
}
