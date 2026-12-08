//! The secrets the web device gives out, and how it knows them again
//! (section 14, Operation; section 11, requirements 10 and 14).
//!
//! A token, a code and a cookie are each made of bytes from libsodium's
//! `randombytes_buf`, and each is kept only as its SHA-256. What is kept for
//! one of them is two values, both made with `crypto_hash_sha256`:
//!
//! - its [`Kept::hash`], the SHA-256 of the secret, which decides;
//! - its [`Kept::finder`], the first 8 bytes of the SHA-256 of a fixed line
//!   and the secret, by which the row is found.
//!
//! A row is found by the finder and then accepted only when the hash of what
//! was presented equals the hash that is kept, compared with `sodium_memcmp`
//! ([`Sha256Hex`]'s own comparison). So no comparison that lets a secret
//! through is made by the database, and nothing of a secret is in `web.db`
//! in the clear. The finder says nothing about the hash, and neither says
//! anything about the secret.
//!
//! Nothing here has a `Debug` that shows a secret.

use handoff_core::encoding::{Sha256Hex, b64_decode, b64_encode, hex_encode};
use handoff_core::sodium;

/// How an access token starts.
pub(crate) const ACCESS_PREFIX: &str = "hwa_";
/// How a refresh token starts.
pub(crate) const REFRESH_PREFIX: &str = "hwr_";
/// How an authorization code starts.
pub(crate) const CODE_PREFIX: &str = "hwc_";

/// Section 14: a one-time code for the owner has 12 characters.
pub const OWNER_CODE_CHARS: usize = 12;

/// Section 14: "from `a-z` and `2-7`". There are 32 of them, so five bits of
/// a random byte choose one evenly.
const OWNER_CODE_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The letters and digits of an id.
const ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// What goes before a secret when its finder is made.
const FINDER_LINE: &[u8] = b"handoff-web-finder-v1\n";

/// What goes before a cookie when the key of its form tokens is made.
const FORM_KEY_LINE: &[u8] = b"handoff-web-form-v1\n";

/// 32 random bytes as base64url: the secret part of a token, a code for a
/// client, a cookie and a card's token (section 14).
pub(crate) fn random_secret() -> String {
    b64_encode(&sodium::random_array::<32>())
}

/// A new secret that starts with `prefix`.
pub(crate) fn random_with(prefix: &str) -> String {
    format!("{prefix}{}", random_secret())
}

/// True for text that has the form of [`random_secret`]: 43 characters of
/// base64url that stand for 32 bytes.
pub(crate) fn is_random_secret(text: &str) -> bool {
    text.len() == 43 && b64_decode("secret", text).is_ok_and(|bytes| bytes.len() == 32)
}

/// A one-time code for the owner: 12 characters from `a-z` and `2-7`, each
/// chosen evenly by random bytes of libsodium (section 14, "Signing in as
/// the owner").
pub fn owner_code() -> String {
    sodium::random_array::<OWNER_CODE_CHARS>()
        .iter()
        .map(|byte| char::from(OWNER_CODE_ALPHABET[usize::from(byte & 31)]))
        .collect()
}

/// True for text that has the form of an owner's code.
pub(crate) fn is_owner_code(text: &str) -> bool {
    text.len() == OWNER_CODE_CHARS && text.bytes().all(|b| OWNER_CODE_ALPHABET.contains(&b))
}

/// A new id: `prefix` and 12 characters from `a-z` and `0-9`, chosen evenly
/// by random bytes of libsodium. An id is a name, not a secret.
pub(crate) fn random_id(prefix: &str) -> String {
    let mut id = String::from(prefix);
    let wanted = prefix.len() + 12;
    while id.len() < wanted {
        for byte in sodium::random_array::<32>() {
            // 252 is the largest multiple of 36 below 256.
            if byte < 252 && id.len() < wanted {
                id.push(char::from(ID_ALPHABET[usize::from(byte % 36)]));
            }
        }
    }
    id
}

/// What `web.db` keeps of a secret.
#[derive(Clone)]
pub(crate) struct Kept {
    /// By which the row is found: 16 hex characters.
    pub(crate) finder: String,
    /// The SHA-256 of the secret.
    pub(crate) hash: Sha256Hex,
}

impl Kept {
    /// What is kept of `secret`.
    pub(crate) fn of(secret: &str) -> Self {
        let mut line = Vec::with_capacity(FINDER_LINE.len() + secret.len());
        line.extend_from_slice(FINDER_LINE);
        line.extend_from_slice(secret.as_bytes());
        let finder = hex_encode(&sodium::sha256(&line)[..8]);
        Self {
            finder,
            hash: Sha256Hex::of(secret.as_bytes()),
        }
    }

    /// True when `kept_hash`, as a row holds it in hex, is the hash of this
    /// secret. Compared with `sodium_memcmp`.
    pub(crate) fn is(&self, kept_hash: &str) -> bool {
        Sha256Hex::try_from(kept_hash.to_owned()).is_ok_and(|kept| kept == self.hash)
    }
}

/// The PKCE challenge of a verifier with the method `S256`: the SHA-256 of
/// the verifier's ASCII text, as base64url without padding (RFC 7636). The
/// hash is libsodium's `crypto_hash_sha256`.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    b64_encode(&sodium::sha256(verifier.as_bytes()))
}

/// True when `verifier` answers `challenge` (RFC 7636, `S256`). The two
/// challenges are compared with `sodium_memcmp`.
pub(crate) fn pkce_holds(verifier: &str, challenge: &str) -> bool {
    is_pkce_verifier(verifier) && same_text(&pkce_challenge(verifier), challenge)
}

/// True for a PKCE verifier: 43 to 128 characters from the unreserved set
/// (RFC 7636, section 4.1).
pub(crate) fn is_pkce_verifier(text: &str) -> bool {
    (43..=128).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// True for a PKCE challenge of the method `S256`: 43 characters of
/// base64url that stand for 32 bytes.
pub(crate) fn is_pkce_challenge(text: &str) -> bool {
    is_random_secret(text)
}

/// True when two texts are the same, compared with `sodium_memcmp`.
pub(crate) fn same_text(one: &str, other: &str) -> bool {
    sodium::memcmp(one.as_bytes(), other.as_bytes())
}

/// The token of a form, bound to the browser's cookie and to what the form
/// is for (section 14: "Every form carries a token bound to the session").
///
/// It is `crypto_auth` over `purpose` under a key made from the cookie: the
/// SHA-256 of a fixed line and the cookie. Only who holds the cookie can
/// make it, a page of another site cannot read it, and it is kept nowhere:
/// the server makes it again from the cookie that comes with the form.
pub(crate) fn form_token(cookie: &str, purpose: &str) -> String {
    b64_encode(&sodium::auth(purpose.as_bytes(), &form_key(cookie)))
}

/// True when `token` is the form token for this cookie and this purpose.
/// Checked with `crypto_auth_verify`, in constant time.
pub(crate) fn form_token_holds(cookie: &str, purpose: &str, token: &str) -> bool {
    let Ok(tag) = b64_decode("form token", token) else {
        return false;
    };
    let Ok(tag) = <[u8; sodium::AUTH_TAG_LEN]>::try_from(tag.as_slice()) else {
        return false;
    };
    sodium::auth_verify(&tag, purpose.as_bytes(), &form_key(cookie))
}

/// The key of a cookie's form tokens. It is not what `web.db` keeps of the
/// cookie, and neither can be made from the other.
fn form_key(cookie: &str) -> [u8; sodium::AUTH_KEY_LEN] {
    let mut line = Vec::with_capacity(FORM_KEY_LINE.len() + cookie.len());
    line.extend_from_slice(FORM_KEY_LINE);
    line.extend_from_slice(cookie.as_bytes());
    sodium::sha256(&line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Section 14: "a code of 12 characters from `a-z` and `2-7`".
    #[test]
    fn an_owner_code_is_12_characters_from_a_to_z_and_2_to_7() {
        let mut seen = BTreeSet::new();
        let mut letters = BTreeSet::new();
        for _ in 0..400 {
            let code = owner_code();
            assert_eq!(code.len(), 12, "{code}");
            assert!(
                code.bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
                "{code}"
            );
            assert!(is_owner_code(&code));
            letters.extend(code.bytes());
            assert!(seen.insert(code), "a code came twice");
        }
        assert_eq!(letters.len(), 32, "every character is used");
        for other in [
            "",
            "abcdefghijk",
            "abcdefghijklm",
            "ABCDEFGHIJKL",
            "abcdefghijk1",
            "abcdefghijk8",
        ] {
            assert!(!is_owner_code(other), "{other}");
        }
    }

    #[test]
    fn a_random_secret_is_32_bytes_as_base64url() {
        let one = random_secret();
        let two = random_secret();
        assert_ne!(one, two);
        assert_eq!(one.len(), 43);
        assert_eq!(b64_decode("secret", &one).unwrap().len(), 32);
        assert!(is_random_secret(&one));
        assert!(!is_random_secret(&one[1..]));
        assert!(!is_random_secret(&format!("{one}=")));
        assert!(!is_random_secret(&"+".repeat(43)));
        let access = random_with(ACCESS_PREFIX);
        assert!(access.starts_with("hwa_") && access.len() == 47);
        let id = random_id("wcl_");
        assert_eq!(id.len(), 16);
        assert!(id[4..].bytes().all(|b| ID_ALPHABET.contains(&b)), "{id}");
        assert_ne!(id, random_id("wcl_"));
    }

    /// Section 14, Operation: "A token, a code or a cookie is kept only as
    /// its SHA-256."
    #[test]
    fn req_14_what_is_kept_of_a_secret_is_its_sha256_and_nothing_of_it() {
        let secret = random_with(REFRESH_PREFIX);
        let kept = Kept::of(&secret);
        assert_eq!(kept.hash, Sha256Hex::of(secret.as_bytes()));
        assert_eq!(kept.finder.len(), 16);
        let hash = kept.hash.to_string();
        // The finder is no part of the hash, and neither holds the secret.
        assert!(!hash.contains(&kept.finder));
        assert!(!hash.contains(&secret[4..]) && !kept.finder.contains(&secret[4..12]));
        // The same secret is found again, and no other is taken for it.
        assert_eq!(Kept::of(&secret).finder, kept.finder);
        assert!(Kept::of(&secret).is(&hash));
        let other = Kept::of(&random_with(REFRESH_PREFIX));
        assert!(!other.is(&hash));
        assert_ne!(other.finder, kept.finder);
        assert!(!kept.is("not a hash"));
        assert!(!kept.is(""));
    }

    /// RFC 7636, appendix B: the verifier and the challenge of its example.
    #[test]
    fn the_pkce_challenge_is_the_one_of_rfc_7636() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_challenge(verifier), challenge);
        assert!(pkce_holds(verifier, challenge));
        assert!(is_pkce_challenge(challenge));
        assert!(!pkce_holds(
            verifier,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cN"
        ));
        assert!(!pkce_holds(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl",
            challenge
        ));
        // The method `plain` is not there: a verifier is never its own
        // challenge.
        assert!(!pkce_holds(challenge, challenge));
        for bad in [
            "",
            "short",
            &"a".repeat(42),
            &"a".repeat(129),
            &format!("{}!", "a".repeat(43)),
        ] {
            assert!(!is_pkce_verifier(bad), "{bad}");
        }
        assert!(is_pkce_verifier(&"a".repeat(43)) && is_pkce_verifier(&"-._~".repeat(32)));
        assert!(!is_pkce_challenge("plain") && !is_pkce_challenge(""));
    }

    /// Section 14: "Every form carries a token bound to the session".
    #[test]
    fn a_form_token_holds_for_its_cookie_and_its_purpose_only() {
        let (cookie, other) = (random_secret(), random_secret());
        let token = form_token(&cookie, "approve\nmsg_x");
        assert!(form_token_holds(&cookie, "approve\nmsg_x", &token));
        assert!(!form_token_holds(&other, "approve\nmsg_x", &token));
        assert!(!form_token_holds(&cookie, "approve\nmsg_y", &token));
        assert!(!form_token_holds(&cookie, "signin", &token));
        for bad in ["", "x", &token[1..], &format!("{token}A"), &cookie] {
            assert!(!form_token_holds(&cookie, "approve\nmsg_x", bad), "{bad}");
        }
        // It is neither the cookie nor what is kept of the cookie.
        let kept = Kept::of(&cookie);
        assert_ne!(token, cookie);
        assert_ne!(token, b64_encode(&kept.hash.0));
        assert!(same_text("a", "a") && !same_text("a", "b") && !same_text("a", "ab"));
    }
}
