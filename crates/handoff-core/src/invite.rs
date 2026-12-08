//! Invite links and proofs (section 4, Contacts).
//!
//! Two accounts become contacts through a link that carries a secret `s` the
//! hub never sees. Each side proves its handle and account public key to the
//! other with `crypto_auth` keyed by `s`.
//!
//! The same secret makes the accept token `t`. The inviter gives the hub the
//! SHA-256 of `t` with the invite, and the acceptor gives it `t` with its
//! proof. So whoever knows the invite's id and not its secret can neither use
//! the invite up nor become the other party of it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::encoding::{Sha256Hex, b64_decode_array, b64_decode_secret, b64_encode, hex_encode};
use crate::error::{Error, Result};
use crate::ids::{Handle, is_lower_hex};
use crate::keys::VerifyingKey;
use crate::sodium;

/// An invite works for 7 days.
pub const INVITE_LIFETIME_SECONDS: i64 = 7 * 24 * 60 * 60;

const INVITE_ID_HEX_LEN: usize = 32;

/// What the accept token is a `crypto_auth` tag over (section 4, Contacts).
const ACCEPT_TOKEN_CONTEXT: &[u8] = b"handoff-invite-token-v1";

/// The id the hub knows an invite by: the first 16 bytes of BLAKE2b of the
/// secret, in hex.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InviteId(String);

impl InviteId {
    /// Checks and wraps an invite id.
    pub fn parse(text: &str) -> Result<Self> {
        if text.len() == INVITE_ID_HEX_LEN && is_lower_hex(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(Error::invalid("invite id", "must be 32 hex characters"))
        }
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InviteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for InviteId {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Self::parse(text)
    }
}

impl TryFrom<String> for InviteId {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<InviteId> for String {
    fn from(id: InviteId) -> Self {
        id.0
    }
}

/// The 32-byte invite secret `s`. It is never sent to the hub, and is wiped
/// from memory when dropped.
pub struct InviteSecret(Zeroizing<[u8; sodium::AUTH_KEY_LEN]>);

impl InviteSecret {
    /// Makes a new random secret.
    pub fn generate() -> Self {
        Self(Zeroizing::new(sodium::random_array()))
    }

    /// Wraps existing secret bytes.
    pub fn from_bytes(bytes: [u8; sodium::AUTH_KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Reads the base64url form used in the link and in `invites.json`.
    pub fn from_b64(text: &str) -> Result<Self> {
        // The error never repeats the input, and the decoded copy is wiped.
        b64_decode_secret("invite secret", text)
            .map(Self)
            .map_err(|_| Error::invalid("invite secret", "not a valid secret"))
    }

    /// The base64url form used in the link and in `invites.json`.
    pub fn to_b64(&self) -> Zeroizing<String> {
        Zeroizing::new(b64_encode(self.0.as_slice()))
    }

    /// The id to register with the hub.
    pub fn invite_id(&self) -> InviteId {
        let hash = sodium::generichash(self.0.as_slice());
        InviteId(hex_encode(&hash[..INVITE_ID_HEX_LEN / 2]))
    }

    /// The accept token `t = crypto_auth(s, "handoff-invite-token-v1")`
    /// (section 4, Contacts). The inviter uploads its SHA-256 with the
    /// invite, and the acceptor uploads the token with its proof.
    pub fn accept_token(&self) -> AcceptToken {
        AcceptToken(Zeroizing::new(sodium::auth(ACCEPT_TOKEN_CONTEXT, &self.0)))
    }

    /// Makes this side's proof: `mac_i` for the inviter, `mac_a` for the acceptor.
    pub fn prove(
        &self,
        role: ProofRole,
        handle: &Handle,
        account_pk: &VerifyingKey,
    ) -> InviteProof {
        InviteProof(sodium::auth(
            &proof_message(role, handle, account_pk),
            &self.0,
        ))
    }

    /// Checks a proof made by the other side with the same secret.
    pub fn check(
        &self,
        role: ProofRole,
        handle: &Handle,
        account_pk: &VerifyingKey,
        proof: &InviteProof,
    ) -> Result<()> {
        if sodium::auth_verify(&proof.0, &proof_message(role, handle, account_pk), &self.0) {
            Ok(())
        } else {
            Err(Error::BadProof)
        }
    }
}

impl fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InviteSecret(..)")
    }
}

/// Which of the two proofs of section 4 is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofRole {
    /// `mac_i`, made by the inviter over `handoff-invite-v1`.
    Inviter,
    /// `mac_a`, made by the acceptor over `handoff-accept-v1`.
    Acceptor,
}

/// `"<context>\n" + handle + "\n" + account_pk`, with the key as base64url text.
fn proof_message(role: ProofRole, handle: &Handle, account_pk: &VerifyingKey) -> Vec<u8> {
    let context = match role {
        ProofRole::Inviter => "handoff-invite-v1",
        ProofRole::Acceptor => "handoff-accept-v1",
    };
    format!("{context}\n{handle}\n{}", account_pk.to_b64()).into_bytes()
}

/// A `crypto_auth` tag over a handle and an account public key.
///
/// To check a proof, use [`InviteSecret::check`]. Two proofs are compared
/// with `sodium_memcmp`.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InviteProof([u8; sodium::AUTH_TAG_LEN]);

impl PartialEq for InviteProof {
    fn eq(&self, other: &Self) -> bool {
        sodium::memcmp(&self.0, &other.0)
    }
}

impl Eq for InviteProof {}

impl InviteProof {
    /// The proof as base64url.
    pub fn to_b64(&self) -> String {
        b64_encode(&self.0)
    }

    /// Reads a proof from base64url.
    pub fn from_b64(text: &str) -> Result<Self> {
        b64_decode_array("invite proof", text).map(Self)
    }
}

impl fmt::Debug for InviteProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InviteProof({})", self.to_b64())
    }
}

impl TryFrom<String> for InviteProof {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::from_b64(&text)
    }
}

impl From<InviteProof> for String {
    fn from(proof: InviteProof) -> Self {
        proof.to_b64()
    }
}

/// The accept token of an invite: a `crypto_auth` tag over
/// `handoff-invite-token-v1`, keyed with the invite secret (section 4).
///
/// Whoever holds the invite link can make it, and nobody else can. The hub
/// holds its SHA-256 from the moment the invite is registered, and takes an
/// acceptance only with the token that hashes to it. Until the invite is
/// used the token is what uses it up, so it is not shown by `Debug` and is
/// wiped from memory when dropped.
#[derive(Clone)]
pub struct AcceptToken(Zeroizing<[u8; sodium::AUTH_TAG_LEN]>);

impl AcceptToken {
    /// The SHA-256 of the token, which the inviter uploads as `token_sha256`.
    /// Two of them are compared with `sodium_memcmp`, as [`Sha256Hex`] does.
    pub fn sha256(&self) -> Sha256Hex {
        Sha256Hex::of(self.0.as_slice())
    }

    /// The token as base64url. The returned string is wiped when dropped.
    pub fn to_b64(&self) -> Zeroizing<String> {
        Zeroizing::new(b64_encode(self.0.as_slice()))
    }

    /// Reads a token from base64url.
    pub fn from_b64(text: &str) -> Result<Self> {
        // The error never repeats the input, and the decoded copy is wiped.
        b64_decode_secret("accept token", text)
            .map(Self)
            .map_err(|_| Error::invalid("accept token", "not a valid token"))
    }
}

impl fmt::Debug for AcceptToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AcceptToken(..)")
    }
}

impl TryFrom<String> for AcceptToken {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        let text = Zeroizing::new(text);
        Self::from_b64(&text)
    }
}

impl Serialize for AcceptToken {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let encoded = self.to_b64();
        serializer.serialize_str(&encoded)
    }
}

impl<'de> Deserialize<'de> for AcceptToken {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let encoded = Zeroizing::new(String::deserialize(deserializer)?);
        Self::from_b64(&encoded).map_err(serde::de::Error::custom)
    }
}

/// What every invite link starts with (section 4, Contacts).
const LINK_PREFIX: &str = "handoff:invite/";

/// An invite link, `handoff:invite/<invite_id>#<s>` (section 4, Contacts).
///
/// The link names no hub and is no web address, so no browser opens it and
/// no page of a hub ever holds it. A client looks the invite up on its own
/// hub.
#[derive(Debug)]
pub struct InviteLink {
    /// The secret after the `#`.
    pub secret: InviteSecret,
}

impl InviteLink {
    /// The link text to print. The part after `#` is never sent to the hub.
    pub fn format(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "{LINK_PREFIX}{}#{}",
            self.secret.invite_id(),
            self.secret.to_b64().as_str()
        ))
    }

    /// Reads a link. The id before the `#` must be the one the secret gives.
    pub fn parse(link: &str) -> Result<Self> {
        // Errors never repeat the link, which holds the secret.
        let bad = || Error::invalid("invite link", "must look like handoff:invite/<id>#<secret>");
        let rest = link.strip_prefix(LINK_PREFIX).ok_or_else(bad)?;
        let (id, fragment) = rest.split_once('#').ok_or_else(bad)?;
        let id = InviteId::parse(id).map_err(|_| bad())?;
        let secret = InviteSecret::from_b64(fragment).map_err(|_| bad())?;
        let derived = secret.invite_id();
        if !sodium::memcmp(derived.as_str().as_bytes(), id.as_str().as_bytes()) {
            return Err(bad());
        }
        Ok(Self { secret })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SigningKey;

    fn secret() -> InviteSecret {
        InviteSecret::from_bytes([0x11; 32])
    }

    fn handle() -> Handle {
        Handle::parse("finley").unwrap()
    }

    fn account_pk() -> VerifyingKey {
        SigningKey::from_seed(&[1u8; 32]).verifying_key()
    }

    #[test]
    fn invite_id_is_the_first_16_bytes_of_blake2b_in_hex() {
        let hash = sodium::generichash(&[0x11; 32]);
        assert_eq!(secret().invite_id().as_str(), hex_encode(&hash[..16]));
        assert_eq!(secret().invite_id().as_str().len(), 32);
        // Reference from Python: hashlib.blake2b(bytes([0x11]) * 32, digest_size=32).hexdigest()[:32]
        assert_eq!(
            secret().invite_id().as_str(),
            "d4ffaeeac45aa41825e0bc3f875570af"
        );
    }

    #[test]
    fn proof_is_crypto_auth_over_context_handle_and_key_text() {
        let proof = secret().prove(ProofRole::Inviter, &handle(), &account_pk());
        let message = format!("handoff-invite-v1\nfinley\n{}", account_pk().to_b64());
        assert_eq!(proof.0, sodium::auth(message.as_bytes(), &[0x11; 32]));

        let proof = secret().prove(ProofRole::Acceptor, &handle(), &account_pk());
        let message = format!("handoff-accept-v1\nfinley\n{}", account_pk().to_b64());
        assert_eq!(proof.0, sodium::auth(message.as_bytes(), &[0x11; 32]));
    }

    #[test]
    fn proof_checks_with_the_same_secret_role_handle_and_key() {
        let proof = secret().prove(ProofRole::Inviter, &handle(), &account_pk());
        assert_eq!(
            secret().check(ProofRole::Inviter, &handle(), &account_pk(), &proof),
            Ok(())
        );
    }

    #[test]
    fn proof_fails_with_the_wrong_secret() {
        let proof = secret().prove(ProofRole::Inviter, &handle(), &account_pk());
        let wrong = InviteSecret::from_bytes([0x12; 32]);
        assert_eq!(
            wrong.check(ProofRole::Inviter, &handle(), &account_pk(), &proof),
            Err(Error::BadProof)
        );
    }

    #[test]
    fn proof_fails_when_the_hub_swaps_the_key_handle_or_role() {
        let proof = secret().prove(ProofRole::Inviter, &handle(), &account_pk());
        let other_pk = SigningKey::from_seed(&[2u8; 32]).verifying_key();
        assert_eq!(
            secret().check(ProofRole::Inviter, &handle(), &other_pk, &proof),
            Err(Error::BadProof),
            "a swapped account key must not verify"
        );
        assert_eq!(
            secret().check(
                ProofRole::Inviter,
                &Handle::parse("mallory").unwrap(),
                &account_pk(),
                &proof
            ),
            Err(Error::BadProof)
        );
        assert_eq!(
            secret().check(ProofRole::Acceptor, &handle(), &account_pk(), &proof),
            Err(Error::BadProof),
            "an inviter's proof cannot be replayed as an acceptor's"
        );
    }

    #[test]
    fn accept_token_is_crypto_auth_over_its_context_keyed_with_the_secret() {
        let token = secret().accept_token();
        assert_eq!(
            *token.0,
            sodium::auth(b"handoff-invite-token-v1", &[0x11; 32])
        );
        // Reference from Python:
        // hmac.new(bytes([0x11]) * 32, b"handoff-invite-token-v1", hashlib.sha512).digest()[:32]
        assert_eq!(
            hex_encode(token.0.as_slice()),
            "86259958bea1d6c312c2ab55a38c68335757c6d626a23f534d4f216cf4af0420"
        );
        // Its hash is the SHA-256 of the 32 token bytes, written in hex.
        assert_eq!(token.sha256(), Sha256Hex::of(token.0.as_slice()));
        assert_eq!(
            token.sha256().to_string(),
            "b5d68f2ac816bb76709e5e0b26d1ecd07738443249958796eac29ae6ce38fb6e"
        );
    }

    #[test]
    fn accept_token_differs_from_both_proofs_and_with_the_secret() {
        let token = secret().accept_token();
        for role in [ProofRole::Inviter, ProofRole::Acceptor] {
            let proof = secret().prove(role, &handle(), &account_pk());
            assert!(!sodium::memcmp(token.0.as_slice(), &proof.0), "{role:?}");
        }
        let other = InviteSecret::from_bytes([0x12; 32]).accept_token();
        assert!(!sodium::memcmp(token.0.as_slice(), other.0.as_slice()));
        assert_ne!(token.sha256(), other.sha256());
    }

    #[test]
    fn accept_token_travels_as_base64url_and_is_not_shown() {
        let token = secret().accept_token();
        let json = serde_json::to_string(&token).unwrap();
        assert_eq!(json, format!("\"{}\"", b64_encode(token.0.as_slice())));
        let back: AcceptToken = serde_json::from_str(&json).unwrap();
        assert!(sodium::memcmp(back.0.as_slice(), token.0.as_slice()));
        // 32 bytes, and nothing else.
        assert!(serde_json::from_str::<AcceptToken>("\"AAAA\"").is_err());
        assert!(AcceptToken::from_b64("not base64url!").is_err());
        let shown = format!("{token:?}");
        assert_eq!(shown, "AcceptToken(..)");
        let error = AcceptToken::from_b64(&format!("{}!", token.to_b64().as_str())).unwrap_err();
        assert!(!error.to_string().contains(token.to_b64().as_str()));
    }

    #[test]
    fn link_is_handoff_invite_the_id_and_the_secret_and_names_no_hub() {
        // Section 4, Contacts, step 1: `handoff:invite/<invite_id>#<s>`.
        let link = InviteLink { secret: secret() };
        let text = link.format();
        assert_eq!(
            text.as_str(),
            format!(
                "handoff:invite/d4ffaeeac45aa41825e0bc3f875570af#{}",
                b64_encode(&[0x11; 32])
            )
        );
        let parsed = InviteLink::parse(&text).unwrap();
        assert_eq!(parsed.secret.to_b64(), secret().to_b64());
    }

    #[test]
    fn link_with_bad_shape_or_mismatched_id_is_rejected() {
        let good = InviteLink { secret: secret() }.format().to_string();
        assert!(InviteLink::parse(&good).is_ok());
        let s = b64_encode(&[0x11; 32]);
        let id = "d4ffaeeac45aa41825e0bc3f875570af";
        for bad in [
            String::new(),
            "handoff:invite/".to_owned(),
            good.replace('#', ""),
            format!("handoff:invite/{id}"),
            format!("handoff:invite/{id}#"),
            format!("handoff:invite/#{s}"),
            format!("handoff:invite/{id}#{}", &s[..40]),
            format!("handoff:invite/00000000000000000000000000000000#{s}"),
            format!("handoff:invite/D4FFAEEAC45AA41825E0BC3F875570AF#{s}"),
            format!("handoff:invite/{id}/#{s}"),
            format!("handoff:invite//{id}#{s}"),
            format!("handoff:invite/{id}#{s}#{s}"),
            format!("handoff:{id}#{s}"),
            format!("invite/{id}#{s}"),
            format!("/i/{id}#{s}"),
            format!("{id}#{s}"),
            format!(" handoff:invite/{id}#{s}"),
            format!("xhandoff:invite/{id}#{s}"),
            // The form of before 4 December 2026 names a hub, and is no
            // invite link now (section 4).
            format!("https://hub.example/i/{id}#{s}"),
            format!("http://localhost:8787/i/{id}#{s}"),
            format!("https://hub.example/handoff:invite/{id}#{s}"),
        ] {
            assert!(InviteLink::parse(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn errors_and_debug_output_never_show_the_secret() {
        let s = b64_encode(&[0x11; 32]);
        for bad_link in [
            format!("handoff:invite/00000000000000000000000000000000#{s}"),
            format!("https://hub.example/i/d4ffaeeac45aa41825e0bc3f875570af#{s}"),
            format!("handoff:invite/d4ffaeeac45aa41825e0bc3f875570af#{s}!"),
        ] {
            let error = InviteLink::parse(&bad_link).unwrap_err().to_string();
            assert!(!error.contains(&s), "{error}");
            assert!(
                !error.contains("d4ffaeeac45aa41825e0bc3f875570af"),
                "{error}"
            );
        }
        assert!(!format!("{:?}", secret()).contains(&s));
        let link = InviteLink { secret: secret() };
        assert!(!format!("{link:?}").contains(&s));
    }

    #[test]
    fn generated_secrets_differ() {
        assert_ne!(
            InviteSecret::generate().to_b64(),
            InviteSecret::generate().to_b64()
        );
    }

    #[test]
    fn invite_id_and_proof_serialise_as_text() {
        let id = secret().invite_id();
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            "\"d4ffaeeac45aa41825e0bc3f875570af\""
        );
        assert!(serde_json::from_str::<InviteId>("\"xyz\"").is_err());
        let proof = secret().prove(ProofRole::Inviter, &handle(), &account_pk());
        let json = serde_json::to_string(&proof).unwrap();
        assert_eq!(serde_json::from_str::<InviteProof>(&json).unwrap(), proof);
        assert!(serde_json::from_str::<InviteProof>("\"AAAA\"").is_err());
    }

    #[test]
    fn accept_token_clones_and_returns_zeroizing_base64() {
        let token = secret().accept_token();
        let cloned = token.clone();
        let b64: Zeroizing<String> = token.to_b64();
        assert_eq!(b64.as_str(), cloned.to_b64().as_str());
        let parsed = AcceptToken::try_from(b64.to_string()).unwrap();
        assert!(sodium::memcmp(parsed.0.as_slice(), token.0.as_slice()));
        let bad = format!("{}!", &b64[..b64.len() - 1]);
        let err = AcceptToken::from_b64(&bad).unwrap_err().to_string();
        assert!(!err.contains(&bad), "{err}");
    }
}
